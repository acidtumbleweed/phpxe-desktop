//! The app's PHP: PHP's built-in web server on a free port of 127.0.0.1, behind our router (router.php), answering
//! only the app's own windows (a token per run). It stops with the launcher, even if the launcher crashes.

use crate::manifest::{Manifest, Places};
use crate::runtime::Php;
use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    /// The PHP servers: one (PHP's own workers share the port), or one per worker behind `door` (`pooled`).
    children: Vec<Child>,
    /// The front door of a pool: closed by `stop`.
    door: Option<Door>,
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
        for c in &mut self.children {
            if let Ok(Some(status)) = c.try_wait() {
                return Some(format!("PHP stopped ({status}){}", self.log_tail()));
            }
        }
        None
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
        if let Some(door) = self.door.take() {
            door.close();
        }
        // PHP's workers are its children: the whole group goes (platform.rs).
        for c in &mut self.children {
            crate::platform::stop_server(c);
        }
    }
}

impl Server {
    /// Tells this user's other programs where the local API is: services/<id>.json in the private folder (0600):
    /// {id, name, version, url, secret, paths, pid}.
    fn advertise(&mut self, m: &Manifest, places: &Places) -> Result<()> {
        let dir = crate::launch::private_dir()?.join("services");
        fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}.json", m.id));
        let tmp = dir.join(format!(".{}.{}.tmp", m.id, std::process::id()));
        let body = serde_json::json!({
            "id": m.id, "name": m.name, "version": places.version, "url": self.origin(), "secret": self.secret,
            "paths": m.local_api, "pid": std::process::id(),
        });
        let mut f = crate::platform::create_private(&tmp, false)?;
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
        if self.door.is_some() || self.children.iter_mut().any(|c| matches!(c.try_wait(), Ok(None))) {
            self.stop();
        }
    }
}

/// A random token for this run.
pub fn token() -> String {
    let mut b = [0u8; 24];
    crate::platform::random_bytes(&mut b).expect("no random numbers from the system");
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
    let log = if opts.dev { None } else { Some(places.cache.join("logs").join("php.log")) };
    let mut last = String::new();
    // The same port every run when it's free, so the window's storage (localStorage, IndexedDB) belongs to one
    // address and stays; another one when something else has it.
    let preferred = m.php.port.unwrap_or_else(|| stable_port(&m.id, opts.dev, opts.profile.as_deref()));
    let workers = m.php.workers.unwrap_or(4).clamp(1, 64) as usize;
    let pool = pooled() && workers > 1;
    // One PHP server on a port: the window's own port, or a pool member's behind the front door (`front`).
    let spawn = |port: u16, front: u16| -> Result<Child> {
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
        c.env("PHPXE_PORT", front.to_string());
        // What the app may count on at once (an app long-polls only with more than one), pool or PHP's own workers.
        c.env("PHP_CLI_SERVER_WORKERS", workers.to_string());
        c.stdin(Stdio::null());
        match &log {
            Some(path) => {
                fs::create_dir_all(path.parent().unwrap())?;
                let f = OpenOptions::new().create(true).append(true).open(path)?;
                c.stdout(f.try_clone()?).stderr(f);
            }
            None => {
                c.stdout(Stdio::inherit()).stderr(Stdio::inherit());
            }
        }
        // Its own process group (so its workers stop with it), and gone when the launcher is (platform.rs).
        crate::platform::server_command(&mut c);
        let child = c.spawn().with_context(|| format!("can't start {}", php.binary.display()))?;
        crate::platform::server_started(&child);
        Ok(child)
    };
    if let Some(path) = &log {
        fs::create_dir_all(path.parent().unwrap())?;
        rotate(path);
    }
    for attempt in 0..4 {
        let mut server = Server { children: Vec::new(), door: None, port: 0, token: token.clone(), log: log.clone(), secret: secret.clone(), advert: None };
        let ready = if pool {
            // The front door takes the window's port first, so nothing else can; each PHP gets a port of its own.
            let listener = match TcpListener::bind(("127.0.0.1", if attempt == 0 { preferred } else { 0 })).or_else(|_| TcpListener::bind("127.0.0.1:0")) {
                Ok(l) => l,
                Err(e) => {
                    last = e.to_string();
                    continue;
                }
            };
            server.port = listener.local_addr()?.port();
            let mut ports = Vec::new();
            for _ in 0..workers {
                let port = free_port()?;
                server.children.push(spawn(port, server.port)?);
                ports.push(port);
            }
            let ready = wait_ready(&mut server, &ports);
            if ready.is_ok() {
                server.door = Some(Door::open(listener, ports));
            }
            ready
        } else {
            server.port = if attempt == 0 && port_free(preferred) { preferred } else { free_port()? };
            server.children.push(spawn(server.port, server.port)?);
            let ports = [server.port];
            wait_ready(&mut server, &ports)
        };
        match ready {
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

/// Every one of the PHP servers on `ports` takes connections.
fn wait_ready(s: &mut Server, ports: &[u16]) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(15);
    let mut waiting: Vec<u16> = ports.to_vec();
    while Instant::now() < until {
        if let Some(why) = s.stopped() {
            bail!("{why}");
        }
        waiting.retain(|port| TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], *port)), Duration::from_millis(200)).is_err());
        if waiting.is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    bail!("it didn't answer within 15 seconds")
}

/// Whether the app's PHP is a pool of servers behind a front door instead of one server with PHP's own workers.
/// PHP's built-in server has workers (PHP_CLI_SERVER_WORKERS) only where it can fork: not on Windows, where it
/// answered one request at a time, so a page's requests queued behind each other and a request that waits (a long
/// poll, a slow git) held up everything. `PHPXE_SERVER_POOL` = 1 or 0 says so on any system (tests; a way back).
fn pooled() -> bool {
    match std::env::var("PHPXE_SERVER_POOL").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => cfg!(windows),
    }
}

/// The front door of a pool: it listens on the window's port and hands each connection to the PHP server with the
/// fewest connections open (each answers one request at a time and closes the connection after it), passing bytes
/// both ways untouched. Threads, no async: an app has a handful of connections.
struct Door {
    port: u16,
    closed: Arc<AtomicBool>,
}

impl Door {
    fn open(listener: TcpListener, ports: Vec<u16>) -> Door {
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let closed = Arc::new(AtomicBool::new(false));
        let busy: Arc<Vec<AtomicUsize>> = Arc::new(ports.iter().map(|_| AtomicUsize::new(0)).collect());
        let flag = closed.clone();
        std::thread::spawn(move || {
            let mut next = 0usize;
            for client in listener.incoming() {
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(client) = client else { continue };
                // The least busy one, looking from a different start each time so equals take turns.
                next = (next + 1) % ports.len();
                let i = (0..ports.len()).map(|k| (next + k) % ports.len()).min_by_key(|i| busy[*i].load(Ordering::SeqCst)).unwrap_or(0);
                busy[i].fetch_add(1, Ordering::SeqCst);
                let (busy, port) = (busy.clone(), ports[i]);
                std::thread::spawn(move || {
                    pass(client, port);
                    busy[i].fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Door { port, closed }
    }

    /// Stops listening: the flag, then a connection of our own so the waiting accept sees it.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], self.port)), Duration::from_millis(200));
    }
}

/// One connection, passed to the PHP server on `port` and back until PHP has answered and closed.
fn pass(client: TcpStream, port: u16) {
    let Ok(php) = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(5)) else { return };
    let _ = client.set_nodelay(true);
    let _ = php.set_nodelay(true);
    let (Ok(mut from_client), Ok(mut to_php)) = (client.try_clone(), php.try_clone()) else { return };
    // The request, as it comes: when the window has sent everything (or gone), PHP is told there's no more.
    let up = std::thread::spawn(move || {
        let _ = std::io::copy(&mut from_client, &mut to_php);
        let _ = to_php.shutdown(Shutdown::Write);
    });
    let (mut from_php, mut to_client) = (php, client);
    let _ = std::io::copy(&mut from_php, &mut to_client);
    // PHP closed (its answer is complete) or the window went: both ends close, which also ends the other direction.
    let _ = to_client.shutdown(Shutdown::Both);
    let _ = from_php.shutdown(Shutdown::Both);
    let _ = up.join();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn ask(port: u16, path: &str) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
        let mut s = String::new();
        let _ = c.read_to_string(&mut s);
        s
    }

    /// A stand-in PHP server: one request at a time, `hold` before each answer, its own port in the body.
    fn backend(hold: Duration) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { continue };
                let mut buf = [0u8; 2048];
                let n = c.read(&mut buf).unwrap_or(0);
                std::thread::sleep(hold);
                let host = String::from_utf8_lossy(&buf[..n]).lines().find(|l| l.starts_with("Host:")).unwrap_or("").to_string();
                let body = format!("{port} {host}");
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        port
    }

    #[test]
    fn the_door_shares_connections_between_servers_that_answer_one_at_a_time() {
        let ports: Vec<u16> = (0..4).map(|_| backend(Duration::from_millis(400))).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let front = listener.local_addr().unwrap().port();
        let door = Door::open(listener, ports.clone());
        let started = Instant::now();
        let asks: Vec<_> = (0..4).map(|_| std::thread::spawn(move || ask(front, "/"))).collect();
        let answers: Vec<String> = asks.into_iter().map(|t| t.join().unwrap()).collect();
        let took = started.elapsed();
        assert!(took < Duration::from_millis(1200), "four waits of 0.4 s at once took {took:?}: they queued");
        let mut served: Vec<u16> = answers.iter().map(|a| a.rsplit("\r\n\r\n").next().unwrap().split(' ').next().unwrap().parse().unwrap()).collect();
        served.sort();
        let mut all = ports.clone();
        all.sort();
        assert_eq!(served, all, "each server took one");
        assert!(answers[0].contains(&format!("Host: 127.0.0.1:{front}")), "the request reaches PHP untouched: {}", answers[0]);
        door.close();
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpListener::bind(("127.0.0.1", front)).is_ok(), "a closed door frees its port");
    }

    #[test]
    fn a_pool_is_for_windows_unless_said_otherwise() {
        // (One test reads and sets the variable: tests share the process's environment.)
        unsafe { std::env::remove_var("PHPXE_SERVER_POOL") };
        assert_eq!(pooled(), cfg!(windows));
        unsafe { std::env::set_var("PHPXE_SERVER_POOL", "1") };
        assert!(pooled());
        unsafe { std::env::set_var("PHPXE_SERVER_POOL", "0") };
        assert!(!pooled());
        unsafe { std::env::remove_var("PHPXE_SERVER_POOL") };
    }
}
