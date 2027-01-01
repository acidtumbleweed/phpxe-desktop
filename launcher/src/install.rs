//! A built file installs itself (Linux): `<app> --install` copies it into place, adds a command, a menu entry
//! (.desktop), its icon and its file types; `--uninstall` takes exactly those away again (recorded in installed.json).
//! `--system` does the same for everyone under /opt and /usr/local (as root).

use crate::manifest::{Manifest, Places};
use crate::runtime::Php;
use crate::server;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(unix, feature = "gui"))]
use std::process::{Command, Stdio};

#[derive(Debug, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub version: String,
    /// The installed copy of the app's file.
    pub file: PathBuf,
    pub system: bool,
    /// Everything the install added, removed again on uninstall.
    pub files: Vec<PathBuf>,
    /// "window" or "console" (a command only: no menu entry, icon or file types).
    #[serde(default = "window_kind")]
    pub kind: String,
    /// The command in ~/.local/bin (or /usr/local/bin).
    #[serde(default)]
    pub command: String,
    /// The app's name and its manifest `requires`, so stores can tell what installed apps need without opening them.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub requires: std::collections::BTreeMap<String, String>,
    /// The manifest's `offers` (what it offers other apps, by their id), read by those apps without starting this one.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub offers: std::collections::BTreeMap<String, serde_json::Value>,
    /// Windows: the registry entries its file types made (`platform::register_file_types`), taken back on uninstall.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<String>,
    /// The manifest's `cache` (what it keeps in its cache folder), for `phpxe-desktop cache` when the file can't be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache: Vec<crate::manifest::CacheEntry>,
}

fn window_kind() -> String {
    "window".into()
}

struct Places2 {
    base: PathBuf,
    bin: PathBuf,
    applications: PathBuf,
    icons: PathBuf,
    #[cfg_attr(windows, allow(dead_code))]
    mime: PathBuf,
}

fn places(m: &Manifest, system: bool) -> Places2 {
    places_of(&m.id, system)
}

/// Where an installed app's pieces go. Linux: ~/.local/share/phpxe-desktop/apps/<id> (the file), ~/.local/bin (the
/// command), the XDG applications, icons and mime folders; for everyone /opt/phpxe-desktop, /usr/local/bin and
/// /usr/local/share. Windows: %LOCALAPPDATA%\phpxe-desktop\apps\<id> (the file and its icon), …\bin (the command,
/// a .cmd), the Start Menu's Programs folder; for everyone under Program Files and the shared Start Menu.
#[cfg(unix)]
fn places_of(id: &str, system: bool) -> Places2 {
    if system {
        let share = PathBuf::from("/usr/local/share");
        return Places2 {
            base: PathBuf::from("/opt/phpxe-desktop").join(id),
            bin: "/usr/local/bin".into(),
            applications: share.join("applications"),
            icons: share.join("icons/hicolor"),
            mime: share.join("mime"),
        };
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    let share = dirs::data_dir().unwrap_or_else(|| home.join(".local/share"));
    Places2 {
        base: share.join("phpxe-desktop").join("apps").join(id),
        bin: home.join(".local/bin"),
        applications: share.join("applications"),
        icons: share.join("icons/hicolor"),
        mime: share.join("mime"),
    }
}

#[cfg(windows)]
fn places_of(id: &str, system: bool) -> Places2 {
    let root = if system {
        crate::platform::program_files().join("phpxe-desktop")
    } else {
        dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("phpxe-desktop")
    };
    let base = root.join("apps").join(id);
    Places2 {
        bin: root.join("bin"),
        applications: crate::platform::start_menu_dir(system).unwrap_or_else(|_| root.join("menu")),
        icons: base.clone(),
        mime: base.clone(),
        base,
    }
}

/// Is it installed (for this user first, else for everyone)?
pub fn installed(m: &Manifest) -> Option<Installed> {
    installed_id(&m.id)
}

/// The same by id (another app: `requires`).
pub fn installed_id(id: &str) -> Option<Installed> {
    if !crate::manifest::valid_id(id) {
        return None;
    }
    [false, true].into_iter().find_map(|system| {
        let text = fs::read_to_string(places_of(id, system).base.join("installed.json")).ok()?;
        serde_json::from_str(&text).ok()
    })
}

/// Every installed app (yours, then everyone's; an id installed both ways once, yours), by id.
pub fn all_installed() -> Vec<Installed> {
    let mut out: Vec<Installed> = Vec::new();
    for system in [false, true] {
        let base = places_of("x", system).base;
        let Some(dir) = base.parent() else { continue };
        let Ok(entries) = fs::read_dir(dir) else { continue };
        let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path().join("installed.json")).collect();
        names.sort();
        for f in names {
            let Some(i) = fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<Installed>(&t).ok()) else { continue };
            if crate::manifest::valid_id(&i.id) && !out.iter().any(|o| o.id == i.id) {
                out.push(i);
            }
        }
    }
    out
}

fn is_root() -> bool {
    crate::platform::is_admin()
}

pub fn install(m: &Manifest, file: &Path, app: &Places, php: &Php, system: bool) -> Result<PathBuf> {
    if system && !is_root() {
        bail!("installing for everyone needs root: sudo {} {}", file.display(), if m.is_console() { "--phpxe-install --phpxe-system" } else { "--install --system" });
    }
    let p = places(m, system);
    let mut files = Vec::new();
    let command = m.command();
    fs::create_dir_all(&p.base).with_context(|| format!("can't create {}", p.base.display()))?;

    // The file itself.
    let target = p.base.join(crate::platform::exe_name(&command));
    if fs::canonicalize(file).ok() != fs::canonicalize(&target).ok() {
        let tmp = p.base.join(format!(".{command}.partial"));
        fs::copy(file, &tmp).with_context(|| format!("can't copy to {}", tmp.display()))?;
        crate::platform::make_executable(&tmp)?;
        crate::platform::replace_file(&tmp, &target).with_context(|| format!("can't put {} in place", target.display()))?;
    }

    // The command.
    fs::create_dir_all(&p.bin).with_context(|| format!("can't create {}", p.bin.display()))?;
    files.push(link_command(&p, &command, &target)?);

    if m.is_console() {
        let record = Installed { id: m.id.clone(), version: m.version.clone(), file: target.clone(), system, files, kind: m.kind.clone(), command: command.clone(), name: m.name.clone(), requires: m.requires.clone(), offers: m.offers.clone(), registry: vec![], cache: m.cache.clone() };
        let json = p.base.join("installed.json");
        fs::write(&json, serde_json::to_string_pretty(&record)?).with_context(|| format!("can't write {}", json.display()))?;
        if let Some(script) = &m.install.after_install {
            hook(m, app, php, script, "after install");
        }
        if !system {
            path_note(&p.bin, &command, "");
        }
        return Ok(target);
    }

    // The icon: in the hicolor theme under its id (Linux), or a .ico beside the file (Windows).
    #[cfg(unix)]
    let mut icon_name = None;
    #[cfg(unix)]
    if let Some(icon) = &m.window.icon {
        let src = app.app.join(icon);
        let (dir, ext) = if icon.to_lowercase().ends_with(".svg") {
            ("scalable".to_string(), "svg")
        } else {
            let size = png_size(&src).map(|(w, h)| if w == h { w } else { 256 }).unwrap_or(256);
            (format!("{size}x{size}"), "png")
        };
        let to = p.icons.join(dir).join("apps").join(format!("{}.{ext}", m.id));
        fs::create_dir_all(to.parent().unwrap())?;
        fs::copy(&src, &to).with_context(|| format!("the icon {icon} can't be copied"))?;
        files.push(to);
        icon_name = Some(m.id.clone());
    }
    #[cfg(windows)]
    let mut icon_file = None;
    #[cfg(windows)]
    if let Some(icon) = m.window.icon.as_ref().filter(|i| !i.to_lowercase().ends_with(".svg")) {
        let to = p.icons.join(format!("{}.ico", m.id));
        match crate::platform::icon_file(&app.app.join(icon), &to) {
            Ok(()) => {
                files.push(to.clone());
                icon_file = Some(to);
            }
            Err(e) => eprintln!("Note: the icon {icon} can't be used for the menu entry: {e:#}"),
        }
    }

    // Its own file types (Linux: shared-mime-info; Windows: the registry's classes, by extension).
    let mut mime_types = m.install.mime_types.clone();
    #[cfg(windows)]
    let mut registry = Vec::new();
    #[cfg(windows)]
    {
        let _ = &mut mime_types;
        let mut types = Vec::new();
        for t in &m.install.types {
            match t.glob.strip_prefix("*.").filter(|e| !e.is_empty() && !e.contains(['*', '?', '.', '\\', '/', ' ', '[', ']'])) {
                Some(ext) => types.push(crate::platform::FileTypeReg { ext: format!(".{ext}"), mime: t.mime.clone(), label: if t.comment.is_empty() { m.name.clone() } else { t.comment.clone() } }),
                None => eprintln!("Note: the file type {} ({}) isn't registered: Windows knows file types by extension (*.ext).", t.mime, t.glob),
            }
        }
        if !types.is_empty() {
            match crate::platform::register_file_types(&m.id, &target, icon_file.as_deref(), &types, system) {
                Ok(made) => registry = made,
                Err(e) => eprintln!("Note: its file types couldn't be registered: {e:#}"),
            }
        }
    }
    #[cfg(unix)]
    let registry = Vec::new();
    #[cfg(unix)]
    if !m.install.types.is_empty() {
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n");
        for t in &m.install.types {
            xml += &format!(
                "  <mime-type type=\"{}\">\n    <comment>{}</comment>\n    <glob pattern=\"{}\"/>\n  </mime-type>\n",
                xml_escape(&t.mime),
                xml_escape(if t.comment.is_empty() { &m.name } else { &t.comment }),
                xml_escape(&t.glob)
            );
            if !mime_types.contains(&t.mime) {
                mime_types.push(t.mime.clone());
            }
        }
        xml += "</mime-info>\n";
        let to = p.mime.join("packages").join(format!("{}.xml", m.id));
        fs::create_dir_all(to.parent().unwrap())?;
        fs::write(&to, xml).with_context(|| format!("can't write {}", to.display()))?;
        files.push(to);
    }

    // The menu entry.
    #[cfg(windows)]
    {
        let lnk = p.applications.join(format!("{}.lnk", m.name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\n', '\r'], "-").trim()));
        crate::platform::shortcut(&lnk, &target, "", icon_file.as_deref(), &m.description)?;
        files.push(lnk);
    }
    #[cfg(unix)]
    {
        let field = |s: &str| s.replace(['\n', '\r'], " ");
        let mut entry = format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec={}{}\nTerminal=false\nStartupWMClass={}\nX-Phpxe-Desktop-Version={}\n",
            field(&m.name),
            exec_quote(&target),
            if mime_types.is_empty() { "" } else { " %F" },
            m.id,
            field(&m.version)
        );
        if !m.description.is_empty() {
            entry += &format!("Comment={}\n", field(&m.description));
        }
        if let Some(i) = &icon_name {
            entry += &format!("Icon={i}\n");
        }
        let categories = if m.install.categories.is_empty() { vec!["Utility".to_string()] } else { m.install.categories.clone() };
        entry += &format!("Categories={};\n", categories.join(";"));
        if !mime_types.is_empty() {
            entry += &format!("MimeType={};\n", mime_types.join(";"));
        }
        let desktop = p.applications.join(format!("{}.desktop", m.id));
        fs::create_dir_all(&p.applications).with_context(|| format!("can't create {}", p.applications.display()))?;
        fs::write(&desktop, entry).with_context(|| format!("can't write {}", desktop.display()))?;
        crate::platform::make_executable(&desktop)?;
        files.push(desktop);
    }

    refresh(&p);
    let record = Installed { id: m.id.clone(), version: m.version.clone(), file: target.clone(), system, files, kind: m.kind.clone(), command: command.clone(), name: m.name.clone(), requires: m.requires.clone(), offers: m.offers.clone(), registry, cache: m.cache.clone() };
    let json = p.base.join("installed.json");
    fs::write(&json, serde_json::to_string_pretty(&record)?).with_context(|| format!("can't write {}", json.display()))?;
    // Start at login, unless the person already chose (a system install leaves it to each person: app.autostart).
    if m.background.autostart && !system && !crate::autostart::decided(m) {
        if let Err(e) = crate::autostart::set(m, true) {
            eprintln!("Note: it won't start at login: {e:#}");
        }
    }

    if let Some(script) = &m.install.after_install {
        hook(m, app, php, script, "after install");
    }
    if !system {
        path_note(&p.bin, &command, " (the menu entry works)");
    }
    Ok(target)
}

/// The command in `bin` that runs the app: a symlink (Linux), or a .cmd that calls the file (Windows, where a
/// symlink needs special rights). One that's there and isn't this app's stays, and the install fails.
#[cfg(unix)]
fn link_command(p: &Places2, command: &str, target: &Path) -> Result<PathBuf> {
    let link = p.bin.join(command);
    if let Ok(meta) = fs::symlink_metadata(&link) {
        let ours = meta.file_type().is_symlink() && fs::read_link(&link).map(|t| t.starts_with(&p.base)).unwrap_or(false);
        if !ours {
            bail!("{} already exists and isn't this app's: set install.command to another name", link.display());
        }
        fs::remove_file(&link)?;
    }
    std::os::unix::fs::symlink(target, &link)?;
    Ok(link)
}

#[cfg(windows)]
fn link_command(p: &Places2, command: &str, target: &Path) -> Result<PathBuf> {
    let link = p.bin.join(format!("{command}.cmd"));
    if link.exists() {
        let ours = fs::read_to_string(&link).map(|t| t.contains(&*p.base.to_string_lossy())).unwrap_or(false);
        if !ours {
            bail!("{} already exists and isn't this app's: set install.command to another name", link.display());
        }
    }
    fs::write(&link, format!("@echo off\r\n\"{}\" %*\r\n", target.display())).with_context(|| format!("can't write the command {}", link.display()))?;
    Ok(link)
}

/// After an install for this user: is the command reachable by name? Linux says how (the shell's PATH is the
/// person's to set); Windows adds the folder to the user's PATH for new terminals.
#[cfg(unix)]
fn path_note(bin: &Path, command: &str, more: &str) {
    if !path_has(bin) {
        eprintln!("Note: {} isn't on your PATH, so the command `{command}` only works by its full path{more}.", bin.display());
    }
}

#[cfg(windows)]
fn path_note(bin: &Path, command: &str, _more: &str) {
    match crate::platform::add_to_user_path(bin) {
        Ok(true) => eprintln!("Note: {} is on your PATH from the next terminal you open: the command `{command}` works there.", bin.display()),
        Ok(false) => {}
        Err(e) => eprintln!("Note: {} couldn't be added to your PATH ({e:#}), so the command `{command}` only works by its full path.", bin.display()),
    }
}

pub fn uninstall(m: &Manifest, app: &Places, php: Option<&Php>, purge: bool) -> Result<()> {
    let Some(rec) = installed(m) else {
        if purge {
            remove_data(app);
            println!("{}'s data is removed (it wasn't installed).", m.name);
            return Ok(());
        }
        bail!("{} isn't installed", m.name);
    };
    if rec.system && !is_root() {
        bail!("it's installed for everyone: sudo {} {}", rec.file.display(), if m.is_console() { "--phpxe-uninstall" } else { "--uninstall" });
    }
    if let (Some(script), Some(php)) = (&m.install.before_uninstall, php) {
        hook(m, app, php, script, "before uninstall");
    }
    let p = places(m, rec.system);
    for f in &rec.files {
        let _ = crate::platform::remove_file(f);
    }
    #[cfg(windows)]
    crate::platform::unregister_file_types(&rec.registry, rec.system);
    if !rec.system {
        crate::autostart::remove(m);
    }
    refresh(&p);
    let _ = fs::remove_dir_all(&p.base);
    if purge {
        remove_data(app);
    }
    // The copies it ran from (and a shared PHP only it used) aren't its data: they go either way.
    if !rec.system {
        crate::payload::forget_unpacked(&m.id);
    }
    let purge_flag = if m.is_console() { "--phpxe-purge" } else { "--purge" };
    println!("{} is uninstalled{}.", m.name, if purge { ", with its data".to_string() } else { format!(" (its data stays; {purge_flag} removes it)") });
    Ok(())
}

fn remove_data(app: &Places) {
    let _ = fs::remove_dir_all(&app.data);
    let _ = fs::remove_dir_all(&app.cache);
}

/// The first run of a file that isn't installed: offer it once (install.prompt).
#[cfg(feature = "gui")]
pub fn maybe_offer(m: &Manifest, file: &Path, app: &Places, php: &Php) {
    if !m.install.prompt || installed(m).is_some() {
        return;
    }
    let declined = app.data.join(".install-declined");
    if declined.exists() {
        return;
    }
    let yes = ask(&format!("Install {}?", m.name), &format!("Add {} to your applications, so you can start it from the menu like any other app?", m.name), true);
    if yes {
        if let Err(e) = install(m, file, app, php, false) {
            ask(&m.name, &format!("It couldn't be installed: {e:#}"), false);
        }
    } else {
        let _ = fs::create_dir_all(&app.data);
        let _ = fs::write(declined, "");
    }
}

#[cfg(feature = "gui")]
const DIALOG_FLAG: &str = "--phpxe-dialog";

/// A message box (yes/no when `question`) shown by a child process of this same program. rfd's GTK dialogs run on
/// a GTK thread of their own that then keeps GTK's main context, so one shown before the window's event loop starts
/// made tao fail ("Failed to acquire ownership of main context"): the app crashed right after the install offer.
#[cfg(feature = "gui")]
pub fn ask(title: &str, text: &str, question: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    Command::new(exe)
        .arg(DIALOG_FLAG)
        .arg(if question { "yesno" } else { "error" })
        .arg(title)
        .arg(text)
        .stdin(Stdio::null())
        .status()
        .map(|s| s.code() == Some(0))
        .unwrap_or(false)
}

/// The child side of `ask`: Some(exit code) when this run is one (0 = yes / ok).
#[cfg(not(feature = "gui"))]
pub fn dialog_child(_: &[String]) -> Option<i32> {
    None
}

#[cfg(feature = "gui")]
pub fn dialog_child(args: &[String]) -> Option<i32> {
    let [flag, kind, title, text] = args else { return None };
    if flag != DIALOG_FLAG {
        return None;
    }
    let d = rfd::MessageDialog::new().set_title(title.as_str()).set_description(text.as_str());
    let answer = if kind == "yesno" {
        d.set_buttons(rfd::MessageButtons::YesNo).show()
    } else {
        d.set_level(rfd::MessageLevel::Error).show()
    };
    Some(if matches!(answer, rfd::MessageDialogResult::Yes | rfd::MessageDialogResult::Ok) { 0 } else { 1 })
}

/// Runs an install hook: a PHP script of the app, with the app's environment.
fn hook(m: &Manifest, app: &Places, php: &Php, script: &str, when: &str) {
    let _ = server::folders(m, app);
    let mut c = php.command();
    if app.code == app.app {
        c.arg(app.app.join(script));
    } else {
        // Inside a packed app's phar: PHP can't start a phar:// script by name, but it can require one.
        c.arg("-r").arg("require $argv[1];").arg(server::join(&app.code, script));
    }
    c.current_dir(&app.app);
    let opts = server::Options { dev: false, control: PathBuf::new(), args: vec![], profile: None, file: None };
    for (k, v) in server::environment(m, app, "", &opts) {
        c.env(k, v);
    }
    c.env("PHPXE_DESKTOP", "0").env("PHPXE_HOOK", when);
    crate::platform::quiet(&mut c);
    match c.status() {
        Ok(s) if s.success() => {}
        Ok(s) => eprintln!("Warning: the {when} script ({script}) failed ({s})"),
        Err(e) => eprintln!("Warning: the {when} script ({script}) couldn't run: {e}"),
    }
}

/// Tells the desktop about new entries, types and icons (Linux; the Start Menu watches its folder itself).
#[cfg(unix)]
fn refresh(p: &Places2) {
    let quiet = |cmd: &str, args: &[&Path]| {
        let _ = Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status();
    };
    if p.mime.join("packages").is_dir() {
        quiet("update-mime-database", &[&p.mime]);
    }
    quiet("update-desktop-database", &[&p.applications]);
    let _ = Command::new("gtk-update-icon-cache").arg("-q").arg("-t").arg("-f").arg(&p.icons).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(windows)]
fn refresh(_: &Places2) {}

#[cfg(unix)]
fn path_has(dir: &Path) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d == dir)).unwrap_or(false)
}

/// A path for a .desktop Exec line: quoted, with the characters the spec reserves escaped.
#[cfg(any(unix, test))]
pub fn exec_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        if c == '%' {
            out.push('%');
        }
        out.push(c);
    }
    out.push('"');
    // The .desktop format escapes backslashes once more.
    out.replace('\\', "\\\\")
}

#[cfg(any(unix, test))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(unix)]
pub fn png_size(p: &Path) -> Option<(u32, u32)> {
    let b = fs::read(p).ok()?;
    if b.len() < 24 || &b[1..4] != b"PNG" {
        return None;
    }
    Some((u32::from_be_bytes(b[16..20].try_into().ok()?), u32::from_be_bytes(b[20..24].try_into().ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(exec_quote(Path::new("/home/a b/x")), "\"/home/a b/x\"");
        assert_eq!(exec_quote(Path::new("/x/$y")), "\"/x/\\\\$y\"");
        assert_eq!(xml_escape("a<b&\"c"), "a&lt;b&amp;&quot;c");
    }
}
