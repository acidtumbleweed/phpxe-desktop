//! Starting an app: a built single file (its payload unpacked into the cache) or a folder while developing.

#[cfg(feature = "gui")]
use crate::app::{self, UserEvent};
use crate::manifest::{self, Manifest, Places};
use crate::payload::{self, Payload};
use crate::runtime::{self, Php};
use crate::{console, install};
#[cfg(feature = "gui")]
use crate::server;
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(feature = "gui")]
use tao::event_loop::EventLoopProxy;

#[cfg(feature = "gui")]
pub struct Launch {
    pub manifest: Manifest,
    pub app_dir: PathBuf,
    pub php: Php,
    pub dev: bool,
    pub args: Vec<String>,
    /// The package's hash ("" while developing).
    pub hash: String,
    /// Started at login (`--phpxe-background`): no window until asked, where there's a tray.
    pub background: bool,
    /// `--phpxe-profile=<name>`: a separate instance of the app with its own windows and storage (`profile_option`).
    pub profile: Option<String>,
    /// The app's file (`PHPXE_APP_FILE`: how the app starts another copy of itself, say with a profile); none in `run`.
    pub file: Option<PathBuf>,
    pub on_start: Option<Box<dyn FnOnce(EventLoopProxy<UserEvent>)>>,
}

/// Runs the app until its last window closes. Never returns on success.
#[cfg(feature = "gui")]
pub fn launch(l: Launch) -> Result<()> {
    let m = l.manifest;
    let mut places = Places::for_app(&m, l.app_dir);
    places.hash = l.hash;
    places.packed();
    let control = control_path(&m.id, l.dev, l.profile.as_deref())?;
    if !l.dev && m.single_instance && app::activate_running(&control, &l.args) {
        std::process::exit(0);
    }
    if !l.dev {
        app::keep_log(&places.cache.join("logs/launcher.log"), &format!("{} {}{}", m.name, m.version, l.profile.as_deref().map(|p| format!(" (profile {p})")).unwrap_or_default()));
    }
    app::crash_notes();
    let problems = l.php.problems(&m.php);
    if !problems.is_empty() {
        bail!("{} can't run with this PHP: {}", m.name, problems.join("; "));
    }
    // What else it needs: a note only (the app may still work, and it can say so itself); stores fetch these.
    for need in crate::requires::check(&m).iter().filter(|n| !n.ok) {
        eprintln!("Note: {} needs {}", m.name, need.describe());
    }
    let listener = app::control_listener(&control)?;
    let opts = server::Options { dev: l.dev, control: control.clone(), args: l.args.clone(), profile: l.profile.clone(), file: l.file.clone() };
    let server = server::start(&l.php, &m, &places, &opts)?;
    let start = match (page_option(&l.args), &m.install.open_url, l.args.iter().find(|a| !a.starts_with('-'))) {
        (Some(page), _, _) => page,
        (None, Some(pattern), Some(file)) => app::open_url(pattern, file),
        _ => m.start.clone(),
    };
    if l.dev {
        eprintln!("{} is running on {} with {} {}", m.name, server.origin(), l.php.source, l.php.version);
    }
    app::run(app::Config {
        manifest: m,
        places,
        server,
        dev: l.dev,
        start,
        control,
        control_listener: listener,
        background: l.background,
        profile: l.profile,
        file: l.file,
        on_start: l.on_start,
    })
}

/// This user's private folder for running apps: $XDG_RUNTIME_DIR/phpxe-desktop, else a folder of this user's own in
/// /tmp; 0700, and refused when it belongs to someone else.
pub fn private_dir() -> Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::getuid() };
    let dir = match dirs::runtime_dir() {
        Some(d) => d.join("phpxe-desktop"),
        None => std::env::temp_dir().join(format!("phpxe-desktop-{uid}")),
    };
    std::fs::create_dir_all(&dir)?;
    let meta = std::fs::metadata(&dir)?;
    if meta.uid() != uid {
        bail!("{} belongs to someone else", dir.display());
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// The app's control socket: short (a socket path has a ~100 byte limit) and private (in `private_dir`). The same for
/// every run of the app (and of each of its profiles), so a second start finds the first.
pub fn control_path(id: &str, dev: bool, profile: Option<&str>) -> Result<PathBuf> {
    let dir = private_dir()?;
    let mut h: u64 = 0xcbf29ce484222325;
    let name = match profile {
        Some(p) => format!("{id}@{p}"),
        None => id.to_string(),
    };
    for b in name.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    Ok(dir.join(format!("{:012x}{}.sock", h & 0xffff_ffff_ffff, if dev { "-dev" } else { "" })))
}

/// The manifest inside a built file, read without unpacking it.
pub fn payload_manifest(p: &Payload) -> Result<Manifest> {
    let mut zip = zip::ZipArchive::new(payload::Slice::open(p)?).context("the app inside this file can't be read")?;
    let mut text = String::new();
    zip.by_name(&format!("app/{}", manifest::FILE)).context("this file has no app manifest")?.read_to_string(&mut text)?;
    Manifest::parse(&text)
}

/// The unpacked app of a built file: (manifest, its version folder).
pub fn unpack(p: &Payload) -> Result<(Manifest, PathBuf)> {
    let m = payload_manifest(p)?;
    let root = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join(&m.id).join("versions");
    let dir = payload::unpack(p, &root)?;
    payload::mark_running(&dir);
    Ok((m, dir))
}

/// The PHP for an unpacked app: its own when it carries one, else this computer's.
pub fn php_for(m: &Manifest, version_dir: &Path) -> Result<Php> {
    // A fetched app: the newest PHP on this computer's collection that fits, else the one it was built with.
    if let Some(pin) = crate::fetch::pin_of(version_dir) {
        return crate::fetch::php_for(&m.php, version_dir, &pin);
    }
    match payload::runtime_of(version_dir) {
        Some(rt) => runtime::bundled(&rt),
        None => runtime::system_for(&m.php),
    }
}

const APP_HELP: &str = "Options:
  --install            Add it to this computer's applications (just for you)
  --install --system   … for everyone (run with sudo)
  --uninstall          Remove it from the applications (--purge also removes its data)
  --where              Where it keeps its data, cache and files
  --background         Start without a window (in the tray), as at login
  --page=/path         Open at this page of the app (a running copy's window goes there)
  --profile=<name>     Run as a separate instance called <name>: its own windows (class <id>.<name>), web storage and
                       settings, beside the plain app and other profiles (letters, digits, - and _)
  --prefetch           Get its PHP ready (an app built without one downloads it once) and exit
  --version            Its version
  --help               This
Each also as --phpxe-<option> (a console app's own options are its own: it takes only those).";

const CONSOLE_HELP: &str = "Options of the file itself (everything else goes to the app):
  --phpxe-install            Add the command to this computer (just for you; --phpxe-system: for everyone)
  --phpxe-uninstall          Remove it (--phpxe-purge also removes its data)
  --phpxe-where              Where it keeps its data, cache and files
  --phpxe-version            Its version
  --phpxe-help               This";

/// `--phpxe-page=/path` (or `--page=/path`): the page of the app to show, such as "/#/watch/5" (a widget opening its
/// app at what it showed). Only a path of the app itself: it starts with one "/", no "\\", no spaces or control
/// characters. The first start opens it; a second start sends the running app's main window there.
pub fn page_option(args: &[String]) -> Option<String> {
    args.iter()
        .filter_map(|a| a.strip_prefix("--phpxe-page=").or_else(|| a.strip_prefix("--page=")))
        .find(|p| app_page(p))
        .map(String::from)
}

/// `--phpxe-profile=<name>` (or `--profile=<name>`): the app as a separate instance (an app that wraps web sites runs
/// one per site): its own control socket, port, WM class (`<id>.<name>`), web storage ({data}/profiles/<name>) and
/// window icon. Only a plain name (`valid_profile`); anything else is ignored, so a bad name can't name a folder.
pub fn profile_option(args: &[String]) -> Option<String> {
    args.iter()
        .filter_map(|a| a.strip_prefix("--phpxe-profile=").or_else(|| a.strip_prefix("--profile=")))
        .find(|p| valid_profile(p))
        .map(String::from)
}

/// A profile's name: a letter or digit, then up to 63 letters, digits, "-" or "_" (a folder name, part of a WM class).
pub fn valid_profile(p: &str) -> bool {
    let mut chars = p.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric()) && p.len() <= 64 && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A path of the app's own: "/…", never "//host" or a backslash, no whitespace or control characters, under 2 KB.
pub fn app_page(p: &str) -> bool {
    p.starts_with('/') && !p.starts_with("//") && p.len() <= 2048 && !p.contains('\\') && !p.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The launcher's own options: `--phpxe-<name>` always, `--<name>` too for window apps (a console app's arguments
/// are all its own). Returns the option names found and the arguments left for the app.
pub fn split_options(args: &[String], console: bool) -> (Vec<String>, Vec<String>) {
    const NAMES: &[&str] = &["install", "system", "uninstall", "purge", "where", "version", "help", "background", "prefetch"];
    let mut ours = Vec::new();
    let mut rest = Vec::new();
    for a in args {
        let name = a.strip_prefix("--phpxe-").or_else(|| if console { None } else { a.strip_prefix("--") });
        match name {
            Some(n) if NAMES.contains(&n) => ours.push(n.to_string()),
            _ => rest.push(a.clone()),
        }
    }
    (ours, rest)
}

/// A built file was started.
pub fn app_main(p: Payload, args: Vec<String>) -> Result<()> {
    let (m, dir) = unpack(&p)?;
    let (ours, args) = split_options(&args, m.is_console());
    let has = |f: &str| ours.iter().any(|a| a == f);
    if has("help") {
        let help = if m.is_console() { CONSOLE_HELP } else { APP_HELP };
        println!("{} {}\n{}\n\n{help}", m.name, m.version, m.description);
        return Ok(());
    }
    if has("version") {
        println!("{} {}", m.name, m.version);
        return Ok(());
    }
    let mut places = Places::for_app(&m, dir.join("app"));
    places.hash = p.hash[..16].to_string();
    places.packed();
    if has("where") {
        println!("data:  {}\ncache: {}\napp:   {}", places.data.display(), places.cache.display(), places.code.display());
        if let Some(i) = install::installed(&m) {
            println!("installed: {} ({})", i.file.display(), if i.system { "for everyone" } else { "for you" });
        }
        return Ok(());
    }
    if has("uninstall") {
        // Never a download to uninstall: a fetched app without a PHP that fits here goes without its hooks.
        let php = match crate::fetch::pin_of(&dir) {
            Some(_) => crate::fetch::best_local(&m.php).and_then(|(d, _)| runtime::bundled(&d).ok()),
            None => php_for(&m, &dir).ok(),
        };
        return install::uninstall(&m, &places, php.as_ref(), has("purge"));
    }
    let php = php_for(&m, &dir);
    if has("prefetch") {
        // Stores call this after downloading a fetched app, so its first start doesn't wait for PHP.
        let php = php?;
        println!("{} runs with {}", m.name, php.source);
        return Ok(());
    }
    if has("install") {
        let php = php?;
        let to = install::install(&m, &p.file, &places, &php, has("system"))?;
        if m.is_console() {
            println!("{} is installed: {} (the command `{}`)", m.name, to.display(), m.command());
        } else {
            println!("{} is installed: {} (and in the applications menu)", m.name, to.display());
        }
        return Ok(());
    }
    let php = php?;
    if m.is_console() {
        match console::run(&m, &places, &php, &args, false)? {}
    }
    window_app(m, &p, dir, places, php, args, has("background"))
}

#[cfg(feature = "gui")]
fn window_app(m: Manifest, p: &Payload, dir: PathBuf, places: Places, php: Php, args: Vec<String>, background: bool) -> Result<()> {
    if !background {
        install::maybe_offer(&m, &p.file, &places, &php);
    }
    let profile = profile_option(&args);
    launch(Launch { manifest: m, app_dir: dir.join("app"), php, dev: false, args, hash: p.hash[..16].to_string(), background, profile, file: Some(p.file.clone()), on_start: None })
}

#[cfg(not(feature = "gui"))]
fn window_app(m: Manifest, _: &Payload, _: PathBuf, _: Places, _: Php, _: Vec<String>, _: bool) -> Result<()> {
    bail!("{} is a window app, but this file was built with the console launcher (it has no windows)", m.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_option_takes_only_the_apps_own_paths() {
        let p = |a: &[&str]| page_option(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["--phpxe-page=/#/watch/5"]), Some("/#/watch/5".into()));
        assert_eq!(p(&["file.txt", "--page=/notes?id=3"]), Some("/notes?id=3".into()));
        assert_eq!(p(&["--phpxe-page=//evil.example/x"]), None, "another host");
        assert_eq!(p(&["--phpxe-page=https://evil.example/"]), None, "an address");
        assert_eq!(p(&["--phpxe-page=/a b"]), None, "whitespace");
        assert_eq!(p(&["--phpxe-page=/\\evil"]), None, "backslash");
        assert_eq!(p(&["--phpxe-page=x"]), None, "a path");
        assert_eq!(p(&["/#/watch/5"]), None, "only the option");
    }

    #[test]
    fn profile_option_takes_only_plain_names() {
        let p = |a: &[&str]| profile_option(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["--phpxe-profile=google-com"]), Some("google-com".into()));
        assert_eq!(p(&["--page=/x", "--profile=Site_1"]), Some("Site_1".into()));
        assert_eq!(p(&["--profile=../etc"]), None, "a path");
        assert_eq!(p(&["--profile=.hidden"]), None, "starts with a dot");
        assert_eq!(p(&["--profile=-x"]), None, "starts with a dash");
        assert_eq!(p(&["--profile=a b"]), None, "a space");
        assert_eq!(p(&["--profile="]), None, "empty");
        assert_eq!(p(&[&format!("--profile={}", "a".repeat(65))]), None, "too long");
        assert_eq!(p(&["--profile=Site", "--profile=other"]), Some("Site".into()), "the first");
        assert_eq!(p(&["profile=x", "x"]), None, "only the option");
    }
}
