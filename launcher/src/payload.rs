//! The single file: this launcher's own executable, then a zip (the app, and PHP when it's bundled), then a trailer:
//!
//!   [launcher][zip][zip length: u64 LE][sha256 of the zip: 32 bytes][b"PHPXEAP1"]
//!
//! On launch the zip is unpacked once into the cache, in a folder named after its hash, so a new version of the app
//! gets a fresh folder and an unchanged one starts at once.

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

/// Unpacks the payload into `<root>/<hash>/` (once) and returns that folder. Older versions' folders are removed.
pub fn unpack(p: &Payload, root: &Path) -> Result<PathBuf> {
    let short = &p.hash[..16];
    let target = root.join(short);
    if target.join(".complete").exists() {
        return Ok(target);
    }
    fs::create_dir_all(root)?;
    let tmp = root.join(format!(".{short}.{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let mut zip = zip::ZipArchive::new(Slice::open(p)?).context("the app inside this file can't be read")?;
    extract(&mut zip, &tmp)?;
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
    Ok(target)
}

/// Unpacks every entry by its clean relative path (no "..", no absolute paths), keeping executable bits.
pub fn extract<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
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
fn in_use(dir: &Path) -> bool {
    let Ok(pids) = fs::read_to_string(dir.join(".running")) else { return false };
    pids.lines().filter_map(|l| l.trim().parse::<u32>().ok()).any(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

/// Marks a version folder as used by this process (so another copy's update doesn't remove it underneath us).
pub fn mark_running(dir: &Path) {
    let file = dir.join(".running");
    let mut pids: Vec<String> = fs::read_to_string(&file).unwrap_or_default().lines().map(String::from).collect();
    pids.retain(|p| p.trim().parse::<u32>().map(|pid| Path::new(&format!("/proc/{pid}")).exists()).unwrap_or(false));
    pids.push(std::process::id().to_string());
    let _ = fs::write(file, pids.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
}
