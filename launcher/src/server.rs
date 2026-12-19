//! The app's PHP: PHP's built-in web server on a free port of 127.0.0.1, behind our router (router.php), answering
//! only the app's own windows (a token per run). It stops with the launcher, even if the launcher crashes.

use crate::manifest::{Manifest, Places};
use crate::runtime::Php;
use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

pub const ROUTER: &str = include_str!("../assets/router.php");
pub const DESKTOP_PHP: &str = include_str!("../../php/src/Desktop.php");
pub const DESKTOP_EXCEPTION_PHP: &str = include_str!("../../php/src/DesktopException.php");

pub struct Options {
    pub dev: bool,
    /// The control socket PHP talks to the windows through.
    pub control: PathBuf,
    /// The arguments the app was started with.
    pub args: Vec<String>,
    /// `--phpxe-profile`: a separate instance of the app (its own port and storage).
    pub profile: Option<String>,
    /// The app's own file (the one with the payload), so the app can start another copy of itself; none in `run`.
    pub file: Option<PathBuf>,
}

pub struct Server {
    child: Child,
    pub port: u16,
    pub token: String,
    pub log: Option<PathBuf>,
    /// The local API's secret ("" without one) and the file that advertises it.
    pub secret: String,
    advert: Option<PathBuf>,
}

impl Server {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The first address a window opens: it hands over the token (which becomes a cookie).
    pub fn first_url(&self, path: &str) -> String {
        // The token goes in the query, before any #fragment (a page like "/#/watch/5" keeps its fragment).
        let (path, fragment) = path.split_once('#').map_or((path, String::new()), |(p, f)| (p, format!("#{f}")));
        let sep = if path.contains('?') { '&' } else { '?' };
        format!("{}{}{}__phpxe={}{}", self.origin(), path, sep, self.token, fragment)
    }

    /// Still running? (None = yes; Some(why) = it stopped.)
    pub fn stopped(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(format!("PHP stopped ({status}){}", self.log_tail())),
            _ => None,
        }
    }

    fn log_tail(&self) -> String {
        let Some(log) = &self.log else { return String::new() };
        let Ok(mut f) = File::open(log) else { return String::new() };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(2000)));
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        let s = s.trim();
        if s.is_empty() { String::new() } else { format!(":\n{s}") }
    }

    pub fn stop(&mut self) {
        self.unadvertise();
        let pid = self.child.id() as i32;
        // PHP's workers are its children: the whole group goes.
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}

impl Server {
    /// Tells this user's other programs where the local API is: services/<id>.json in the private folder (0600):
    /// {id, name, version, url, secret, paths, pid}.
    fn advertise(&mut self, m: &Manifest, places: &Places) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = crate::launch::private_dir()?.join("services");
        fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}.json", m.id));
        let tmp = dir.join(format!(".{}.{}.tmp", m.id, std::process::id()));
        let body = serde_json::json!({
            "id": m.id, "name": m.name, "version": places.version, "url": self.origin(), "secret": self.secret,
            "paths": m.local_api, "pid": std::process::id(),
        });
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        std::io::Write::write_all(&mut f, serde_json::to_string_pretty(&body)?.as_bytes())?;
        fs::rename(&tmp, &file)?;
        self.advert = Some(file);
        Ok(())
    }

    /// Removes the advert, unless another run of the app has written its own since.
    fn unadvertise(&mut self) {
        if let Some(file) = self.advert.take() {
            let ours = fs::read_to_string(&file)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .is_some_and(|v| v["pid"].as_u64() == Some(std::process::id() as u64));
            if ours {
                let _ = fs::remove_file(&file);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.stop();
        }
    }
}

/// A random token for this run.
pub fn token() -> String {
    let mut b = [0u8; 24];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("no /dev/urandom");
    hex::encode(b)
}

/// A path under the app's code (a folder, or a phar:// URL that Path::join would still treat as a path).
pub fn join(code: &Path, rel: &str) -> String {
    format!("{}/{}", code.to_string_lossy().trim_end_matches('/'), rel.trim_start_matches("./").trim_start_matches('/'))
}

/// Writes the router and the PHP library where PHP can read them: `<cache>/run/`.
pub fn support_files(places: &Places) -> Result<(PathBuf, PathBuf)> {
    let dir = places.cache.join("run");
    fs::create_dir_all(&dir)?;
    let write = |name: &str, text: &str| -> Result<PathBuf> {
        let p = dir.join(name);
        if fs::read_to_string(&p).ok().as_deref() != Some(text) {
            fs::write(&p, text)?;
        }
        Ok(p)
    };
    let router = write("router.php", ROUTER)?;
    write("Desktop.php", DESKTOP_PHP)?;
    write("DesktopException.php", DESKTOP_EXCEPTION_PHP)?;
    let lib = write(
        "desktop.php",
        "<?php\nif (!class_exists(\\Phpxe\\Desktop\\Desktop::class, false)) {\n    require_once __DIR__ . '/DesktopException.php';\n    require_once __DIR__ . '/Desktop.php';\n}\n",
    )?;
    Ok((router, lib))
}

/// The environment the app's PHP gets (also used for install hooks).
pub fn environment(m: &Manifest, places: &Places, token: &str, opts: &Options) -> Vec<(String, String)> {
    let mut env = vec![
        ("PHPXE_DESKTOP".to_string(), "1".to_string()),
        ("PHPXE_DEV".into(), if opts.dev { "1" } else { "0" }.into()),
        ("PHPXE_TOKEN".into(), token.into()),
        ("PHPXE_LOCAL_API".into(), serde_json::to_string(&m.local_api).unwrap_or_else(|_| "[]".into())),
        ("PHPXE_CONTROL".into(), opts.control.to_string_lossy().into()),
        ("PHPXE_APP_ID".into(), m.id.clone()),
        ("PHPXE_APP_VERSION".into(), places.version.clone()),
        ("PHPXE_APP_HASH".into(), places.hash.clone()),
        ("PHPXE_APP_ROOT".into(), places.code.to_string_lossy().into()),
        ("PHPXE_DATA".into(), places.data.to_string_lossy().into()),
        ("PHPXE_CACHE".into(), places.cache.to_string_lossy().into()),
        ("PHPXE_ARGS".into(), serde_json::to_string(&opts.args).unwrap_or_else(|_| "[]".into())),
        ("PHPXE_DOCROOT".into(), join(&places.code, &m.docroot)),
        ("PHPXE_ENTRY".into(), join(&places.code, &m.entry)),
        ("PHPXE_PROFILE".into(), opts.profile.clone().unwrap_or_default()),
        ("PHPXE_PROFILE_DIR".into(), opts.profile.as_deref().map(|p| places.profile_dir(p).to_string_lossy().into_owned()).unwrap_or_default()),
        ("PHPXE_APP_FILE".into(), opts.file.as_deref().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
    ];
    let mounts: serde_json::Map<String, serde_json::Value> =
        m.mounts.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(places.expand(v)))).collect();
    env.push(("PHPXE_MOUNTS".into(), serde_json::Value::Object(mounts).to_string()));
    // An app that needs another version of the command than the shared one runs with a stored copy first on its PATH.
    if let Some(range) = m.requires.get(crate::requires::COMMAND) {
        if let Some(exe) = crate::requires::command_for(range) {
            let dir = exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let joined = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path))).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            env.push(("PATH".into(), joined));
            env.push(("PHPXE_DESKTOP_COMMAND".into(), exe.to_string_lossy().into()));
        }
    }
    for (k, v) in &m.env {
        env.push((k.clone(), places.expand(v)));
    }
    env
}

/// Creates the folders the app asked for (and its data and cache folders).
pub fn folders(m: &Manifest, places: &Places) -> Result<()> {
    fs::create_dir_all(&places.data).with_context(|| format!("can't create {}", places.data.display()))?;
    fs::create_dir_all(&places.cache)?;
    for f in m.folders.iter().chain(m.mounts.values()) {
        let p = places.expand(f);
        fs::create_dir_all(&p).with_context(|| format!("can't create {p}"))?;
    }
    Ok(())
}

pub fn start(php: &Php, m: &Manifest, places: &Places, opts: &Options) -> Result<Server> {
    folders(m, places)?;
    if let Some(p) = &opts.profile {
        let dir = places.profile_dir(p);
        fs::create_dir_all(&dir).with_context(|| format!("can't create {}", dir.display()))?;
    }
    let (router, lib) = support_files(places)?;
    if places.code == places.app && !places.app.join(&m.entry).is_file() {
        bail!("the app's entry {} doesn't exist", m.entry);
    }
    let token = token();
    let secret = if m.local_api.is_empty() { String::new() } else { self::token() };
    let log = if opts.dev { None } else { Some(places.cache.join("logs/php.log")) };
    let mut last = String::new();
    // The same port every run when it's free, so the window's storage (localStorage, IndexedDB) belongs to one
    // address and stays; another one when something else has it.
    let preferred = m.php.port.unwrap_or_else(|| stable_port(&m.id, opts.dev, opts.profile.as_deref()));
    for attempt in 0..4 {
        let port = if attempt == 0 && port_free(preferred) { preferred } else { free_port()? };
        let mut c = php.command();
        for (k, v) in &m.php.ini {
            c.arg("-d").arg(format!("{k}={v}"));
        }
        // A packed app's docroot is inside its phar: the router serves it, so -t only needs a real folder.
        let docroot = if places.app.join(&m.docroot).is_dir() { places.app.join(&m.docroot) } else { places.app.clone() };
        c.arg("-S").arg(format!("127.0.0.1:{port}")).arg("-t").arg(docroot).arg(&router);
        c.current_dir(&places.app);
        for k in crate::settings::applied() {
            c.env_remove(k);
        }
        for (k, v) in environment(m, places, &token, opts) {
            c.env(k, v);
        }
        c.env("PHPXE_LIB", &lib);
        c.env("PHPXE_LOCAL_SECRET", &secret);
        c.env("PHP_CLI_SERVER_WORKERS", m.php.workers.unwrap_or(4).clamp(1, 64).to_string());
        c.stdin(Stdio::null());
        match &log {
            Some(path) => {
                fs::create_dir_all(path.parent().unwrap())?;
                rotate(path);
                let f = OpenOptions::new().create(true).append(true).open(path)?;
                c.stdout(f.try_clone()?).stderr(f);
            }
            None => {
                c.stdout(Stdio::inherit()).stderr(Stdio::inherit());
            }
        }
        unsafe {
            use std::os::unix::process::CommandExt;
            c.pre_exec(|| {
                // Its own process group (so its workers stop with it), and gone when the launcher is.
                libc::setpgid(0, 0);
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let child = c.spawn().with_context(|| format!("can't start {}", php.binary.display()))?;
        let mut server = Server { child, port, token: token.clone(), log: log.clone(), secret: secret.clone(), advert: None };
        match wait_ready(&mut server) {
            Ok(()) => {
                if !m.local_api.is_empty() {
                    server.advertise(m, places).context("can't advertise the local API")?;
                }
                return Ok(server);
            }
            Err(e) => last = e.to_string(),
        }
    }
    bail!("PHP didn't start: {last}")
}

fn wait_ready(s: &mut Server) -> Result<()> {
    let addr: SocketAddr = format!("127.0.0.1:{}", s.port).parse()?;
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        if let Some(why) = s.stopped() {
            bail!("{why}");
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    bail!("it didn't answer within 15 seconds")
}

/// 20000–49999, from the app's id (and another one while developing).
fn stable_port(id: &str, dev: bool, profile: Option<&str>) -> u16 {
    let mut h: u32 = 2166136261;
    let tail = format!("{}{}", if dev { "#dev" } else { "" }, profile.map(|p| format!("@{p}")).unwrap_or_default());
    for b in id.bytes().chain(tail.bytes()) {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    20000 + (h % 30000) as u16
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Keeps the log small: over 2 MB, the old one becomes php.log.1.
fn rotate(path: &Path) {
    if fs::metadata(path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = fs::rename(path, path.with_extension("log.1"));
    }
}
