//! Linux (and other Unix): see mod.rs for what each function is for.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// What a control channel's file is called: a Unix socket.
pub const CONTROL_EXT: &str = "sock";

/// A connection on an app's control channel.
pub type ControlStream = UnixStream;

/// An app's open control channel.
pub struct ControlListener(UnixListener);

impl ControlListener {
    /// Every connection as it comes, for as long as the channel is open.
    pub fn incoming(&self) -> impl Iterator<Item = ControlStream> + '_ {
        self.0.incoming().flatten()
    }
}

/// Opens the app's control channel at `path`: a socket only this user can open (0600). `label` (the app's id, with
/// its profile) is only recorded on Windows, where the channel is a port.
pub fn control_listen(path: &Path, _label: &str) -> Result<ControlListener> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let _ = fs::remove_file(path);
    let l = UnixListener::bind(path).with_context(|| format!("can't open {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(ControlListener(l))
}

/// Connects to the control channel at `path`.
pub fn control_connect(path: &Path) -> io::Result<ControlStream> {
    UnixStream::connect(path)
}

/// Closes a control channel that this process opened: its file goes.
pub fn control_close(path: &Path) {
    let _ = fs::remove_file(path);
}

/// The control channels of one process of an app, for `phpxe-desktop stop`: the profile from its command line
/// (/proc), then the socket of a normal and of a development run.
pub fn control_paths_of(id: &str, pid: u32) -> Vec<PathBuf> {
    let profile = fs::read(format!("/proc/{pid}/cmdline")).ok().and_then(|c| {
        c.split(|&b| b == 0).filter_map(|a| std::str::from_utf8(a).ok()).find_map(|a| a.strip_prefix("--profile=").map(String::from))
    });
    [false, true].into_iter().filter_map(|dev| crate::launch::control_path(id, dev, profile.as_deref()).ok()).collect()
}

/// This user's private folder for running apps: $XDG_RUNTIME_DIR/phpxe-desktop, else a folder of this user's own in
/// /tmp; 0700, and refused when it belongs to someone else.
pub fn private_dir() -> Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let dir = match dirs::runtime_dir() {
        Some(d) => d.join("phpxe-desktop"),
        None => std::env::temp_dir().join(format!("phpxe-desktop-{uid}")),
    };
    fs::create_dir_all(&dir)?;
    let meta = fs::metadata(&dir)?;
    if meta.uid() != uid {
        bail!("{} belongs to someone else", dir.display());
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// Makes a file a program (0755).
pub fn make_executable(p: &Path) -> io::Result<()> {
    fs::set_permissions(p, fs::Permissions::from_mode(0o755))
}

/// Creates a file only this user can read (0600), for writing; `new` = it must not exist yet.
pub fn create_private(path: &Path, new: bool) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).mode(0o600);
    if new { o.create_new(true) } else { o.create(true).truncate(true) };
    o.open(path)
}

/// A file's mode bits, for the zip a build writes (what the file gets when unpacked on Linux).
pub fn file_mode(meta: &fs::Metadata) -> u32 {
    meta.permissions().mode() & 0o777
}

/// Is this process root (an installation for everyone)?
pub fn is_admin() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// A program this user can trust to run their app: a file owned by them or root that nobody else can write, in a
/// folder that's the same.
pub fn trusted_program(p: &Path) -> bool {
    let uid = unsafe { libc::getuid() };
    let Ok(target) = fs::canonicalize(p) else { return false };
    let ok = |m: &fs::Metadata| (m.uid() == uid || m.uid() == 0) && m.permissions().mode() & 0o022 == 0;
    match (fs::metadata(&target), target.parent().map(fs::metadata)) {
        (Ok(f), Some(Ok(d))) => f.is_file() && ok(&f) && ok(&d),
        _ => false,
    }
}

/// Random bytes from the system.
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    use std::io::Read;
    fs::File::open("/dev/urandom")?.read_exact(buf)
}

/// Replaces this process with the command (same pid: signals, the terminal and the exit code are simply its).
/// Returns only when it couldn't start.
pub fn exec(c: &mut Command) -> io::Error {
    c.exec()
}

/// Puts `tmp` in `dest`'s place.
pub fn replace_file(tmp: &Path, dest: &Path) -> io::Result<()> {
    fs::rename(tmp, dest)
}

/// Removes a file, even the program that is running (Unix unlinks it; the process keeps its copy).
pub fn remove_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

/// A command line for the system's shell.
pub fn shell(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    c
}

/// A helper program that must not open a window of its own (Windows: no console window).
pub fn quiet(_c: &mut Command) {}

/// Prepares the PHP server's command: its own process group (so its workers stop with it), and gone when the
/// launcher is.
pub fn server_command(c: &mut Command) {
    unsafe {
        c.pre_exec(|| {
            libc::setpgid(0, 0);
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

/// The PHP server has started (Windows ties it to the launcher here).
pub fn server_started(_child: &Child) {}

/// Starts a program that outlives this one (`shell.start`): its own session (setsid), nothing to read or write, and
/// a thread waits for it so it never lingers as a zombie. Its pid.
pub fn spawn_detached(program: &Path, args: &[String], cwd: Option<&Path>) -> io::Result<u32> {
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = c.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Ends the PHP server: SIGTERM to its whole group, SIGKILL when it hasn't left after a moment.
pub fn stop_server(child: &mut Child) {
    let pid = child.id() as i32;
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = child.wait();
}

/// Is there a process with this pid?
pub fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// A process's start time (clock ticks since boot, from /proc/<pid>/stat): with the pid it names one process for
/// good, where a pid alone is given out again to some other process once this one is gone.
pub fn process_start(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(19)?.parse().ok()
}

/// Ends a process: asks it (SIGTERM), or kills it (`force`).
pub fn terminate(pid: u32, force: bool) {
    unsafe { libc::kill(pid as i32, if force { libc::SIGKILL } else { libc::SIGTERM }) };
}

/// `keep_log`: the launcher's stdout (`out`) and/or stderr (`err`) go to `f` from now on (dup2 over the descriptors,
/// so WebKit's and GStreamer's own messages land there too).
pub fn redirect_output(f: &fs::File, out: bool, err: bool) {
    use std::os::unix::io::AsRawFd;
    for (fd, on) in [(1, out), (2, err)] {
        if on {
            // SAFETY: both descriptors are open; dup2 only replaces fd's entry.
            unsafe {
                libc::dup2(f.as_raw_fd(), fd);
            }
        }
    }
}

/// The fatal signals (SIGSEGV, BUS, ILL, FPE, ABRT) get a handler that writes which signal and the stack (each
/// frame's library and offset: enough to tell WebKit from a driver from GStreamer) to stderr (the terminal, or
/// launcher.log), then lets the signal end the process as before, core dump included (`SA_RESETHAND`: a second fault
/// inside the handler ends it too). glibc only: musl has no `backtrace`.
pub fn crash_notes() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        for sig in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT] {
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = crashed as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESETHAND | libc::SA_NODEFER;
            libc::sigemptyset(&mut a.sa_mask);
            libc::sigaction(sig, &a, std::ptr::null_mut());
        }
    }
}

/// The handler: only write(2) and glibc's backtrace, which need no allocation.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
extern "C" fn crashed(sig: libc::c_int, _: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let name: &[u8] = match sig {
        libc::SIGSEGV => b"segmentation fault",
        libc::SIGBUS => b"bus error",
        libc::SIGILL => b"illegal instruction",
        libc::SIGFPE => b"arithmetic error",
        libc::SIGABRT => b"abort",
        _ => b"fatal signal",
    };
    let digits = [b'0' + ((sig / 10) % 10) as u8, b'0' + (sig % 10) as u8];
    unsafe {
        let out = |b: &[u8]| {
            libc::write(2, b.as_ptr() as *const libc::c_void, b.len());
        };
        out(b"\n---- the window process crashed: ");
        out(name);
        out(b" (signal ");
        out(if sig >= 10 { &digits[..] } else { &digits[1..] });
        out(b"); the stack, newest first:\n");
        let mut frames = [std::ptr::null_mut::<libc::c_void>(); 64];
        let n = libc::backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int);
        libc::backtrace_symbols_fd(frames.as_ptr(), n, 2);
        out(b"---- the process ends now\n");
        libc::raise(sig);
    }
}

/// A console is always there on Unix (or the output was sent somewhere by whoever started the process).
pub fn attach_console() {}

/// A program in a pseudo-terminal (Windows: ConPTY). Here script(1) gives one, and stty sizes it.
pub fn pty(_cols: u16, _rows: u16, _size: Option<&Path>, _out: Option<&Path>, _program: &[String]) -> Result<i32> {
    anyhow::bail!("pty is for Windows: on Linux, script(1) runs a program in a pseudo-terminal")
}
