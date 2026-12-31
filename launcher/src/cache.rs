//! What an app keeps in its cache folder (`~/.cache/<id>/`), part by part, and clearing the parts people pick:
//! `phpxe-desktop cache <id> [--json] [--clear part,part]` (xe-control's Clean up). phpxe-desktop's own parts (the
//! unpacked app, the windows' web cache, logs, saved page data) plus what the app says it keeps (manifest `cache`);
//! what's left is "other". Nothing is cleared while the app runs.

use crate::manifest::{self, CACHE_RESERVED, CacheEntry};
use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// The windows' caches inside `webview/` (fetched again when needed); everything else there is page data.
const WEB_CACHE: &[&str] = &["WebKitCache", "CacheStorage", "offline-web-application-cache", "GPUCache", "ShaderCache"];

#[derive(Debug, Clone, serde::Serialize)]
pub struct Part {
    /// "copy", "web", "logs", "site", "other", or "app:<path>" for one the app lists.
    pub key: String,
    pub label: String,
    pub about: String,
    pub bytes: u64,
    /// Better kept: clearing it costs people something.
    pub keep: bool,
    #[serde(skip)]
    pub paths: Vec<PathBuf>,
}

/// The app's cache folder.
pub fn folder(id: &str) -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join(id)
}

/// Is a copy of the app running (one of its unpacked versions in use)?
pub fn running(dir: &Path) -> bool {
    !users(dir).is_empty()
}

/// The processes running the app, from every unpacked copy's `.running` (for `phpxe-desktop stop`).
pub fn users(dir: &Path) -> Vec<u32> {
    let mut pids: Vec<u32> = fs::read_dir(dir.join("versions")).map(|d| d.flatten().flat_map(|e| crate::payload::users(&e.path())).collect()).unwrap_or_default();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// What the app says it keeps: its file's manifest, else its install record. Entries are checked again here
/// (installed.json is only a file).
pub fn declared(id: &str) -> Vec<CacheEntry> {
    let Some(rec) = crate::install::installed_id(id) else { return vec![] };
    let from_file = crate::payload::find(&rec.file).ok().flatten().and_then(|p| crate::launch::payload_manifest(&p).ok()).map(|m| m.cache);
    from_file.unwrap_or(rec.cache).into_iter().filter(|c| {
        let top = c.path.split('/').next().unwrap_or_default();
        manifest::clean_relative(&c.path) && !CACHE_RESERVED.contains(&top) && !c.label.trim().is_empty()
    }).collect()
}

/// Every part of `dir` (the app's cache folder), with sizes. The app's own entries are listed even when empty.
pub fn parts(dir: &Path, declared: &[CacheEntry]) -> Vec<Part> {
    let mut out = Vec::new();
    let mut add = |key: &str, label: &str, about: &str, keep: bool, paths: Vec<PathBuf>, always: bool| {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect();
        if paths.is_empty() && !always {
            return;
        }
        let bytes = paths.iter().map(|p| size(p)).sum();
        out.push(Part { key: key.into(), label: label.into(), about: about.into(), bytes, keep, paths });
    };
    add("copy", "Unpacked app", "The app as unpacked from its file. Unpacked again, fresh, at its next start: clearing it repairs a copy that was changed or damaged.",
        false, vec![dir.join("versions"), dir.join("run")], false);
    let webview = dir.join("webview");
    add("web", "Web cache", "Pages, scripts and pictures the app's windows keep to open faster. Fetched again when needed.",
        false, WEB_CACHE.iter().map(|n| webview.join(n)).collect(), false);
    add("logs", "Logs", "What the app's PHP and its windows wrote while they ran: errors and warnings.", false, vec![dir.join("logs")], false);
    for c in declared {
        let about = if c.about.is_empty() { "Kept by the app; it makes it again when it needs it." } else { c.about.as_str() };
        add(&format!("app:{}", c.path), &c.label, about, c.keep, vec![dir.join(&c.path)], true);
    }
    let site: Vec<PathBuf> = fs::read_dir(&webview)
        .map(|d| d.flatten().filter(|e| !WEB_CACHE.contains(&e.file_name().to_string_lossy().as_ref())).map(|e| e.path()).collect())
        .unwrap_or_default();
    add("site", "Saved page data", "What the app's pages saved in its windows: settings, sign-ins, offline data. Clearing it can sign you out or reset choices.",
        true, site, false);
    // Everything else at the top of the folder (an app's entry inside a folder leaves that folder's rest here too).
    let taken: Vec<&str> = declared.iter().map(|c| c.path.split('/').next().unwrap_or_default()).collect();
    let other: Vec<PathBuf> = fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            !CACHE_RESERVED.contains(&n.as_str()) && !taken.contains(&n.as_str())
        }).map(|e| e.path()).collect())
        .unwrap_or_default();
    add("other", "Other files", "Files the app keeps here without saying what they are. A cache can usually be cleared, but the app may need time to make them again.",
        true, other, false);
    out
}

/// Clears the parts named in `keys` (refused while the app runs); returns the bytes freed.
pub fn clear(id: &str, dir: &Path, declared: &[CacheEntry], keys: &[String]) -> Result<u64> {
    if running(dir) {
        bail!("{id} is running: close it first (it uses these files)");
    }
    let all = parts(dir, declared);
    for k in keys {
        // phpxe-desktop's own parts may simply not be there (nothing unpacked yet): nothing to clear, not a mistake.
        let own = matches!(k.as_str(), "copy" | "web" | "logs" | "site" | "other");
        if !own && !all.iter().any(|p| &p.key == k) {
            bail!("there's no part \"{k}\" here (there are: {})", all.iter().map(|p| p.key.as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    let mut freed = 0;
    for p in all.iter().filter(|p| keys.contains(&p.key)) {
        for path in &p.paths {
            // Only ever inside the app's cache folder, and never through a link out of it.
            if !path.starts_with(dir) || path.parent().is_some_and(|parent| parent != dir && parent.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())) {
                continue;
            }
            let before = size(path);
            let gone = match path.symlink_metadata() {
                Ok(m) if m.is_dir() => fs::remove_dir_all(path),
                Ok(_) => fs::remove_file(path),
                Err(_) => Ok(()),
            };
            if gone.is_ok() {
                freed += before;
            }
        }
        if p.key == "copy" {
            // Shared runtimes the removed copies used, when nothing else uses them.
            crate::payload::sweep_unused_runtimes();
        }
    }
    Ok(freed)
}

/// Bytes under `p` (links not followed).
fn size(p: &Path) -> u64 {
    let Ok(m) = p.symlink_metadata() else { return 0 };
    if !m.is_dir() {
        return if m.file_type().is_symlink() { 0 } else { m.len() };
    }
    fs::read_dir(p).map(|d| d.flatten().map(|e| size(&e.path())).sum()).unwrap_or(0)
}

/// `phpxe-desktop cache <id> [--json] [--clear part,part]`.
pub fn command(id: &str, json: bool, clear_keys: Option<&str>) -> Result<()> {
    if !manifest::valid_id(id) {
        bail!("\"{id}\" isn't an app id");
    }
    let dir = folder(id);
    let declared = declared(id);
    let mut freed = None;
    if let Some(keys) = clear_keys {
        let keys: Vec<String> = keys.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
        if keys.is_empty() {
            bail!("--clear <part,part>: name the parts to clear (phpxe-desktop cache {id} lists them)");
        }
        freed = Some(clear(id, &dir, &declared, &keys)?);
    }
    let parts = parts(&dir, &declared);
    let total: u64 = parts.iter().map(|p| p.bytes).sum();
    if json {
        println!("{}", serde_json::json!({ "id": id, "folder": dir, "running": running(&dir), "bytes": total, "freed": freed, "parts": parts }));
        return Ok(());
    }
    if let Some(f) = freed {
        println!("Cleared {}.", human(f));
    }
    println!("{} ({}{})", dir.display(), human(total), if running(&dir) { ", running" } else { "" });
    for p in &parts {
        println!("  {:<22} {:>9}  {}{}", p.key, human(p.bytes), p.label, if p.keep { " (better kept)" } else { "" });
    }
    Ok(())
}

fn human(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, n: usize) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![b'x'; n]).unwrap();
    }

    #[test]
    fn parts_and_clearing() {
        let dir = std::env::temp_dir().join(format!("phpxe-cache-{}", std::process::id())).join("com.example.c");
        let _ = fs::remove_dir_all(&dir);
        write(&dir.join("versions/abc/.complete"), 10);
        write(&dir.join("webview/WebKitCache/x"), 100);
        write(&dir.join("webview/localstorage/y"), 7);
        write(&dir.join("logs/php.log"), 5);
        write(&dir.join("thumbs/1.jpg"), 40);
        write(&dir.join("index.db"), 3);
        let declared = vec![CacheEntry { path: "thumbs".into(), label: "Thumbnails".into(), about: String::new(), keep: false },
            CacheEntry { path: "never".into(), label: "Never made".into(), about: String::new(), keep: true }];
        let p = parts(&dir, &declared);
        let get = |k: &str| p.iter().find(|x| x.key == k).map(|x| x.bytes);
        assert_eq!(get("copy"), Some(10));
        assert_eq!(get("web"), Some(100));
        assert_eq!(get("logs"), Some(5));
        assert_eq!(get("app:thumbs"), Some(40));
        assert_eq!(get("app:never"), Some(0));
        assert_eq!(get("site"), Some(7));
        assert_eq!(get("other"), Some(3));
        assert!(p.iter().find(|x| x.key == "site").unwrap().keep);

        assert!(clear("com.example.c", &dir, &declared, &["nope".into()]).is_err());
        assert!(clear("com.example.c", &dir, &declared, &["app:other".into()]).is_err());
        let freed = clear("com.example.c", &dir, &declared, &["web".into(), "app:thumbs".into(), "copy".into()]).unwrap();
        assert_eq!(freed, 150);
        assert!(!dir.join("webview/WebKitCache").exists() && !dir.join("thumbs").exists() && !dir.join("versions").exists());
        assert_eq!(clear("com.example.c", &dir, &declared, &["copy".into()]).unwrap(), 0, "nothing unpacked: nothing to clear");
        assert!(dir.join("webview/localstorage/y").exists() && dir.join("index.db").exists() && dir.join("logs/php.log").exists());

        // While a copy runs, nothing is cleared.
        write(&dir.join("versions/def/.complete"), 1);
        // (our own pid doesn't count as "another copy": another process's does)
        let mut other = crate::platform::long_lived_child();
        fs::write(dir.join("versions/def/.running"), other.id().to_string()).unwrap();
        assert!(running(&dir));
        assert!(clear("com.example.c", &dir, &declared, &["logs".into()]).is_err());
        let _ = other.kill();
        let _ = other.wait();
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }
}
