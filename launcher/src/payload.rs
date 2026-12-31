//! The single file: this launcher's own executable, then a zip (the app, and PHP when it's bundled), then a trailer:
//!
//!   [launcher][zip][zip length: u64 LE][sha256 of the zip: 32 bytes][b"PHPXEAP1"]
//!
//! On launch the zip is unpacked once into the cache, in a folder named after its hash, so a new version of the app
//! gets a fresh folder and an unchanged one starts at once. A bundled PHP (`runtime/…`) is unpacked apart, into a
//! folder every app shares (`<cache>/phpxe-desktop/runtimes/<id>/`, named after the runtime's files): apps built
//! with the same PHP keep one copy of it instead of ~80 MB each. The version folder's `.runtime` names it.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"PHPXEAP1";
const TRAILER: u64 = 8 + 32 + 8;

#[derive(Debug, Clone)]
pub struct Payload {
    pub file: PathBuf,
    pub start: u64,
    pub len: u64,
    pub hash: String,
}

/// The payload carried by `file`, if it has one (a plain launcher has none).
pub fn find(file: &Path) -> Result<Option<Payload>> {
    let mut f = File::open(file)?;
    let size = f.metadata()?.len();
    if size < TRAILER {
        return Ok(None);
    }
    f.seek(SeekFrom::Start(size - TRAILER))?;
    let mut t = [0u8; TRAILER as usize];
    f.read_exact(&mut t)?;
    if &t[40..48] != MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(t[0..8].try_into().unwrap());
    if len > size - TRAILER {
        bail!("{} is damaged (its app is cut short)", file.display());
    }
    Ok(Some(Payload { file: file.to_path_buf(), start: size - TRAILER - len, len, hash: hex::encode(&t[8..40]) }))
}

/// The launcher part of `file`: everything before its payload (the whole file when it has none).
pub fn launcher_bytes(file: &Path) -> Result<Vec<u8>> {
    let mut bytes = fs::read(file)?;
    if let Some(p) = find(file)? {
        bytes.truncate(p.start as usize);
    }
    Ok(bytes)
}

/// Writes launcher + zip + trailer to `out`, executable.
pub fn write(out: &Path, launcher: &[u8], zip: &[u8]) -> Result<String> {
    let hash = Sha256::digest(zip);
    let tmp = out.with_extension("partial");
    {
        let mut f = File::create(&tmp).with_context(|| format!("can't write {}", tmp.display()))?;
        f.write_all(launcher)?;
        f.write_all(zip)?;
        f.write_all(&(zip.len() as u64).to_le_bytes())?;
        f.write_all(&hash)?;
        f.write_all(MAGIC)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(&tmp, out)?;
    Ok(hex::encode(hash))
}

/// A window onto the zip inside the file, for the zip reader.
pub struct Slice {
    file: File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Slice {
    pub fn open(p: &Payload) -> Result<Slice> {
        Ok(Slice { file: File::open(&p.file)?, start: p.start, len: p.len, pos: 0 })
    }
}

impl Read for Slice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.pos);
        let want = (buf.len() as u64).min(left) as usize;
        if want == 0 {
            return Ok(0);
        }
        self.file.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.file.read(&mut buf[..want])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Slice {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let next = match to {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => self.len as i128 + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

const RUNTIME: &str = "runtime/";

/// Where shared runtimes are unpacked: `<cache>/phpxe-desktop/runtimes`.
pub fn runtimes_root() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop/runtimes")
}

/// The id of the runtime a zip carries (None without one): a hash of its files' names, sizes and CRCs, read from the
/// zip's directory (nothing is decompressed), so the same PHP bundled into any app gets the same id.
pub fn runtime_id<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Result<Option<String>> {
    let mut names: Vec<String> = zip.file_names().filter_map(|n| n.ok()).filter(|n| n.starts_with(RUNTIME)).map(|n| n.into_owned()).collect();
    if names.is_empty() {
        return Ok(None);
    }
    names.sort();
    let mut h = Sha256::new();
    for n in &names {
        let e = zip.by_name(n)?;
        h.update(n.as_bytes());
        h.update(e.size().to_le_bytes());
        h.update(e.crc32().to_le_bytes());
        h.update(e.unix_mode().unwrap_or(0).to_le_bytes());
    }
    Ok(Some(hex(&h.finalize())[..16].to_string()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Unpacks the payload into `<root>/<hash>/` (once) and returns that folder; its bundled PHP goes to the shared
/// `runtimes` folder (once per runtime). Older versions' folders, and runtimes no version uses, are removed.
pub fn unpack(p: &Payload, root: &Path) -> Result<PathBuf> {
    unpack_with(p, root, &runtimes_root())
}

pub fn unpack_with(p: &Payload, root: &Path, runtimes: &Path) -> Result<PathBuf> {
    let short = &p.hash[..16];
    let target = root.join(short);
    if target.join(".complete").exists() {
        // Its shared PHP gone (cleared by hand)? Unpack just that again.
        let Ok(rid) = fs::read_to_string(target.join(".runtime")) else { return Ok(target) };
        // A fetched app's runtime isn't in its file: it gets one again when it starts (crate::fetch).
        if target.join(crate::fetch::PIN_FILE).exists() {
            return Ok(target);
        }
        if runtimes.join(rid.trim()).join(".complete").exists() {
            return Ok(target);
        }
        let mut zip = zip::ZipArchive::new(Slice::open(p)?).context("the app inside this file can't be read")?;
        unpack_runtime(&mut zip, runtimes, rid.trim())?;
        return Ok(target);
    }
    fs::create_dir_all(root)?;
    let tmp = root.join(format!(".{short}.{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let mut zip = zip::ZipArchive::new(Slice::open(p)?).context("the app inside this file can't be read")?;
    let rid = runtime_id(&mut zip)?;
    if let Some(rid) = &rid {
        unpack_runtime(&mut zip, runtimes, rid)?;
    }
    extract_where(&mut zip, &tmp, |name| !name.starts_with(RUNTIME))?;
    if let Some(rid) = &rid {
        fs::write(tmp.join(".runtime"), rid)?;
    }
    fs::write(tmp.join(".complete"), &p.hash)?;
    // Two starts at once both unpack: the first rename wins, and the other must never remove the folder the first is
    // already running from. Only a half-made folder (no .complete: an unpack that died) is cleared first.
    if target.join(".complete").exists() {
        let _ = fs::remove_dir_all(&tmp);
        return Ok(target);
    }
    let _ = fs::remove_dir_all(&target);
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_dir_all(&tmp);
        if target.join(".complete").exists() {
            return Ok(target);
        }
        return Err(e.into());
    }
    // Earlier versions of this app: gone once a newer one is unpacked (unless still in use: then next time).
    if let Ok(entries) = fs::read_dir(root) {
        for e in entries.flatten() {
            let path = e.path();
            if path != target && path.join(".complete").exists() && !in_use(&path) {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    if rid.is_some() || runtimes.exists() {
        sweep_runtimes(runtimes, root.parent().and_then(Path::parent));
    }
    Ok(target)
}

/// The shared runtime a version folder runs with (None: it carries none, or it's an older folder with its own).
pub fn runtime_of(version_dir: &Path) -> Option<PathBuf> {
    let own = version_dir.join("runtime");
    if own.is_dir() {
        return Some(own);
    }
    let id = fs::read_to_string(version_dir.join(".runtime")).ok()?;
    let id = id.trim();
    if id.len() != 16 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(runtimes_root().join(id))
}

/// Unpacks the zip's `runtime/…` into `<runtimes>/<id>/` once (same care as a version folder: a temporary folder,
/// renamed into place; never remove a complete one, another app may be running from it).
fn unpack_runtime<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, runtimes: &Path, id: &str) -> Result<()> {
    let target = runtimes.join(id);
    if target.join(".complete").exists() {
        return Ok(());
    }
    fs::create_dir_all(runtimes)?;
    let tmp = runtimes.join(format!(".{id}.{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let staged = tmp.join("x");
    extract_where(zip, &staged, |name| name.starts_with(RUNTIME))?;
    // The zip's entries are runtime/…: move that folder's contents up to the runtime folder itself.
    fs::rename(staged.join("runtime"), tmp.join("r"))?;
    let _ = fs::remove_dir_all(&staged);
    let made = tmp.join("r");
    fs::write(made.join(".complete"), id)?;
    if target.join(".complete").exists() {
        let _ = fs::remove_dir_all(&tmp);
        return Ok(());
    }
    let _ = fs::remove_dir_all(&target);
    let moved = fs::rename(&made, &target);
    let _ = fs::remove_dir_all(&tmp);
    if moved.is_err() && !target.join(".complete").exists() {
        moved?;
    }
    Ok(())
}

/// Removes shared runtimes no app's version folder names any more (an uninstalled app, an app now built with
/// another PHP). `cache` = the folder holding every app's `<id>/versions/`.
fn sweep_runtimes(runtimes: &Path, cache: Option<&Path>) {
    let Some(cache) = cache else { return };
    let mut used = std::collections::HashSet::new();
    if let Ok(apps) = fs::read_dir(cache) {
        for app in apps.flatten() {
            let Ok(versions) = fs::read_dir(app.path().join("versions")) else { continue };
            for v in versions.flatten() {
                if let Ok(id) = fs::read_to_string(v.path().join(".runtime")) {
                    used.insert(id.trim().to_string());
                }
            }
        }
    }
    let Ok(entries) = fs::read_dir(runtimes) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        // Only complete runtimes (a half-made one may be another start unpacking right now).
        if !name.starts_with('.') && e.path().join(".complete").exists() && !used.contains(&name) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Unpacks the entries whose names `keep` accepts, each by its clean relative path (no "..", no absolute paths),
/// keeping executable bits.
pub fn extract_where<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, to: &Path, keep: impl Fn(&str) -> bool) -> Result<()> {
    fs::create_dir_all(to)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        if !keep(&entry.name()?) {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else { bail!("the package holds an unsafe path: {}", entry.name().unwrap_or_default()) };
        let path = to.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&path)?;
        io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

/// A version folder is in use while a running copy holds its lock file (written by the launcher at start).
pub fn in_use(dir: &Path) -> bool {
    !users(dir).is_empty()
}

/// The processes (other than this one) running from a version folder, by its `.running` file.
pub fn users(dir: &Path) -> Vec<u32> {
    let me = std::process::id();
    fs::read_to_string(dir.join(".running")).unwrap_or_default().lines().filter_map(alive).filter(|&pid| pid != me).collect()
}

/// A process's start time (platform.rs): with the pid it names one process for good, where a pid alone is given out
/// again to some other process once this one is gone.
pub fn proc_start(pid: u32) -> Option<u64> {
    crate::platform::process_start(pid)
}

/// A line of `.running` ("pid start", or just "pid" from older launchers): the process it names, while it's still
/// that process (a pid alone: while any process has the pid).
fn alive(line: &str) -> Option<u32> {
    let mut parts = line.split_whitespace();
    let pid: u32 = parts.next()?.parse().ok()?;
    match parts.next() {
        Some(start) => (proc_start(pid)? == start.parse::<u64>().ok()?).then_some(pid),
        None => crate::platform::process_alive(pid).then_some(pid),
    }
}

/// An uninstalled app's unpacked copies (`<cache>/<id>/versions/*`), then the shared runtimes nothing uses any more.
/// A copy some other process still runs from stays (its next start after an install unpacks again anyway).
pub fn forget_unpacked(id: &str) {
    let cache = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    let root = cache.join(id).join("versions");
    if let Ok(entries) = fs::read_dir(&root) {
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            // Complete copies, and half-made ones (".<hash>.<pid>") whose unpacking process is gone.
            let dead_tmp = name.starts_with('.')
                && name.rsplit('.').next().and_then(|p| p.parse::<u32>().ok()).is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists());
            if (path.join(".complete").exists() && !in_use(&path)) || dead_tmp {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    let _ = fs::remove_dir(&root);
    let _ = fs::remove_dir(cache.join(id));
    sweep_runtimes(&runtimes_root(), Some(&cache));
}

/// Removes the shared runtimes no app's unpacked copy uses (after clearing an app's copies).
pub fn sweep_unused_runtimes() {
    let cache = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    sweep_runtimes(&runtimes_root(), Some(&cache));
}

/// Marks a version folder as used by this process (so another copy's update doesn't remove it underneath us): a
/// line "pid start" (lines of processes that are gone are dropped).
pub fn mark_running(dir: &Path) {
    let file = dir.join(".running");
    let me = std::process::id();
    let mut lines: Vec<String> = fs::read_to_string(&file).unwrap_or_default().lines().filter(|l| alive(l).is_some_and(|pid| pid != me)).map(String::from).collect();
    lines.push(match proc_start(me) {
        Some(start) => format!("{me} {start}"),
        None => me.to_string(),
    });
    let _ = fs::write(file, lines.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn running_marks() {
        let dir = std::env::temp_dir().join(format!("phpxe-running-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let me = std::process::id();
        let start = proc_start(me).expect("our own start time");
        assert!(start > 0);
        // Another process that lives through the test (ping: Windows has no sleep, and timeout needs a console).
        let mut other = if cfg!(windows) {
            std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn()
        } else {
            std::process::Command::new("sleep").arg("30").spawn()
        }
        .expect("a process to watch");
        let (pid, pstart) = (other.id(), proc_start(other.id()).expect("its start time"));
        // Older launchers wrote the pid alone: it counts while any process has the pid.
        fs::write(dir.join(".running"), format!("{pid}")).unwrap();
        assert_eq!(users(&dir), vec![pid]);
        assert!(in_use(&dir));
        // With a start time, a pid handed out again to another process doesn't; nor a pid nobody has, ourselves, or nonsense.
        fs::write(dir.join(".running"), format!("{pid} {}\n4194303 1\n{me} {start}\nnonsense\n", pstart + 1)).unwrap();
        assert!(users(&dir).is_empty());
        // The other process, with its real start time, counts; marking adds us and drops the lines of processes that are gone.
        fs::write(dir.join(".running"), format!("{pid} {pstart}\n4194303\n4194302 7")).unwrap();
        mark_running(&dir);
        assert_eq!(fs::read_to_string(dir.join(".running")).unwrap(), format!("{pid} {pstart}\n{me} {start}"));
        assert_eq!(users(&dir), vec![pid]);
        let _ = other.kill();
        let _ = other.wait();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("phpxe-payload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut buf = Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            z.start_file("app/hello.txt", opts).unwrap();
            z.write_all(b"hi").unwrap();
            z.finish().unwrap();
        }
        let out = dir.join("app");
        assert!(find(&dir.join("missing")).is_err());
        fs::write(dir.join("plain"), b"#!launcher").unwrap();
        assert!(find(&dir.join("plain")).unwrap().is_none());
        write(&out, b"#!launcher", buf.get_ref()).unwrap();
        let p = find(&out).unwrap().unwrap();
        assert_eq!(launcher_bytes(&out).unwrap(), b"#!launcher");
        let unpacked = unpack(&p, &dir.join("cache")).unwrap();
        assert_eq!(fs::read_to_string(unpacked.join("app/hello.txt")).unwrap(), "hi");
        assert_eq!(unpack(&p, &dir.join("cache")).unwrap(), unpacked, "once");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn app_zip(text: &str, php: &[u8]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            z.start_file("app/hello.txt", opts).unwrap();
            z.write_all(text.as_bytes()).unwrap();
            z.start_file("runtime/bin/php", opts).unwrap();
            z.write_all(php).unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn shared_runtime() {
        let dir = std::env::temp_dir().join(format!("phpxe-runtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("cache");
        let shared = cache.join("phpxe-desktop/runtimes");
        let make = |name: &str, text: &str, php: &[u8]| {
            write(&dir.join(name), b"#!l", &app_zip(text, php)).unwrap();
            find(&dir.join(name)).unwrap().unwrap()
        };
        let a = make("a", "one", b"php8.3");
        let b = make("b", "two", b"php8.3");
        let va = unpack_with(&a, &cache.join("app.a/versions"), &shared).unwrap();
        let vb = unpack_with(&b, &cache.join("app.b/versions"), &shared).unwrap();
        assert!(!va.join("runtime").exists(), "the app's folder holds no PHP");
        let ra = fs::read_to_string(va.join(".runtime")).unwrap();
        assert_eq!(ra, fs::read_to_string(vb.join(".runtime")).unwrap(), "same PHP, same runtime");
        assert_eq!(fs::read(shared.join(&ra).join("bin/php")).unwrap(), b"php8.3");
        assert_eq!(fs::read_dir(&shared).unwrap().count(), 1, "one copy");
        // App b moves to another PHP: both runtimes stay while a uses the first.
        let b2 = make("b2", "two", b"php8.4");
        let vb2 = unpack_with(&b2, &cache.join("app.b/versions"), &shared).unwrap();
        let rb = fs::read_to_string(vb2.join(".runtime")).unwrap();
        assert_ne!(rb, ra);
        assert!(shared.join(&ra).exists() && shared.join(&rb).exists());
        // App a goes away: its runtime goes on the next unpack.
        fs::remove_dir_all(cache.join("app.a")).unwrap();
        let _ = fs::remove_dir_all(&vb2);
        unpack_with(&b2, &cache.join("app.b/versions"), &shared).unwrap();
        assert!(!shared.join(&ra).exists(), "unused runtime removed");
        assert!(shared.join(&rb).join(".complete").exists());
        // Cleared by hand: the next start unpacks it again.
        fs::remove_dir_all(shared.join(&rb)).unwrap();
        unpack_with(&b2, &cache.join("app.b/versions"), &shared).unwrap();
        assert_eq!(fs::read(shared.join(&rb).join("bin/php")).unwrap(), b"php8.4");
        fs::remove_dir_all(&dir).unwrap();
    }
}
