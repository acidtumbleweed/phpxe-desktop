//! What an app needs besides PHP (manifest `requires`): the installed phpxe-desktop command (for apps that run it,
//! like xe-developer) and other apps, each by a version range. Nothing here fetches anything: stores (xe-market) do,
//! from the same manifest; this tells `doctor` and the app's own start what's missing.

use crate::manifest::Manifest;
use std::process::{Command, Stdio};

/// The requirement on the phpxe-desktop command.
pub const COMMAND: &str = "phpxe-desktop";

/// One requirement and how this computer meets it.
pub struct Need {
    pub name: String,
    pub range: String,
    /// The version found (None = not installed).
    pub have: Option<String>,
    pub ok: bool,
}

impl Need {
    /// "phpxe-desktop >=0.5.5: 0.5.4 is installed" etc.
    pub fn describe(&self) -> String {
        match (&self.have, self.ok) {
            (Some(v), true) => format!("{} {} ({v})", self.name, self.range),
            (Some(v), false) => format!("{} {}: {v} is installed", self.name, self.range),
            (None, _) => format!("{} {}: not installed", self.name, self.range),
        }
    }
}

/// Every requirement of `m`, checked against what's installed.
pub fn check(m: &Manifest) -> Vec<Need> {
    check_all(&m.requires, &mut None)
}

/// The same for a list of requirements; `command` remembers the command's version between calls (None = not asked yet).
pub fn check_all(requires: &std::collections::BTreeMap<String, String>, command: &mut Option<Option<String>>) -> Vec<Need> {
    requires
        .iter()
        .map(|(name, range)| {
            let mut have = if name == COMMAND { command.get_or_insert_with(command_version).clone() } else { crate::install::installed_id(name).map(|i| i.version) };
            let mut ok = have.as_deref().is_some_and(|v| crate::version::satisfies(v, range));
            // A stored side copy of the command meets it too (the app is pointed at it when it starts).
            if !ok && name == COMMAND {
                if let Some((v, _)) = stored_for(range) {
                    have = Some(v);
                    ok = true;
                }
            }
            Need { name: name.clone(), range: range.clone(), have, ok }
        })
        .collect()
}

/// The version of the `phpxe-desktop` the shell finds ("phpxe-desktop 0.5.5" → "0.5.5").
pub fn command_version() -> Option<String> {
    let exe = crate::setup::on_path()?;
    let out = Command::new(exe).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().nth(1).map(str::to_string)
}

/// Where versions of the command are kept side by side, for apps that need another one than the shared command:
/// `<data>/phpxe-desktop/versions/<version>/phpxe-desktop` (xe-market puts them there, checked like the command).
pub fn versions_dir() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from("/tmp")).join("phpxe-desktop").join("versions")
}

/// The stored versions of the command, newest first.
pub fn stored() -> Vec<(String, std::path::PathBuf)> {
    let mut out: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(versions_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let v = e.file_name().to_string_lossy().to_string();
            let exe = e.path().join(crate::platform::exe_name(COMMAND));
            (crate::version::valid(&format!("={v}")) && exe.is_file()).then_some((v, exe))
        })
        .collect();
    out.sort_by(|a, b| crate::version::compare(&b.0, &a.0));
    out
}

/// The newest stored version that fits `range`.
pub fn stored_for(range: &str) -> Option<(String, std::path::PathBuf)> {
    stored().into_iter().find(|(v, _)| crate::version::satisfies(v, range))
}

/// The command an app needing `range` should use: None = the shared one (it fits, or nothing stored does), else a
/// stored copy's path. Its folder goes first on the app's PATH, so the app finds it like the shared one.
pub fn command_for(range: &str) -> Option<std::path::PathBuf> {
    if command_version().is_some_and(|v| crate::version::satisfies(&v, range)) {
        return None;
    }
    stored_for(range).map(|(_, p)| p)
}
