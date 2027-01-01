//! Fetched apps (`build.mode` "fetched"): the file carries no PHP, only the runtime it was built with (`fetch.json`
//! at the zip's root: name, PHP version, extensions, url, sha256). At start the launcher uses the newest PHP of the
//! local collection that fits the app (`Php::problems`): the shared runtimes (`payload::runtimes_root()`, also those
//! bundled apps unpacked) and the stored ones (`package::store()`). Only when none fits it downloads the pinned one
//! (curl, sha256 checked) into the shared folder as `<sha256[..16]>`, so every app that fits it uses that copy.
//! The version folder's `.runtime` names a shared runtime it uses, so `sweep_runtimes` keeps it.
//!
//! Runtimes come from the public phpxe-runtimes repository: `index.json` lists every build (never replaced).
//! `PHPXE_RUNTIMES_INDEX` points elsewhere (a URL or a file path: tests).

use crate::manifest::PhpConfig;
use crate::runtime::{self, Php, RuntimeInfo};
use crate::{package, payload, version};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const INDEX: &str = "https://raw.githubusercontent.com/acidtumbleweed/phpxe-runtimes/main/index.json";
/// The pin inside a fetched app's zip.
pub const PIN_FILE: &str = "fetch.json";

/// One runtime of the index (and the pin a fetched app carries).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub php: String,
    #[serde(default)]
    pub build: u32,
    #[serde(default)]
    pub kind: String,
    pub target: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Deserialize)]
struct Index {
    format: u32,
    runtimes: Vec<Entry>,
}

/// This machine, as runtimes name it: "x86_64-linux", "x86_64-windows".
pub fn target() -> String {
    format!("{}-{}", std::env::consts::ARCH, crate::platform::OS)
}

/// The systems apps are built for (`build --target`): what phpxe-desktop's releases and the runtimes index cover.
pub const TARGETS: &[&str] = &["x86_64-linux", "aarch64-linux", "x86_64-windows"];

/// Whether a runtime made for `t` runs on `target`: "x86_64-linux" also covers "x86_64-linux-gnu" (packed ones); a
/// runtime that names no target (older ones) is this machine's.
pub fn target_fits(t: &str, target: &str) -> bool {
    if t.is_empty() {
        return target == target_here();
    }
    t == target || t.strip_prefix(target).is_some_and(|rest| rest.starts_with('-'))
}

fn target_here() -> String {
    target()
}

/// Whether a runtime's target runs here.
pub fn runs_here(t: &str) -> bool {
    target_fits(t, &target())
}

fn index_url() -> String {
    std::env::var("PHPXE_RUNTIMES_INDEX").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| INDEX.to_string())
}

/// Fetches a URL (or reads a local path) as text.
fn get(url: &str) -> Result<Vec<u8>> {
    if !url.contains("://") {
        return fs::read(url).with_context(|| format!("can't read {url}"));
    }
    let out = Command::new("curl").args(["-fsSL", "--retry", "2", "--max-time", "60"]).arg(url).stderr(Stdio::piped()).output().context("can't run curl")?;
    if !out.status.success() {
        bail!("can't download {url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// Every runtime the index lists.
pub fn index() -> Result<Vec<Entry>> {
    let url = index_url();
    let i: Index = serde_json::from_slice(&get(&url)?).with_context(|| format!("{url} isn't a runtimes index"))?;
    if i.format != 1 {
        bail!("{url} is a newer index (format {}): update phpxe-desktop", i.format);
    }
    Ok(i.runtimes)
}

fn fits(info_version: &str, extensions: &[String], want: &PhpConfig) -> bool {
    version::satisfies(info_version, &want.version) && want.extensions.iter().all(|e| extensions.contains(&e.to_lowercase()))
}

/// The newest runtime of the index for `target` (this machine, or the one an app is built for) that fits (`name`:
/// that one, which must fit).
pub fn choose(entries: &[Entry], want: &PhpConfig, name: Option<&str>, target: &str) -> Result<Entry> {
    if let Some(n) = name {
        let e = entries.iter().find(|e| e.name == n).with_context(|| format!("the runtimes index has no \"{n}\""))?;
        if !target_fits(&e.target, target) {
            bail!("{n} is for {}, the build is for {target}", e.target);
        }
        if !fits(&e.php, &e.extensions, want) {
            bail!("{n} doesn't fit the app (PHP {} {})", want.version, want.extensions.join(" "));
        }
        return Ok(e.clone());
    }
    entries
        .iter()
        .filter(|e| target_fits(&e.target, target) && fits(&e.php, &e.extensions, want))
        .max_by(|a, b| version::compare(&a.php, &b.php).then(a.build.cmp(&b.build)))
        .cloned()
        .with_context(|| format!("no runtime in {} fits PHP {} with {} for {target}", index_url(), if want.version.is_empty() { "*" } else { &want.version }, want.extensions.join(" ")))
}

/// The local collection: (where, info), shared runtimes first.
pub fn local() -> Vec<(PathBuf, RuntimeInfo)> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(payload::runtimes_root()) {
        for e in entries.flatten() {
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with('.') || !complete(&p) {
                continue;
            }
            if let Some(info) = info_of(&p) {
                out.push((p, info));
            }
        }
    }
    out.extend(package::stored().into_iter().map(|(_, p, i)| (p, i)));
    out
}

fn info_of(dir: &Path) -> Option<RuntimeInfo> {
    serde_json::from_str(&fs::read_to_string(dir.join("runtime.json")).ok()?).ok()
}

/// The newest local runtime that fits and runs on this machine.
pub fn best_local(want: &PhpConfig) -> Option<(PathBuf, RuntimeInfo)> {
    local()
        .into_iter()
        .filter(|(_, i)| runs_here(&i.target) && fits(&i.version, &i.extensions, want))
        .max_by(|a, b| version::compare(&a.1.version, &b.1.version))
}

/// The pin a fetched app's version folder carries (None: it isn't a fetched app).
pub fn pin_of(version_dir: &Path) -> Option<Entry> {
    serde_json::from_str(&fs::read_to_string(version_dir.join(PIN_FILE)).ok()?).ok()
}

/// The shared folder a pinned runtime goes into: its sha256's first 16 characters.
fn pinned_dir(pin: &Entry) -> PathBuf {
    payload::runtimes_root().join(&pin.sha256[..16.min(pin.sha256.len())])
}

/// A stored runtime that is whole: unpacked to the end (`.complete`) and its PHP binary still there. An antivirus
/// that takes the binary leaves the folder and the marker; such a folder counts as missing and is fetched again.
fn complete(dir: &Path) -> bool {
    dir.join(".complete").exists() && runtime::bundled(dir).is_ok()
}

/// Downloads a pinned runtime into the shared folder (once), checking its sha256. Returns its folder.
pub fn download(pin: &Entry) -> Result<PathBuf> {
    if pin.sha256.len() != 64 || !pin.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("the runtime {} has no valid sha256", pin.name);
    }
    let target = pinned_dir(pin);
    if complete(&target) {
        return Ok(target);
    }
    let root = payload::runtimes_root();
    fs::create_dir_all(&root).with_context(|| format!("can't create {}", root.display()))?;
    let tmp = root.join(format!(".fetch-{}-{}", &pin.sha256[..16], std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).with_context(|| format!("can't create {}", tmp.display()))?;
    let result = (|| -> Result<()> {
        let bytes = get(&pin.url)?;
        let got = hex::encode(Sha256::digest(&bytes));
        if got != pin.sha256.to_lowercase() {
            bail!("{} doesn't match the sha256 the app was built with: not using it", pin.url);
        }
        let tar = tmp.join("runtime.tar.gz");
        fs::write(&tar, &bytes)?;
        package::untar(&tar, &tmp.join("x"))?;
        let rt = package::runtime_root(&tmp.join("x"))?;
        runtime::bundled(&rt)?;
        fs::write(rt.join(".complete"), &pin.sha256)?;
        if !complete(&target) {
            // A folder left without its binary (an antivirus took it) goes first; one that can't be removed (its
            // permissions changed when the antivirus put files back) is named, since a rename onto it is refused.
            let removed = fs::remove_dir_all(&target);
            if let Err(e) = fs::rename(&rt, &target)
                && !complete(&target)
            {
                return Err(e).with_context(|| match removed {
                    Err(r) if target.exists() => format!("can't replace {} (it couldn't be removed: {r}): check who owns that folder", target.display()),
                    _ => format!("can't put the runtime in {}", target.display()),
                });
            }
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&tmp);
    result?;
    Ok(target)
}

/// The PHP for a fetched app: the newest local one that fits, else its pinned runtime, downloaded. Names the shared
/// runtime it uses in the version folder's `.runtime` (so it isn't swept while the app uses it).
pub fn php_for(want: &PhpConfig, version_dir: &Path, pin: &Entry) -> Result<Php> {
    let dir = match best_local(want) {
        Some((dir, _)) => dir,
        None => {
            eprintln!("Downloading PHP {} ({:.0} MB) for this app, once: {}", pin.php, pin.size as f64 / 1_048_576.0, pin.url);
            notify(&format!("Getting PHP {} ready (first start)…", pin.php));
            download(pin).with_context(|| format!("this app needs PHP {} and none on this computer fits, so it downloads one first", pin.php))?
        }
    };
    if dir.parent() == Some(payload::runtimes_root().as_path())
        && let Some(name) = dir.file_name()
    {
        let _ = fs::write(version_dir.join(".runtime"), name.to_string_lossy().as_bytes());
    }
    let mut php = runtime::bundled(&dir)?;
    php.source = format!("PHP {} ({})", php.version, dir.display());
    Ok(php)
}

#[cfg(feature = "gui")]
fn notify(text: &str) {
    let _ = notify_rust::Notification::new().summary("phpxe-desktop").body(text).timeout(5000).show();
}

#[cfg(not(feature = "gui"))]
fn notify(_: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, php: &str, build: u32, target: &str, ext: &[&str]) -> Entry {
        Entry { name: name.into(), php: php.into(), build, target: target.into(), extensions: ext.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn chooses_the_newest_that_fits_this_machine() {
        let here = target();
        let other = if here.starts_with("x86_64") { "aarch64-linux" } else { "x86_64-windows" };
        let all = vec![
            e("a", "8.3.37", 1, &here, &["sqlite3"]),
            e("b", "8.4.28", 1, &here, &["sqlite3"]),
            e("b2", "8.4.28", 2, &here, &["sqlite3"]),
            e("c", "8.5.1", 1, other, &["sqlite3"]),
            e("d", "8.4.30", 1, &here, &[]),
        ];
        let want = |v: &str, x: &[&str]| PhpConfig { version: v.into(), extensions: x.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(choose(&all, &want(">=8.2", &["sqlite3"]), None, &here).unwrap().name, "b2", "newest version, then build; never another machine's");
        assert_eq!(choose(&all, &want("<8.4", &["sqlite3"]), None, &here).unwrap().name, "a");
        assert_eq!(choose(&all, &want(">=8.2", &[]), None, &here).unwrap().name, "d");
        assert!(choose(&all, &want(">=9", &[]), None, &here).is_err());
        assert_eq!(choose(&all, &want(">=8.2", &["sqlite3"]), Some("a"), &here).unwrap().name, "a", "a named one");
        assert!(choose(&all, &want(">=8.4", &[]), Some("a"), &here).is_err(), "a named one that doesn't fit");
        assert!(choose(&all, &want("", &[]), Some("c"), &here).is_err(), "another machine's");
        assert_eq!(choose(&all, &want("", &[]), None, other).unwrap().name, "c", "built for another system: its runtimes");
        assert!(choose(&all, &want("", &[]), Some("a"), other).is_err(), "a named one of another system");
        assert!(runs_here(&format!("{here}-gnu")) && runs_here("") && !runs_here(&format!("{here}x")));
        assert!(target_fits("x86_64-linux-gnu", "x86_64-linux") && !target_fits("x86_64-windows", "x86_64-linux") && !target_fits("", "x86_64-nowhere"));
    }
}
