//! Windows: see mod.rs for what each function is for. An app's control channel is a port on 127.0.0.1 whose number
//! and key sit in a file only this user can read (%LOCALAPPDATA%); the PHP server lives in a job object that ends it
//! with the launcher; menu entries are Start Menu shortcuts, made through PowerShell's shell object, and the user's
//! PATH is set the same way.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, STILL_ACTIVE};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
};

/// What a control channel's file is called: a text file with the port, the key, the app and the pid.
pub const CONTROL_EXT: &str = "control";

/// A connection on an app's control channel.
pub type ControlStream = TcpStream;

/// A child that must not open a console window of its own.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// An app's open control channel: a port on 127.0.0.1. Any local program could connect to a port, so the first line
/// a caller sends must be the channel's key, which only this user can read.
pub struct ControlListener {
    listener: TcpListener,
    key: String,
}

impl ControlListener {
    /// Every connection that knew the key, as it comes, for as long as the channel is open.
    pub fn incoming(&self) -> impl Iterator<Item = ControlStream> + '_ {
        self.listener.incoming().flatten().filter_map(|s| self.admit(s))
    }

    fn admit(&self, mut s: TcpStream) -> Option<TcpStream> {
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        // One byte at a time: nothing of the first command may be read ahead.
        while line.len() < 200 && s.read(&mut b).ok()? == 1 && b[0] != b'\n' {
            line.push(b[0]);
        }
        if line != self.key.as_bytes() {
            return None;
        }
        let _ = s.set_read_timeout(None);
        Some(s)
    }
}

/// Opens the app's control channel: a free port, written with a fresh key, `label` (the app's id, with its profile)
/// and this pid into the file at `path`.
pub fn control_listen(path: &Path, label: &str) -> Result<ControlListener> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let listener = TcpListener::bind("127.0.0.1:0").context("can't open a local port for the app's control channel")?;
    let port = listener.local_addr()?.port();
    let mut k = [0u8; 24];
    random_bytes(&mut k)?;
    let key = hex::encode(k);
    let mut f = create_private(path, false).with_context(|| format!("can't write {}", path.display()))?;
    write!(f, "127.0.0.1:{port}\n{key}\n{label}\n{}\n", std::process::id())?;
    Ok(ControlListener { listener, key })
}

/// Connects to the control channel described by the file at `path`, and says the key. A file left by a process
/// that's gone is removed, and refused.
pub fn control_connect(path: &Path) -> io::Result<ControlStream> {
    let text = fs::read_to_string(path)?;
    let mut lines = text.lines();
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a control file");
    let addr: SocketAddr = lines.next().and_then(|a| a.parse().ok()).ok_or_else(bad)?;
    let key = lines.next().ok_or_else(bad)?.to_string();
    let _label = lines.next();
    if let Some(pid) = lines.next().and_then(|p| p.parse::<u32>().ok())
        && !process_alive(pid)
    {
        let _ = fs::remove_file(path);
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "the app isn't running"));
    }
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    s.write_all(format!("{key}\n").as_bytes())?;
    Ok(s)
}

/// Closes a control channel that this process opened: its file goes.
pub fn control_close(path: &Path) {
    let _ = fs::remove_file(path);
}

/// The control channels of one process of an app, for `phpxe-desktop stop`: every control file in the private
/// folder naming that app and that pid.
pub fn control_paths_of(id: &str, pid: u32) -> Vec<PathBuf> {
    let Ok(dir) = private_dir() else { return vec![] };
    let Ok(entries) = fs::read_dir(dir) else { return vec![] };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == CONTROL_EXT))
        .filter(|p| {
            let Ok(text) = fs::read_to_string(p) else { return false };
            let mut lines = text.lines().skip(2);
            let label = lines.next().unwrap_or_default();
            let (app, _profile) = label.split_once('@').unwrap_or((label, ""));
            app == id && lines.next().and_then(|p| p.parse::<u32>().ok()) == Some(pid)
        })
        .collect()
}

/// This user's private folder for running apps: %LOCALAPPDATA%\phpxe-desktop\run (the profile folder is theirs
/// alone).
pub fn private_dir() -> Result<PathBuf> {
    let dir = dirs::data_local_dir().context("there's no local application data folder")?.join("phpxe-desktop").join("run");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Windows runs a program by its extension: nothing to do.
pub fn make_executable(_p: &Path) -> io::Result<()> {
    Ok(())
}

/// Creates a file for writing; `new` = it must not exist yet.
pub fn create_private(path: &Path, new: bool) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true);
    if new { o.create_new(true) } else { o.create(true).truncate(true) };
    o.open(path)
}

/// The mode a file gets when a build made here is unpacked on Linux: programs (no extension, .sh) 0755, the rest
/// 0644.
pub fn file_mode(meta: &fs::Metadata) -> u32 {
    let _ = meta;
    0o644
}

/// Is this process an elevated administrator (an installation for everyone)?
pub fn is_admin() -> bool {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut e: TOKEN_ELEVATION = std::mem::zeroed();
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, &mut e as *mut _ as *mut _, size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        CloseHandle(token);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// A program this user can trust to run their app: a real file (the folders asked about are the user's own, or
/// Program Files, which only administrators write).
pub fn trusted_program(p: &Path) -> bool {
    fs::canonicalize(p).map(|t| t.is_file()).unwrap_or(false)
}

/// Random bytes from the system.
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status != 0 { Err(io::Error::other(format!("BCryptGenRandom failed ({status:#x})"))) } else { Ok(()) }
}

/// Runs the command in this process's place: it gets the console (Ctrl+C goes to it alone), and this process ends
/// with its exit code. Returns only when it couldn't start.
pub fn exec(c: &mut Command) -> io::Error {
    unsafe {
        SetConsoleCtrlHandler(None, 1);
    }
    match c.status() {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => e,
    }
}

/// Puts `tmp` in `dest`'s place. A program that's running can't be overwritten, but it can be moved: it goes aside
/// first (`.<name>.old-<pid>`, removed once nothing runs it any more).
/// Removes a file, even the program that is running: Windows refuses to delete a running .exe but lets it be
/// renamed, so one that won't go is moved into the temp folder as `<name>.old-<pid>` and left there.
pub fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if path.exists() => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            fs::rename(path, std::env::temp_dir().join(format!("{name}.old-{}", std::process::id()))).map_err(|_| e)
        }
        Err(e) => Err(e),
    }
}

pub fn replace_file(tmp: &Path, dest: &Path) -> io::Result<()> {
    let name = dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if let (Some(dir), true) = (dest.parent(), dest.exists()) {
        let aside = dir.join(format!(".{name}.old-{}", std::process::id()));
        rename_retrying(dest, &aside)?;
        if let Err(e) = rename_retrying(tmp, dest) {
            let _ = fs::rename(&aside, dest);
            return Err(e);
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with(&format!(".{name}.old-")) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        return Ok(());
    }
    rename_retrying(tmp, dest)
}

/// A rename that tries again for a few seconds when Windows answers "access denied" or "sharing violation": an
/// antivirus scanning a file just written keeps it open for a moment, and a rename meanwhile fails with one of those.
fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 12 && matches!(e.raw_os_error(), Some(5) | Some(32)) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(e) => return Err(e),
        }
    }
}

/// A command line for the system's shell (cmd.exe), passed through as typed.
pub fn shell(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.raw_arg(format!("/C {cmd}"));
    c
}

/// A helper program that must not open a console window of its own.
pub fn quiet(c: &mut Command) {
    c.creation_flags(CREATE_NO_WINDOW);
}

/// Starts a program that outlives this one (`shell.start`): this process isn't in the PHP server's job, so neither
/// is what it starts; its own process group, no console window, nothing to read or write. Its pid.
pub fn spawn_detached(program: &Path, args: &[String], cwd: Option<&Path>) -> io::Result<u32> {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let mut child = c.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Prepares the PHP server's command: no console window.
pub fn server_command(c: &mut Command) {
    quiet(c);
}

/// The PHP server has started: it joins the launcher's job object, which ends it when the launcher ends, however
/// the launcher ends.
pub fn server_started(child: &Child) {
    let job = job();
    if !job.is_null() {
        unsafe {
            AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
        }
    }
}

/// The one job object of this process, made the first time it's asked for and kept open for as long as the process
/// runs (closing it would end the servers in it).
fn job() -> HANDLE {
    static JOB: OnceLock<usize> = OnceLock::new();
    *JOB.get_or_init(|| unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        h as usize
    }) as HANDLE
}

/// Ends the PHP server (PHP's server on Windows has no worker processes: it's one process).
pub fn stop_server(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A handle to a process, if it exists and may be looked at.
fn open(pid: u32, access: u32) -> Option<HANDLE> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    if h.is_null() { None } else { Some(h) }
}

/// Is there a process with this pid?
pub fn process_alive(pid: u32) -> bool {
    let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
    let mut code = 0u32;
    let alive = unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32 };
    unsafe { CloseHandle(h) };
    alive
}

/// A running process's start time (100 ns units since 1601): with the pid it names one process for good, where a
/// pid alone is given out again to some other process once this one is gone. None once it has ended, even while
/// something still holds a handle to it (the shell that started it, a .cmd shim): Windows keeps the process object,
/// and its times, until the last handle closes, but that process is no longer running anything.
pub fn process_start(pid: u32) -> Option<u64> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut code = 0u32;
    let mut t: [FILETIME; 4] = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32 && GetProcessTimes(h, &mut t[0], &mut t[1], &mut t[2], &mut t[3]) != 0 };
    unsafe { CloseHandle(h) };
    ok.then(|| ((t[0].dwHighDateTime as u64) << 32) | t[0].dwLowDateTime as u64)
}

/// Ends a process. Windows has no polite signal for a program without a console (the app was asked through its
/// control channel first): asked or forced, it's terminated.
pub fn terminate(pid: u32, _force: bool) {
    if let Some(h) = open(pid, PROCESS_TERMINATE) {
        unsafe {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

// region Windows only: the Start Menu, the user's PATH, icons, starting at login, file types

/// The folder of this user's (or everyone's) Start Menu entries.
pub fn start_menu_dir(system: bool) -> Result<PathBuf> {
    let base = if system {
        PathBuf::from(std::env::var_os("ProgramData").context("there's no ProgramData folder")?)
    } else {
        dirs::config_dir().context("there's no application data folder")?
    };
    Ok(base.join("Microsoft").join("Windows").join("Start Menu").join("Programs"))
}

/// Where programs for everyone go (Program Files).
pub fn program_files() -> PathBuf {
    std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// A string for PowerShell: single-quoted.
fn ps(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Runs a short PowerShell script, without a window.
fn powershell(script: &str) -> Result<()> {
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script]).stdin(Stdio::null()).stdout(Stdio::null());
    quiet(&mut c);
    let out = c.output().context("can't run PowerShell")?;
    if !out.status.success() {
        bail!("PowerShell failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Writes a shortcut (.lnk) to `target`, with its arguments, icon (a .ico) and description.
pub fn shortcut(lnk: &Path, target: &Path, args: &str, icon: Option<&Path>, description: &str) -> Result<()> {
    if let Some(dir) = lnk.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath = {}; $s.Arguments = {}; $s.WorkingDirectory = {}; $s.Description = {};",
        ps(&lnk.to_string_lossy()),
        ps(&target.to_string_lossy()),
        ps(args),
        ps(&target.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default()),
        ps(&description.replace(['\r', '\n'], " ").chars().take(250).collect::<String>())
    );
    if let Some(i) = icon {
        script += &format!(" $s.IconLocation = {};", ps(&format!("{},0", i.to_string_lossy())));
    }
    script += " $s.Save()";
    powershell(&script).with_context(|| format!("can't write the shortcut {}", lnk.display()))
}

/// Adds a folder to this user's PATH (for new terminals), unless it's there. True when it was added.
pub fn add_to_user_path(dir: &Path) -> Result<bool> {
    let d = dir.to_string_lossy().to_string();
    if std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|x| x == dir)) {
        return Ok(false);
    }
    let script = format!(
        "$p = [Environment]::GetEnvironmentVariable('Path', 'User'); $d = {d}; if (($p -split ';') -contains $d) {{ exit 3 }}; \
         $n = if ([string]::IsNullOrEmpty($p)) {{ $d }} else {{ $p.TrimEnd(';') + ';' + $d }}; [Environment]::SetEnvironmentVariable('Path', $n, 'User')",
        d = ps(&d)
    );
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]).stdin(Stdio::null()).stdout(Stdio::null());
    quiet(&mut c);
    let out = c.output().context("can't run PowerShell")?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(3) => Ok(false),
        _ => bail!("can't change the PATH: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// Starting at login: the Run key of this user's registry. `command` = the command line to add; None removes the
/// entry.
pub fn run_at_login(id: &str, command: Option<&str>) -> Result<()> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let mut c = Command::new("reg");
    match command {
        Some(cmd) => c.args(["add", key, "/v", id, "/t", "REG_SZ", "/d", cmd, "/f"]),
        None => c.args(["delete", key, "/v", id, "/f"]),
    };
    c.stdin(Stdio::null()).stdout(Stdio::null());
    quiet(&mut c);
    let out = c.output().context("can't run reg")?;
    if !out.status.success() && command.is_some() {
        bail!("the registry refused: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// A file type an app owns, for the registry: the extension with its dot (".xcell"), its MIME type and what such files
/// are called.
pub struct FileTypeReg {
    pub ext: String,
    pub mime: String,
    pub label: String,
}

/// Registers an app's own file types with the registry's classes (this user's, under HKCU\Software\Classes; or
/// everyone's under HKLM for a system install): each extension gets a program id `<app id><ext>` holding the label,
/// the app's icon and "open" = the app with the file, is offered under "Open with" (OpenWithProgids), and becomes the
/// extension's default when no program has claimed it (a person's own choice in Explorer wins over that anyway).
/// Returns what was made, in the form `unregister_file_types` takes back: `class:<program id>` (a key to remove) and
/// `ext:<.ext>|<program id>|new|default|openwith` (the extension was made for it, only given its default, or only
/// offered).
pub fn register_file_types(id: &str, exe: &Path, icon: Option<&Path>, types: &[FileTypeReg], system: bool) -> Result<Vec<String>> {
    let mut made = Vec::new();
    for t in types {
        let progid = format!("{id}{}", t.ext);
        let key = RegKey::create(system, &progid)?;
        key.set_string(None, &t.label)?;
        if let Some(icon) = icon {
            RegKey::create(system, &format!(r"{progid}\DefaultIcon"))?.set_string(None, &format!("{},0", icon.display()))?;
        }
        RegKey::create(system, &format!(r"{progid}\shell\open\command"))?.set_string(None, &format!("\"{}\" \"%1\"", exe.display()))?;
        made.push(format!("class:{progid}"));
        let existed = RegKey::open(system, &t.ext).is_some();
        let ext = RegKey::create(system, &t.ext)?;
        let how = match ext.get_string(None) {
            Some(other) if other != progid => "openwith",
            _ => {
                ext.set_string(None, &progid)?;
                ext.set_string(Some("Content Type"), &t.mime)?;
                if existed { "default" } else { "new" }
            }
        };
        RegKey::create(system, &format!(r"{}\OpenWithProgids", t.ext))?.set_none(&progid)?;
        made.push(format!("ext:{}|{progid}|{how}", t.ext));
    }
    if !made.is_empty() {
        assoc_changed();
    }
    Ok(made)
}

/// Takes back what `register_file_types` made: the program ids go; an extension made for the app goes with them when
/// it still points at the app (another program's claim since stays), one only given its default loses that default
/// and content type when they're still the app's, and the "Open with" entry goes either way.
pub fn unregister_file_types(entries: &[String], system: bool) {
    let mut changed = false;
    for e in entries {
        if let Some(progid) = e.strip_prefix("class:") {
            RegKey::delete_tree(system, progid);
            changed = true;
        } else if let Some(rest) = e.strip_prefix("ext:") {
            let mut parts = rest.split('|');
            let (Some(ext), Some(progid), Some(how)) = (parts.next(), parts.next(), parts.next()) else { continue };
            if let Some(k) = RegKey::open(system, &format!(r"{ext}\OpenWithProgids")) {
                k.delete_value(progid);
            }
            let Some(k) = RegKey::open(system, ext) else { continue };
            if k.get_string(None).as_deref() == Some(progid) {
                match how {
                    "new" => {
                        drop(k);
                        RegKey::delete_tree(system, ext);
                    }
                    "default" => {
                        k.delete_value("");
                        k.delete_value("Content Type");
                    }
                    _ => {}
                }
            }
            changed = true;
        }
    }
    if changed {
        assoc_changed();
    }
}

/// Tells Explorer the file associations changed (icons and "open with" lists are refreshed).
fn assoc_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
}

/// A UTF-16 string with its terminator, for the registry functions.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// An open registry key under Software\Classes (HKCU, or HKLM for everyone), closed when dropped.
struct RegKey(HKEY);

impl RegKey {
    fn root(system: bool) -> HKEY {
        if system { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }
    }

    fn path(sub: &str) -> Vec<u16> {
        wide(&format!(r"Software\Classes\{sub}"))
    }

    /// Opens the key, making it if it isn't there.
    fn create(system: bool, sub: &str) -> Result<RegKey> {
        let mut h: HKEY = std::ptr::null_mut();
        let path = Self::path(sub);
        // SAFETY: valid pointers for the call's duration; the handle is closed in Drop.
        let r = unsafe { RegCreateKeyExW(Self::root(system), path.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_READ | KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) };
        if r != 0 {
            bail!("the registry refused Software\\Classes\\{sub} (error {r})");
        }
        Ok(RegKey(h))
    }

    /// Opens an existing key, to read and change it; None when it isn't there (or can't be opened).
    fn open(system: bool, sub: &str) -> Option<RegKey> {
        let mut h: HKEY = std::ptr::null_mut();
        let path = Self::path(sub);
        let r = unsafe { RegOpenKeyExW(Self::root(system), path.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut h) };
        (r == 0).then_some(RegKey(h))
    }

    /// The key and everything under it, gone (nothing happens when it isn't there).
    fn delete_tree(system: bool, sub: &str) {
        let path = Self::path(sub);
        unsafe { RegDeleteTreeW(Self::root(system), path.as_ptr()) };
    }

    /// A string value (None = the key's default value).
    fn set_string(&self, name: Option<&str>, value: &str) -> Result<()> {
        let n = wide(name.unwrap_or(""));
        let v = wide(value);
        let bytes = v.len() * 2;
        let r = unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, bytes as u32) };
        if r != 0 {
            bail!("the registry refused a value (error {r})");
        }
        Ok(())
    }

    /// An empty value of no type (how Windows marks an entry in OpenWithProgids).
    fn set_none(&self, name: &str) -> Result<()> {
        let n = wide(name);
        let r = unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, REG_NONE, std::ptr::null(), 0) };
        if r != 0 {
            bail!("the registry refused a value (error {r})");
        }
        Ok(())
    }

    /// A string value's text (None = the default value); None when it isn't there, isn't a string, or is empty.
    fn get_string(&self, name: Option<&str>) -> Option<String> {
        let n = wide(name.unwrap_or(""));
        let mut kind = 0u32;
        let mut size = 0u32;
        let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut size) };
        if r != 0 || kind != REG_SZ || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let mut got = (buf.len() * 2) as u32;
        let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr() as *mut u8, &mut got) };
        if r != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end])).filter(|s| !s.is_empty())
    }

    /// Removes a value ("" = the default value); nothing happens when it isn't there.
    fn delete_value(&self, name: &str) {
        let n = wide(name);
        unsafe { RegDeleteValueW(self.0, n.as_ptr()) };
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// A Windows icon file (.ico) from a PNG: the picture at 256 pixels at most (scaled down when bigger, padded square),
/// as a PNG inside the icon, which Windows reads since Vista.
pub fn icon_file(png: &Path, to: &Path) -> Result<()> {
    let bytes = fs::read(png)?;
    let mut decoder = ::png::Decoder::new(io::Cursor::new(bytes));
    decoder.set_transformations(::png::Transformations::EXPAND | ::png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().context("not a PNG")?;
    let mut buf = vec![0; reader.output_buffer_size().context("not a PNG")?];
    let info = reader.next_frame(&mut buf).context("not a PNG")?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        ::png::ColorType::Rgba => data.to_vec(),
        ::png::ColorType::Rgb => data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        ::png::ColorType::GrayscaleAlpha => data.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        ::png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => bail!("an unusual PNG"),
    };
    let (w, h) = (info.width as usize, info.height as usize);
    let (square, size) = square_icon(&rgba, w, h, 256);
    let mut out = Vec::new();
    {
        let mut enc = ::png::Encoder::new(&mut out, size as u32, size as u32);
        enc.set_color(::png::ColorType::Rgba);
        enc.set_depth(::png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&square)?;
    }
    let mut ico = Vec::with_capacity(out.len() + 22);
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    let dim = |n: usize| if n >= 256 { 0u8 } else { n as u8 };
    ico.extend_from_slice(&[dim(size), dim(size), 0, 0, 1, 0, 32, 0]);
    ico.extend_from_slice(&(out.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(&out);
    fs::write(to, ico)?;
    Ok(())
}

/// The picture scaled to fit `max` pixels (never up), centred on a transparent square: (pixels, side).
fn square_icon(rgba: &[u8], w: usize, h: usize, max: usize) -> (Vec<u8>, usize) {
    let longest = w.max(h).max(1);
    let scale = if longest > max { longest as f64 / max as f64 } else { 1.0 };
    let (nw, nh) = (((w as f64 / scale) as usize).max(1), ((h as f64 / scale) as usize).max(1));
    let side = nw.max(nh);
    let mut out = vec![0u8; side * side * 4];
    let (ox, oy) = ((side - nw) / 2, (side - nh) / 2);
    for y in 0..nh {
        let (sy0, sy1) = ((y as f64 * scale) as usize, (((y + 1) as f64 * scale) as usize).clamp(1, h).max((y as f64 * scale) as usize + 1));
        for x in 0..nw {
            let (sx0, sx1) = ((x as f64 * scale) as usize, (((x + 1) as f64 * scale) as usize).clamp(1, w).max((x as f64 * scale) as usize + 1));
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for sy in sy0..sy1.min(h) {
                for sx in sx0..sx1.min(w) {
                    let i = (sy * w + sx) * 4;
                    for c in 0..4 {
                        sum[c] += rgba[i + c] as u64;
                    }
                    n += 1;
                }
            }
            let o = ((oy + y) * side + ox + x) * 4;
            for c in 0..4 {
                out[o + c] = if n == 0 { 0 } else { (sum[c] / n) as u8 };
            }
        }
    }
    (out, side)
}

// endregion

/// `keep_log`: the launcher's stdout (`out`) and/or stderr (`err`) go to `f` from now on. Rust asks for the standard
/// handles at every write, so `SetStdHandle` is enough for its own output (WebView2's processes log for themselves).
pub fn redirect_output(f: &fs::File, out: bool, err: bool) {
    let h = f.as_raw_handle() as HANDLE;
    // SAFETY: plain Win32 calls with a handle this process owns; the file stays open (the caller keeps it).
    unsafe {
        if out {
            SetStdHandle(STD_OUTPUT_HANDLE, h);
        }
        if err {
            SetStdHandle(STD_ERROR_HANDLE, h);
        }
    }
}

/// Windows writes a crash of the window process to its own event log and Windows Error Reporting; nothing to add.
pub fn crash_notes() {}

/// The GUI launcher is a windows-subsystem program (no console window of its own flashes up for an app), so run from
/// a command prompt its output would vanish: when the standard handles are empty, it joins the parent's console
/// (`AttachConsole`) and opens it as stdin/stdout/stderr. Started from the menu or Explorer there's no parent
/// console and nothing changes (`keep_log` takes the output of installed apps to a file).
pub fn attach_console() {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    // SAFETY: plain Win32 calls; the names are NUL-terminated wide strings that live through the call.
    unsafe {
        let empty = |h: HANDLE| h.is_null() || h == INVALID_HANDLE_VALUE;
        if !empty(GetStdHandle(STD_OUTPUT_HANDLE)) || !empty(GetStdHandle(STD_ERROR_HANDLE)) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let open = |name: &str, access: u32| {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            CreateFileW(wide.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        let out = open("CONOUT$", GENERIC_READ | GENERIC_WRITE);
        if !empty(out) {
            SetStdHandle(STD_OUTPUT_HANDLE, out);
            SetStdHandle(STD_ERROR_HANDLE, out);
        }
        let input = open("CONIN$", GENERIC_READ | GENERIC_WRITE);
        if !empty(input) {
            SetStdHandle(STD_INPUT_HANDLE, input);
        }
    }
}

/// What the taskbar groups the windows by and the Start Menu entry is matched with: the application user model id,
/// set before any window exists (`app/win.rs` `prepare`).
pub fn app_user_model_id(id: &str) {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated wide string that lives through the call.
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
    }
}

/// One argument as CreateProcess's command line wants it (the rules CommandLineToArgvW reads by).
fn command_line_argument(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                slashes = 0;
                out.push('"');
                continue;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// "cols rows" as the size file says it.
fn pty_size(text: &str) -> Option<(u16, u16)> {
    let mut parts = text.split_whitespace().map(|p| p.parse::<u16>().ok());
    match (parts.next()??, parts.next()??) {
        (c, r) if (2..=1000).contains(&c) && (2..=1000).contains(&r) => Some((c, r)),
        _ => None,
    }
}

/// Runs `program` in a pseudo-console (ConPTY): what it prints comes out of this process's output as terminal
/// text, this process's input is what's typed, and `size` (a file holding "cols rows", read again a few times a
/// second) resizes it. Returns the program's exit code.
pub fn pty(cols: u16, rows: u16, size: Option<&Path>, out: Option<&Path>, program: &[String]) -> Result<i32> {
    // The output: this process's, or a file written in append mode (each write lands at its end, so whoever reads
    // it may cut its front off meanwhile).
    let mut sink: Box<dyn Write + Send> = match out {
        Some(p) => Box::new(fs::OpenOptions::new().create(true).append(true).open(p).with_context(|| format!("can't write {}", p.display()))?),
        None => Box::new(io::stdout()),
    };
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
    };
    const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
    let line = program.iter().map(|a| command_line_argument(a)).collect::<Vec<_>>().join(" ");
    let mut wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: plain Win32 calls with buffers and handles that live through them; each handle is closed once.
    unsafe {
        let (mut in_read, mut in_write, mut out_read, mut out_write): (HANDLE, HANDLE, HANDLE, HANDLE) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        if CreatePipe(&mut in_read, &mut in_write, std::ptr::null(), 0) == 0 || CreatePipe(&mut out_read, &mut out_write, std::ptr::null(), 0) == 0 {
            bail!("can't make the terminal's pipes: {}", io::Error::last_os_error());
        }
        let mut console: HPCON = std::mem::zeroed();
        let status = CreatePseudoConsole(COORD { X: cols as i16, Y: rows as i16 }, in_read, out_write, 0, &mut console);
        if status != 0 {
            bail!("this Windows has no pseudo-console (it needs Windows 10 1809 or newer): {status:#x}");
        }
        // The pseudo-console holds its own copies of these ends.
        CloseHandle(in_read);
        CloseHandle(out_write);

        let mut bytes = 0usize;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut bytes);
        let mut list = vec![0u8; bytes];
        let mut start: STARTUPINFOEXW = std::mem::zeroed();
        start.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Without this the program would write to this process's own (redirected) output instead of the console.
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        start.lpAttributeList = list.as_mut_ptr() as _;
        if InitializeProcThreadAttributeList(start.lpAttributeList, 1, 0, &mut bytes) == 0
            || UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, console as _, std::mem::size_of::<HPCON>(), std::ptr::null_mut(), std::ptr::null())
                == 0
        {
            let e = io::Error::last_os_error();
            ClosePseudoConsole(console);
            bail!("can't set the terminal up: {e}");
        }
        let mut made: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            std::ptr::null(),
            wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            std::ptr::null(),
            std::ptr::null(),
            &start.StartupInfo,
            &mut made,
        );
        let failed = io::Error::last_os_error();
        DeleteProcThreadAttributeList(start.lpAttributeList);
        if ok == 0 {
            ClosePseudoConsole(console);
            bail!("can't start {}: {failed}", program[0]);
        }
        CloseHandle(made.hThread);

        // What it prints, as it comes.
        let mut from_console = fs::File::from_raw_handle(out_read as _);
        let printing = std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            while let Ok(n) = from_console.read(&mut buf) {
                if n == 0 || sink.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = sink.flush();
            }
        });
        // What's typed.
        let mut to_console = fs::File::from_raw_handle(in_write as _);
        std::thread::spawn(move || {
            let mut input = io::stdin();
            let mut buf = [0u8; 4096];
            while let Ok(n) = input.read(&mut buf) {
                if n == 0 || to_console.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            // Input ending doesn't end the program: the pipe stays open until it does.
            std::thread::park();
        });
        // Its size, whenever the file says another.
        let handle = console as usize;
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let over = closed.clone();
        if let Some(file) = size.map(Path::to_path_buf) {
            std::thread::spawn(move || {
                let mut now = (cols, rows);
                loop {
                    std::thread::sleep(Duration::from_millis(150));
                    if let Some(wanted) = fs::read_to_string(&file).ok().as_deref().and_then(pty_size) {
                        if wanted != now && !over.load(std::sync::atomic::Ordering::SeqCst) {
                            now = wanted;
                            ResizePseudoConsole(handle as HPCON, COORD { X: wanted.0 as i16, Y: wanted.1 as i16 });
                        }
                    }
                }
            });
        }
        WaitForSingleObject(made.hProcess, INFINITE);
        let mut code = 0u32;
        GetExitCodeProcess(made.hProcess, &mut code);
        CloseHandle(made.hProcess);
        closed.store(true, std::sync::atomic::Ordering::SeqCst);
        // Closing the console sends what's left of its output and ends the printing thread's read.
        ClosePseudoConsole(console);
        let _ = printing.join();
        Ok(code as i32)
    }
}

#[cfg(test)]
mod pty_tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_for_a_command_line() {
        assert_eq!(command_line_argument("powershell.exe"), "powershell.exe");
        assert_eq!(command_line_argument("C:\\Program Files\\x.exe"), "\"C:\\Program Files\\x.exe\"");
        assert_eq!(command_line_argument("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(command_line_argument("C:\\dir with space\\"), "\"C:\\dir with space\\\\\"");
        assert_eq!(command_line_argument(""), "\"\"");
    }

    #[test]
    fn the_size_file_says_columns_then_rows() {
        assert_eq!(pty_size("120 40\n"), Some((120, 40)));
        assert_eq!(pty_size("120"), None);
        assert_eq!(pty_size("0 40"), None);
        assert_eq!(pty_size("x y"), None);
    }
}
