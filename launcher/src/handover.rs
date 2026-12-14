//! Hand-over to the installed launcher. A built app carries the launcher it was built with, so a launcher fix (say
//! windows loading through the token after a reboot) would only reach it with a new release of every app. Instead,
//! when an app file starts, it asks the installed `phpxe-desktop` command (`--phpxe-launcher`, which older commands
//! don't know: then nothing happens) and, when that one is newer and compatible (`^` this launcher's version: the same
//! minor while 0.x), runs the app through it: `exec <command> --phpxe-run-file <this file> <args…>`, same pid.
//!
//! Never to a command someone else could have changed (owned by this user or root, not writable by group or others),
//! never twice (`PHPXE_HANDED_OVER`), and off with `PHPXE_NO_HANDOVER=1`. Window apps only: console apps keep
//! their own small launcher.

use std::path::{Path, PathBuf};

/// The hidden option that runs an app file with this launcher (the installed command, handed over to).
pub const RUN_FILE: &str = "--phpxe-run-file";
/// The probe: prints what this launcher is, as one JSON line.
pub const PROBE: &str = "--phpxe-launcher";
/// What the hand-over understands; a newer launcher that changes it bumps this.
pub const HANDOVER: u32 = 1;

/// The probe's answer for this launcher.
pub fn describe() -> String {
    serde_json::json!({ "version": env!("CARGO_PKG_VERSION"), "gui": cfg!(feature = "gui"), "handover": HANDOVER }).to_string()
}

/// Whether a launcher that answered the probe with `answer` should run the app instead of this one (`own` = this
/// launcher's version).
pub fn better(answer: &str, own: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(answer.trim()).ok()?;
    let version = v.get("version")?.as_str()?;
    if v.get("gui")?.as_bool()? && v.get("handover")?.as_u64()? >= 1
        && crate::version::compare(version, own) == std::cmp::Ordering::Greater
        && crate::version::satisfies(version, &format!("^{own}"))
    {
        Some(version.to_string())
    } else {
        None
    }
}

/// Where the command is installed (`setup`): for this user, then for everyone.
fn candidates() -> Vec<PathBuf> {
    [false, true].iter().filter_map(|s| crate::setup::bin_dir(*s).ok()).map(|d| d.join("phpxe-desktop")).collect()
}

/// A command this user can trust to run their app: a file owned by them or root that nobody else can write.
fn trusted(p: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::getuid() };
    let Ok(target) = std::fs::canonicalize(p) else { return false };
    let ok = |m: &std::fs::Metadata| (m.uid() == uid || m.uid() == 0) && m.permissions().mode() & 0o022 == 0;
    match (std::fs::metadata(&target), target.parent().map(std::fs::metadata)) {
        (Ok(f), Some(Ok(d))) => f.is_file() && ok(&f) && ok(&d),
        _ => false,
    }
}

/// Runs the app file `exe` through a newer installed launcher when there is one. Returns only when it doesn't.
#[cfg(feature = "gui")]
pub fn maybe(exe: &Path, args: &[String]) {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if std::env::var_os("PHPXE_HANDED_OVER").is_some() || std::env::var("PHPXE_NO_HANDOVER").is_ok_and(|v| v == "1") {
        return;
    }
    let own = env!("CARGO_PKG_VERSION");
    for cmd in candidates() {
        if !cmd.is_file() || !trusted(&cmd) || std::fs::canonicalize(&cmd).ok() == std::fs::canonicalize(exe).ok() {
            continue;
        }
        let Ok(out) = Command::new(&cmd).arg(PROBE).stdin(Stdio::null()).stderr(Stdio::null()).output() else { continue };
        let Some(version) = better(&String::from_utf8_lossy(&out.stdout), own) else { continue };
        eprintln!("Running with the installed phpxe-desktop {version} (this file has {own})");
        let err = Command::new(&cmd).arg(RUN_FILE).arg(exe).args(args).env("PHPXE_HANDED_OVER", own).exec();
        eprintln!("Couldn't hand over to {}: {err}; running with this file's own launcher", cmd.display());
        return;
    }
}

#[cfg(not(feature = "gui"))]
pub fn maybe(_: &Path, _: &[String]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_over_only_to_a_newer_compatible_window_launcher() {
        let a = |v: &str, gui: bool, h: u32| serde_json::json!({"version": v, "gui": gui, "handover": h}).to_string();
        assert_eq!(better(&a("0.5.19", true, 1), "0.5.18"), Some("0.5.19".into()));
        assert_eq!(better(&a("0.5.18", true, 1), "0.5.18"), None, "the same version");
        assert_eq!(better(&a("0.5.17", true, 1), "0.5.18"), None, "older");
        assert_eq!(better(&a("0.6.0", true, 1), "0.5.18"), None, "another minor while 0.x");
        assert_eq!(better(&a("1.2.0", true, 1), "1.0.3"), Some("1.2.0".into()));
        assert_eq!(better(&a("2.0.0", true, 1), "1.0.3"), None, "another major");
        assert_eq!(better(&a("0.5.19", false, 1), "0.5.18"), None, "a console launcher has no windows");
        assert_eq!(better(&a("0.5.19", true, 0), "0.5.18"), None);
        assert_eq!(better("Error: unknown command", "0.5.18"), None, "an older command");
        assert_eq!(better("", "0.5.18"), None);
    }

    #[test]
    fn describes_itself() {
        let v: serde_json::Value = serde_json::from_str(&describe()).unwrap();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["handover"], HANDOVER);
    }
}
