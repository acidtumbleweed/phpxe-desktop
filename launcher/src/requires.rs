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
            let have = if name == COMMAND { command.get_or_insert_with(command_version).clone() } else { crate::install::installed_id(name).map(|i| i.version) };
            let ok = have.as_deref().is_some_and(|v| crate::version::satisfies(v, range));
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
