//! phpxe-desktop.json: what an app is, how it runs, how its windows look and how it installs.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "phpxe-desktop.json";

/// The most `offers` may weigh as JSON: it's copied into installed.json, which stores read for every app.
pub const MAX_OFFERS: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// Reverse-DNS id, e.g. "com.example.notes": names the data, cache and install folders.
    pub id: String,
    pub name: String,
    /// "window" (pages in the app's windows) or "console" (a command for the terminal: the entry runs with its
    /// arguments, stdin/stdout and exit code; no server, no windows).
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The folder served to the window, relative to the app (e.g. "public").
    #[serde(default = "default_docroot")]
    pub docroot: String,
    /// The front controller every request that isn't a file goes to, relative to the app.
    #[serde(default = "default_entry")]
    pub entry: String,
    /// The first page the main window opens.
    #[serde(default = "default_start")]
    pub start: String,
    #[serde(default)]
    pub php: PhpConfig,
    /// What else the app needs, by version range: "phpxe-desktop" (the installed command, for apps that call it) and
    /// other apps by id, e.g. {"phpxe-desktop": ">=0.5.5", "com.acidtumbleweed.xeagent": ">=0.2"}. PHP itself is
    /// `php`. Stores (xe-market) fetch these before the app; `doctor` and the app's own start say what's missing.
    #[serde(default)]
    pub requires: BTreeMap<String, String>,
    #[serde(default)]
    pub window: WindowConfig,
    /// Environment for PHP: values may use {data}, {cache}, {app}, {home}, {downloads}, {version}, {hash}.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// URL prefixes served from folders outside the app, e.g. {"/uploads": "{data}/uploads"}.
    #[serde(default)]
    pub mounts: BTreeMap<String, String>,
    /// Folders to create on first run, e.g. ["{data}/storage"].
    #[serde(default)]
    pub folders: Vec<String>,
    /// A second start (e.g. opening a file from the file manager) goes to the running app instead.
    #[serde(default = "yes")]
    pub single_instance: bool,
    #[serde(default)]
    pub build: BuildConfig,
    #[serde(default)]
    pub dev: DevConfig,
    #[serde(default)]
    pub install: InstallConfig,
    /// Running without a window: a tray icon, staying on when its windows close, starting at login.
    #[serde(default)]
    pub background: BackgroundConfig,
    /// URL prefixes other programs of this OS user may call (e.g. ["/v1/"]): the launcher advertises the address and a
    /// secret in $XDG_RUNTIME_DIR/phpxe-desktop/services/<id>.json (readable by this user only) and the router lets
    /// requests that carry it through to the entry. The app decides what each caller may do.
    #[serde(default)]
    pub local_api: Vec<String>,
    /// What this app offers other apps, by their id, e.g. {"com.acidtumbleweed.xewidget": {"widgets": [...]}}: copied
    /// as it is into installed.json, so those apps can see it without starting this one. Each app reads its own entry.
    #[serde(default)]
    pub offers: BTreeMap<String, serde_json::Value>,
    /// What the app keeps in its cache folder, so people can choose what to clear (`phpxe-desktop cache`, xe-control):
    /// each a path inside `{cache}`, named and explained. Copied into installed.json like `offers`.
    #[serde(default)]
    pub cache: Vec<CacheEntry>,
}

/// One thing an app keeps in its cache folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheEntry {
    /// A folder or file inside the cache folder, e.g. "thumbs".
    pub path: String,
    /// Its name for people: "Thumbnails".
    pub label: String,
    /// What clearing it means: "Made again when you open a folder (slow for big ones)".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// Better kept: clearing it costs people something (shown with a warning, never picked by default).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
}

/// The cache folder's own parts (phpxe-desktop's): an app's `cache` entries can't name them.
pub const CACHE_RESERVED: &[&str] = &["versions", "run", "logs", "webview"];
pub const MAX_CACHE_ENTRIES: usize = 20;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundConfig {
    /// An icon in the system tray (Open, Quit). Shown where the desktop has a tray (StatusNotifier); elsewhere the
    /// app behaves as if there were none.
    #[serde(default)]
    pub tray: bool,
    /// Closing its windows leaves it running (default: when it has a tray). Without a tray the window minimises.
    #[serde(default)]
    pub keep_running: Option<bool>,
    /// Starts at login (in the background) once installed; people can switch it (`app.autostart`).
    #[serde(default)]
    pub autostart: bool,
    /// A path of the app the launcher asks for (GET) once its server is up, on every start, with or without a window:
    /// where a background app opens what it shows by itself (desktop widgets).
    #[serde(default)]
    pub on_start: Option<String>,
    /// A path of the app the launcher asks for (GET) every `minutes` while it runs, window or not: work that has to
    /// happen now and then without anyone looking (checking for updates, a sync).
    #[serde(default)]
    pub timer: Option<TimerConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimerConfig {
    pub path: String,
    /// 1 to 1440.
    pub minutes: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PhpConfig {
    /// A version range: ">=8.2", "^8.3", ">=8.2 <8.5".
    #[serde(default)]
    pub version: String,
    /// Extensions the app needs, e.g. ["pdo_sqlite", "mbstring"].
    #[serde(default)]
    pub extensions: Vec<String>,
    /// php.ini settings, passed as -d.
    #[serde(default)]
    pub ini: BTreeMap<String, String>,
    /// How many PHP workers answer requests at once (PHP_CLI_SERVER_WORKERS).
    #[serde(default)]
    pub workers: Option<u32>,
    /// The port on 127.0.0.1 (default: one picked from the id, the same every run while it's free).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_height")]
    pub height: f64,
    #[serde(default)]
    pub min_width: Option<f64>,
    #[serde(default)]
    pub min_height: Option<f64>,
    #[serde(default = "yes")]
    pub resizable: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default = "yes")]
    pub decorations: bool,
    /// A PNG in the app (the window's and the menu entry's icon).
    #[serde(default)]
    pub icon: Option<String>,
    /// The browser's own right-click menu (Back, Reload, Inspect…). Text fields keep theirs either way.
    #[serde(default)]
    pub context_menu: bool,
    /// Let other sites' frames inside the app keep their own cookies (WebKitGTK refuses third-party cookies by default;
    /// embedded players from other sites can need them to play).
    #[serde(default)]
    pub third_party_cookies: bool,
    /// Colour shown while the first page loads ("#rrggbb").
    #[serde(default)]
    pub background: Option<String>,
    /// The display backend this app prefers: "x11" (windows that place themselves, stay below others: desktop
    /// widgets; on a Wayland desktop that's XWayland) or "wayland". The computer's setting (GDK_BACKEND) still wins.
    #[serde(default)]
    pub backend: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildConfig {
    /// "bundled" (PHP inside the file), "fetched" (no PHP inside: the newest on the computer that fits, else the
    /// runtime it was built with, downloaded once; window apps) or "system" (the PHP this computer has, from its
    /// runtime config); console apps also "script" (one PHP file run by the `php` on the PATH: no launcher, no PHP inside).
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Paths to leave out of the package (gitignore-like: "tests/", "*.md", "storage/**").
    #[serde(default)]
    pub exclude: Vec<String>,
    /// A command to run before packaging (e.g. "composer install --no-dev"), from the app folder.
    #[serde(default)]
    pub before: Vec<String>,
    /// The PHP runtime to bundle: a folder, a .tar.gz, or a php binary. Default: the official static runtime.
    #[serde(default)]
    pub runtime: Option<String>,
    /// How the app's code is carried: "none" (files as they are), "strip" (PHP without comments and layout) or
    /// "pack" (stripped, in one compressed phar run in place: no source files on disk). See README "Protecting code".
    #[serde(default)]
    pub protect: Option<String>,
}

/// `phpxe-desktop run`: what to watch and what to run when it changes (then every window reloads).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevConfig {
    /// Folders or files to watch (default: the whole app but vendor/, .git/, node_modules/ and the output folder).
    #[serde(default)]
    pub watch: Vec<String>,
    /// Commands to run on a change before reloading, e.g. "vendor/bin/phpxe build pages build --config=phpxe.json".
    #[serde(default)]
    pub run: Vec<String>,
    /// Never watched: matched like build.exclude.
    #[serde(default)]
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallConfig {
    /// Offer to install on the first run of a file that isn't installed yet.
    #[serde(default)]
    pub prompt: bool,
    /// The command name in ~/.local/bin (default: from the name).
    #[serde(default)]
    pub command: Option<String>,
    /// freedesktop.org categories, e.g. ["Office", "Utility"].
    #[serde(default)]
    pub categories: Vec<String>,
    /// File types it opens: existing ("text/markdown") or its own (see `types`).
    #[serde(default)]
    pub mime_types: Vec<String>,
    /// Its own file types: [{"mime": "application/x-notes", "glob": "*.notes", "comment": "Notes file"}].
    #[serde(default)]
    pub types: Vec<FileType>,
    /// Where a file it was asked to open goes: "/open?path={path}".
    #[serde(default)]
    pub open_url: Option<String>,
    /// PHP scripts (in the app) run on install / before uninstall, with the app's environment.
    #[serde(default)]
    pub after_install: Option<String>,
    #[serde(default)]
    pub before_uninstall: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileType {
    pub mime: String,
    pub glob: String,
    #[serde(default)]
    pub comment: String,
}

fn default_version() -> String { "0.1.0".into() }
fn default_docroot() -> String { "public".into() }
fn default_entry() -> String { "public/index.php".into() }
fn default_start() -> String { "/".into() }
fn default_width() -> f64 { 1200.0 }
fn default_height() -> f64 { 800.0 }
fn default_mode() -> String { "bundled".into() }
fn default_kind() -> String { "window".into() }
fn yes() -> bool { true }

impl Default for WindowConfig {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

impl Default for BuildConfig {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

impl Manifest {
    /// Closing every window leaves the app running.
    pub fn keeps_running(&self) -> bool {
        self.background.keep_running.unwrap_or(self.background.tray)
    }

    pub fn load(dir: &Path) -> Result<Manifest> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).with_context(|| format!("no {} in {}", FILE, dir.display()))?;
        Self::parse(&text).with_context(|| format!("{} isn't valid", path.display()))
    }

    pub fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = serde_json::from_str(text)?;
        m.check()?;
        Ok(m)
    }

    pub fn check(&self) -> Result<()> {
        if !valid_id(&self.id) {
            bail!("\"id\" must be like \"com.example.notes\": letters, digits, dashes, underscores and dots");
        }
        if self.name.trim().is_empty() {
            bail!("\"name\" is empty");
        }
        if !matches!(self.kind.as_str(), "window" | "console") {
            bail!("\"kind\" is \"window\" or \"console\"");
        }
        for p in &self.local_api {
            if !p.starts_with('/') || p == "/" || p.contains("..") || p.contains('?') {
                bail!("\"localApi\" paths are prefixes like \"/v1/\" (not \"/\": the app's own pages stay its own)");
            }
        }
        if let Some(p) = &self.background.on_start {
            if !p.starts_with('/') || p.contains("..") {
                bail!("\"background.onStart\" is a path of the app, like \"/start\"");
            }
        }
        if let Some(t) = &self.background.timer {
            if !t.path.starts_with('/') || t.path.contains("..") || !(1..=1440).contains(&t.minutes) {
                bail!("\"background.timer\" is {{\"path\": \"/tick\", \"minutes\": 1 to 1440}}");
            }
        }
        for (id, v) in &self.offers {
            if !valid_id(id) || !v.is_object() {
                bail!("\"offers\" is {{\"<another app's id>\": {{...}}}}: \"{id}\" isn't an app id with an object");
            }
        }
        if serde_json::to_string(&self.offers)?.len() > MAX_OFFERS {
            bail!("\"offers\" is over {} KB", MAX_OFFERS >> 10);
        }
        if self.cache.len() > MAX_CACHE_ENTRIES {
            bail!("\"cache\" lists at most {MAX_CACHE_ENTRIES} things");
        }
        for (n, c) in self.cache.iter().enumerate() {
            let top = c.path.split('/').next().unwrap_or_default();
            if !clean_relative(&c.path) || CACHE_RESERVED.contains(&top) {
                bail!("\"cache\": \"{}\" isn't a path inside the cache folder (not {})", c.path, CACHE_RESERVED.join(", "));
            }
            if c.label.trim().is_empty() || c.label.chars().count() > 60 || c.about.chars().count() > 300 {
                bail!("\"cache\": \"{}\" needs a \"label\" (up to 60 characters; \"about\" up to 300)", c.path);
            }
            if self.cache[..n].iter().any(|o| o.path == c.path) {
                bail!("\"cache\": \"{}\" is listed twice", c.path);
            }
        }
        if !matches!(self.window.backend.as_deref(), None | Some("x11") | Some("wayland")) {
            bail!("\"window.backend\" is \"x11\" or \"wayland\"");
        }
        if self.kind == "console" && (self.background.tray || self.background.autostart || !self.local_api.is_empty()) {
            bail!("a console app has no \"background\" or \"localApi\" (they need the app's server)");
        }
        if !matches!(self.build.mode.as_str(), "bundled" | "fetched" | "system" | "script") {
            bail!("\"build.mode\" is \"bundled\", \"fetched\", \"system\" or \"script\"");
        }
        if self.build.mode == "fetched" && self.is_console() {
            bail!("\"build.mode\": \"fetched\" is for window apps");
        }
        if self.build.mode == "script" && !self.is_console() {
            bail!("\"build.mode\": \"script\" is for console apps (\"kind\": \"console\")");
        }
        if !self.php.version.is_empty() && !crate::version::valid(&self.php.version) {
            bail!("\"php.version\" must be a range like \">=8.2\" or \"^8.3\"");
        }
        for (name, range) in &self.requires {
            if name == "php" || name == "phpxe" {
                bail!("\"requires\": {name} isn't a requirement here (PHP is \"php.version\"; phpxe is inside the app's vendor)");
            }
            if name != crate::requires::COMMAND && (name == &self.id || !valid_id(name)) {
                bail!("\"requires\": \"{name}\" is \"phpxe-desktop\" or another app's id (like \"com.example.notes\")");
            }
            if !crate::version::valid(range) {
                bail!("\"requires\": \"{name}\" needs a version range like \">=0.5\" or \"^1.2\" (not \"{range}\")");
            }
        }
        for p in [&self.docroot, &self.entry] {
            if !clean_relative(p) {
                bail!("\"{p}\" must be a path inside the app");
            }
        }
        if !self.start.starts_with('/') {
            bail!("\"start\" is a path like \"/\" or \"/welcome\"");
        }
        for prefix in self.mounts.keys() {
            if !prefix.starts_with('/') || prefix.len() < 2 || prefix.contains("..") {
                bail!("mount \"{prefix}\" must be a path like \"/uploads\"");
            }
        }
        Ok(())
    }

    pub fn is_console(&self) -> bool {
        self.kind == "console"
    }

    pub fn title(&self) -> String {
        self.window.title.clone().unwrap_or_else(|| self.name.clone())
    }

    /// The command name for ~/.local/bin: "My Notes" → "my-notes".
    pub fn command(&self) -> String {
        if let Some(c) = &self.install.command {
            return c.clone();
        }
        let mut out = String::new();
        for ch in self.name.to_lowercase().chars() {
            if ch.is_ascii_alphanumeric() {
                out.push(ch);
            } else if !out.ends_with('-') && !out.is_empty() {
                out.push('-');
            }
        }
        out.trim_end_matches('-').to_string()
    }
}

/// "public/index.php" yes; "/etc", "../x", "" no.
pub fn clean_relative(p: &str) -> bool {
    !p.is_empty() && !p.starts_with('/') && !p.contains('\\') && !p.contains(':') && p.split('/').all(|s| s != ".." && !s.is_empty())
}

/// Where this app keeps things on this computer.
/// The phar a packed build carries its code in (next to phpxe-desktop.json and the icon).
pub const PACKED: &str = "app.phar";

#[derive(Debug, Clone)]
pub struct Places {
    pub app: PathBuf,
    /// Where the app's code is: `app`, or `phar://<app>/app.phar` for a packed build ({app}, PHPXE_APP_ROOT).
    pub code: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub home: PathBuf,
    pub downloads: PathBuf,
    /// The app's version, and its package's hash ("" while developing): {version}, {hash}.
    pub version: String,
    pub hash: String,
}

impl Places {
    pub fn for_app(m: &Manifest, app: PathBuf) -> Places {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        Places {
            code: app.clone(),
            app,
            data: dirs::data_dir().unwrap_or_else(|| home.join(".local/share")).join(&m.id),
            cache: dirs::cache_dir().unwrap_or_else(|| home.join(".cache")).join(&m.id),
            downloads: dirs::download_dir().unwrap_or_else(|| home.clone()),
            home,
            version: m.version.clone(),
            hash: String::new(),
        }
    }

    /// A profile's own folder ({data}/profiles/<name>): its web storage (`webview/`), and whatever the app keeps for
    /// it (an icon.png there becomes the window icon).
    pub fn profile_dir(&self, name: &str) -> PathBuf {
        self.data.join("profiles").join(name)
    }

    /// A packed build (protect "pack"): its code is read from app.phar in place.
    pub fn packed(&mut self) {
        let phar = self.app.join(PACKED);
        if phar.is_file() {
            self.code = PathBuf::from(format!("phar://{}", phar.display()));
        }
    }

    /// "{data}/storage" → "/home/ann/.local/share/com.example.notes/storage".
    pub fn expand(&self, value: &str) -> String {
        value
            .replace("{data}", &self.data.to_string_lossy())
            .replace("{cache}", &self.cache.to_string_lossy())
            .replace("{app}", &self.code.to_string_lossy())
            .replace("{home}", &self.home.to_string_lossy())
            .replace("{downloads}", &self.downloads.to_string_lossy())
            .replace("{version}", &self.version)
            .replace("{hash}", &self.hash)
    }
}

/// An app id: "com.example.notes" (letters, digits, dashes, underscores; dots between).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_checks() {
        let m = Manifest::parse(r#"{"id": "com.example.notes", "name": "My Notes!"}"#).unwrap();
        assert_eq!(m.entry, "public/index.php");
        assert_eq!(m.window.width, 1200.0);
        assert!(m.window.resizable);
        assert_eq!(m.build.mode, "bundled");
        assert_eq!(m.command(), "my-notes");
        assert!(Manifest::parse(r#"{"id": "bad id", "name": "x"}"#).is_err());
        assert!(Manifest::parse(r#"{"id": "a.b", "name": "x", "entry": "../x.php"}"#).is_err());
        assert!(Manifest::parse(r#"{"id": "a.b", "name": "x", "typo": 1}"#).is_err());
        assert!(Manifest::parse(r#"{"id": "a.b", "name": "x", "php": {"version": "eight"}}"#).is_err());
        assert_eq!(m.kind, "window");
        assert!(Manifest::parse(r#"{"id": "a.b", "name": "x", "kind": "tui"}"#).is_err());
        assert!(Manifest::parse(r#"{"id": "a.b", "name": "x", "build": {"mode": "script"}}"#).is_err(), "script = console only");
        let c = Manifest::parse(r#"{"id": "a.b", "name": "x", "kind": "console", "entry": "bin/x.php", "build": {"mode": "script"}}"#).unwrap();
        assert!(c.is_console());
        let places = Places {
            app: "/a".into(),
            code: "/a".into(),
            data: "/d".into(),
            cache: "/c".into(),
            home: "/h".into(),
            downloads: "/h/D".into(),
            version: "1.0".into(),
            hash: "ab".into(),
        };
        assert_eq!(places.expand("{data}/storage:{app}:{version}-{hash}"), "/d/storage:/a:1.0-ab");
    }

    #[test]
    fn requires() {
        let ok = |r: &str| Manifest::parse(&format!(r#"{{"id": "a.b", "name": "x", "requires": {r}}}"#)).is_ok();
        assert!(ok(r#"{"phpxe-desktop": ">=0.5.5", "com.example.agent": "^0.2"}"#));
        assert!(ok(r#"{"phpxe-desktop": ">=0.5 <0.7 || ^1.0"}"#));
        assert!(!ok(r#"{"phpxe-desktop": "newest"}"#), "a range");
        assert!(!ok(r#"{"php": ">=8.2"}"#), "PHP is php.version");
        assert!(!ok(r#"{"phpxe": ">=1"}"#), "phpxe is in vendor");
        assert!(!ok(r#"{"a.b": ">=1"}"#), "not itself");
        assert!(!ok(r#"{"../x": ">=1"}"#), "an id");
    }

    #[test]
    fn timer() {
        let ok = |t: &str| Manifest::parse(&format!(r#"{{"id": "a.b", "name": "x", "background": {{"timer": {t}}}}}"#)).is_ok();
        assert!(ok(r#"{"path": "/tick", "minutes": 30}"#));
        assert!(!ok(r#"{"path": "tick", "minutes": 30}"#));
        assert!(!ok(r#"{"path": "/tick", "minutes": 0}"#));
        assert!(!ok(r#"{"path": "/tick", "minutes": 2000}"#));
        assert!(!ok(r#"{"path": "/../x", "minutes": 5}"#));
    }

    #[test]
    fn cache_entries() {
        let ok = |c: &str| Manifest::parse(&format!(r#"{{"id": "a.b", "name": "x", "cache": {c}}}"#)).is_ok();
        assert!(ok(r#"[{"path": "thumbs", "label": "Thumbnails", "about": "Made again", "keep": true}]"#));
        assert!(ok(r#"[{"path": "a/b.db", "label": "Index"}]"#));
        assert!(!ok(r#"[{"path": "../x", "label": "X"}]"#));
        assert!(!ok(r#"[{"path": "/tmp", "label": "X"}]"#));
        assert!(!ok(r#"[{"path": "C:/tmp", "label": "X"}]"#));
        assert!(!ok(r#"[{"path": "versions/x", "label": "X"}]"#));
        assert!(!ok(r#"[{"path": "webview", "label": "X"}]"#));
        assert!(!ok(r#"[{"path": "x", "label": ""}]"#));
        assert!(!ok(r#"[{"path": "x", "label": "X"}, {"path": "x", "label": "Y"}]"#));
        assert!(!ok(r#"[{"path": "x", "label": "X", "what": 1}]"#));
    }

    #[test]
    fn offers() {
        let ok = |o: &str| Manifest::parse(&format!(r#"{{"id": "a.b", "name": "x", "offers": {o}}}"#)).is_ok();
        assert!(ok(r#"{"com.acidtumbleweed.xewidget": {"widgets": [{"name": "clock"}]}}"#));
        assert!(!ok(r#"{"com.acidtumbleweed.xewidget": ["clock"]}"#), "an object");
        assert!(!ok(r#"{"../x": {}}"#), "an id");
        let big = "x".repeat(MAX_OFFERS);
        assert!(!ok(&format!(r#"{{"c.d": {{"text": "{big}"}}}}"#)), "small");
    }
}
