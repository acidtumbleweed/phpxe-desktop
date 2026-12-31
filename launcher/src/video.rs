//! Video in app windows. WebKitGTK plays media through GStreamer, whose decoders and parsers come as plugins the
//! distributions package apart (good: VP8/VP9 and WebM/MP4 files, bad: the H.264 and VP9 parsers and subtitles,
//! libav: H.264 and AAC). A missing one never stops a window from opening, so nothing says why a video stays black
//! or a site's player gives up; `doctor` and `info --json` (`video`) report what's missing and what installs it.
use serde::Serialize;
use std::path::{Path, PathBuf};

/// A plugin web video needs: its file (libgst<file>.so), the package set it comes in and what it brings.
pub struct Need {
    pub file: &'static str,
    pub set: Set,
    pub brings: &'static str,
}

/// GStreamer's plugin sets, as the distributions package them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Set {
    Good,
    Bad,
    Libav,
}

pub const NEEDS: &[Need] = &[
    Need { file: "vpx", set: Set::Good, brings: "VP8 and VP9" },
    Need { file: "isomp4", set: Set::Good, brings: "MP4 files" },
    Need { file: "videoparsersbad", set: Set::Bad, brings: "the H.264 and VP9 parsers" },
    Need { file: "libav", set: Set::Libav, brings: "H.264 and AAC" },
];

/// A distribution's package manager: its install command and each set's package name (none = not packaged there:
/// Fedora's and openSUSE's libav come from RPM Fusion / Packman).
pub struct Distro {
    pub command: &'static str,
    pub install: &'static str,
    pub good: &'static str,
    pub bad: &'static str,
    pub libav: Option<&'static str>,
}

pub const DISTROS: &[Distro] = &[
    Distro { command: "apt-get", install: "sudo apt install", good: "gstreamer1.0-plugins-good", bad: "gstreamer1.0-plugins-bad", libav: Some("gstreamer1.0-libav") },
    Distro { command: "dnf", install: "sudo dnf install", good: "gstreamer1-plugins-good", bad: "gstreamer1-plugins-bad-free", libav: None },
    Distro { command: "pacman", install: "sudo pacman -S", good: "gst-plugins-good", bad: "gst-plugins-bad", libav: Some("gst-libav") },
    Distro { command: "zypper", install: "sudo zypper install", good: "gstreamer-plugins-good", bad: "gstreamer-plugins-bad", libav: None },
];

impl Distro {
    /// The package that brings a set here, if any.
    pub fn package(&self, set: Set) -> Option<&'static str> {
        match set {
            Set::Good => Some(self.good),
            Set::Bad => Some(self.bad),
            Set::Libav => self.libav,
        }
    }
}

/// The distribution's package manager, by which command is on the PATH; Debian's when none is (the names most
/// people know).
pub fn distro() -> &'static Distro {
    let path = std::env::var("PATH").unwrap_or_default();
    for d in DISTROS {
        if path.split(':').any(|dir| Path::new(dir).join(d.command).is_file()) {
            return d;
        }
    }
    &DISTROS[0]
}

#[derive(Serialize, Debug, PartialEq, Default)]
pub struct Report {
    /// The plugin folders found.
    pub folders: Vec<PathBuf>,
    /// What can't play (the needs' `brings`), in order.
    pub lacking: Vec<String>,
    /// The packages that bring them, in this distribution's names, each once.
    pub missing: Vec<String>,
    /// The command that installs them; none when nothing is missing, or when the distribution doesn't package what
    /// is (libav outside its main repositories).
    pub install: Option<String>,
}

/// Where GStreamer looks for plugins here: the GST_PLUGIN_* variables, the user's own folder, the distribution's.
pub fn folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for var in ["GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_PATH"] {
        if let Ok(v) = std::env::var(var) {
            out.extend(v.split(':').filter(|p| !p.is_empty()).map(PathBuf::from));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        out.push(Path::new(&home).join(".local/share/gstreamer-1.0/plugins"));
    }
    for d in [
        "/usr/lib/x86_64-linux-gnu/gstreamer-1.0",
        "/usr/lib/aarch64-linux-gnu/gstreamer-1.0",
        "/usr/lib64/gstreamer-1.0",
        "/usr/lib/gstreamer-1.0",
        "/usr/local/lib/gstreamer-1.0",
        "/usr/local/lib64/gstreamer-1.0",
    ] {
        out.push(PathBuf::from(d));
    }
    out.retain(|p| p.is_dir());
    out.dedup();
    out
}

/// The plugins web video needs against those installed.
pub fn check() -> Report {
    // Windows: WebView2 brings its own media code; nothing to install.
    if cfg!(windows) {
        return Report::default();
    }
    let folders = folders();
    let mut have: Vec<String> = Vec::new();
    for f in &folders {
        let Ok(entries) = std::fs::read_dir(f) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(stem) = name.strip_prefix("libgst").and_then(|n| n.strip_suffix(".so")) {
                have.push(stem.to_string());
            }
        }
    }
    judge(folders, &have, distro())
}

/// `have` = the plugin names installed (libgst<name>.so).
pub fn judge(folders: Vec<PathBuf>, have: &[String], distro: &Distro) -> Report {
    let mut r = Report { folders, ..Default::default() };
    let mut unpackaged = false;
    for n in NEEDS {
        if have.iter().any(|h| h == n.file) {
            continue;
        }
        r.lacking.push(n.brings.to_string());
        match distro.package(n.set) {
            Some(p) if !r.missing.iter().any(|m| m == p) => r.missing.push(p.to_string()),
            Some(_) => {}
            None => unpackaged = true,
        }
    }
    if !r.missing.is_empty() {
        r.install = Some(format!("{} {}", distro.install, r.missing.join(" ")));
    } else if unpackaged {
        r.install = None;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn everything_there_means_nothing_to_install() {
        let r = judge(vec![PathBuf::from("/x")], &s(&["coreelements", "vpx", "isomp4", "videoparsersbad", "libav"]), &DISTROS[0]);
        assert_eq!((r.lacking.len(), r.missing.len(), r.install), (0, 0, None));
    }

    #[test]
    fn the_parsers_and_libav_missing_name_their_packages_once() {
        let r = judge(vec![], &s(&["vpx", "isomp4", "matroska"]), &DISTROS[0]);
        assert_eq!(r.lacking, s(&["the H.264 and VP9 parsers", "H.264 and AAC"]));
        assert_eq!(r.missing, s(&["gstreamer1.0-plugins-bad", "gstreamer1.0-libav"]));
        assert_eq!(r.install.as_deref(), Some("sudo apt install gstreamer1.0-plugins-bad gstreamer1.0-libav"));
        let r = judge(vec![], &[], &DISTROS[0]);
        assert_eq!(r.missing, s(&["gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad", "gstreamer1.0-libav"]), "good named once for two needs");
    }

    #[test]
    fn each_distribution_names_its_own_packages() {
        let fedora = &DISTROS[1];
        let r = judge(vec![], &s(&["vpx", "isomp4"]), fedora);
        assert_eq!(r.lacking.len(), 2, "libav is still lacking there");
        assert_eq!(r.missing, s(&["gstreamer1-plugins-bad-free"]), "libav isn't in Fedora's repositories, so it's not told to install it");
        assert_eq!(r.install.as_deref(), Some("sudo dnf install gstreamer1-plugins-bad-free"));
        let r = judge(vec![], &s(&["vpx", "isomp4", "videoparsersbad"]), fedora);
        assert_eq!((r.lacking.len(), r.missing.len(), r.install), (1, 0, None), "only libav lacking on Fedora: nothing to install from its repositories");
        let r = judge(vec![], &[], &DISTROS[2]);
        assert_eq!(r.install.as_deref(), Some("sudo pacman -S gst-plugins-good gst-plugins-bad gst-libav"));
        assert!(DISTROS.iter().all(|d| d.command.len() > 2 && d.install.starts_with("sudo ")));
    }

    #[test]
    fn check_reads_real_folders_without_failing() {
        let r = check();
        assert_eq!(r.install.is_some(), !r.missing.is_empty());
    }
}
