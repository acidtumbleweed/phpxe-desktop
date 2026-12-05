//! Starting at login (Linux, XDG autostart): ~/.config/autostart/<id>.desktop runs the installed file with
//! `--phpxe-background`. Switched off = the same file with Hidden=true, so the person's choice outlives a reinstall.

use crate::install;
use crate::manifest::Manifest;
use anyhow::{Result, bail};
use std::fs;
use std::path::PathBuf;

pub fn path(m: &Manifest) -> PathBuf {
    let config = dirs::config_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join(".config"));
    config.join("autostart").join(format!("{}.desktop", m.id))
}

/// Does it start at login?
pub fn enabled(m: &Manifest) -> bool {
    let Ok(text) = fs::read_to_string(path(m)) else { return false };
    !text.lines().any(|l| {
        let l = l.trim().replace(' ', "");
        l.eq_ignore_ascii_case("Hidden=true") || l.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

/// Has anyone decided yet (an entry, on or off)?
pub fn decided(m: &Manifest) -> bool {
    path(m).exists()
}

/// Switches it on or off. On needs the app installed: the entry runs the installed file.
pub fn set(m: &Manifest, on: bool) -> Result<()> {
    let Some(rec) = install::installed(m) else {
        bail!("starting at login needs {} installed (--install)", m.name);
    };
    let field = |s: &str| s.replace(['\n', '\r'], " ");
    let mut entry = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={} --phpxe-background\nTerminal=false\nNoDisplay=true\nX-Phpxe-Desktop-Autostart=true\n",
        field(&m.name),
        install::exec_quote(&rec.file)
    );
    if m.window.icon.is_some() {
        entry += &format!("Icon={}\n", m.id);
    }
    entry += if on { "X-GNOME-Autostart-enabled=true\n" } else { "Hidden=true\nX-GNOME-Autostart-enabled=false\n" };
    let p = path(m);
    fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("desktop.partial");
    fs::write(&tmp, entry)?;
    fs::rename(&tmp, &p)?;
    Ok(())
}

/// Uninstalling: the entry goes (only ours).
pub fn remove(m: &Manifest) {
    let p = path(m);
    if fs::read_to_string(&p).map(|t| t.contains("X-Phpxe-Desktop-Autostart=true")).unwrap_or(false) {
        let _ = fs::remove_file(p);
    }
}
