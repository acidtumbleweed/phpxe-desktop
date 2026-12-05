//! Signed builds: Ed25519 over a file's SHA-256, in a `<file>.sig` beside it. Whoever installs the file (xe-market,
//! a script) checks it against the publisher's public key, so a changed or swapped download is refused.
//!
//!   <file>.sig:  phpxe-desktop signature v1
//!                key <public key, hex>
//!                sha256 <the file's sha256, hex>
//!                sig <Ed25519 signature of "phpxe-desktop signature v1\n<sha256>\n", hex>
//!
//!                endorsed-by <another public key, hex> <its signature of
//!                            "phpxe-desktop key endorsement v1\n<this .sig's key>\n", hex>   (any number, optional)
//!
//! A signing key is a file holding the 32-byte secret seed in hex (0600), or env PHPXE_SIGNING_KEY (for CI).
//!
//! **Backup keys**: a second key kept offline vouches for a new main key (`key endorse`), so installs that trust the
//! backup also accept files signed by the new key. Endorsements ride in every .sig: from env
//! PHPXE_SIGNING_ENDORSEMENTS (lines) and from `<key file>.endorsements` beside a key file. They're public: only the
//! keys are secret.

use anyhow::{Context, Result, bail};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const HEADER: &str = "phpxe-desktop signature v1";
pub const ENV: &str = "PHPXE_SIGNING_KEY";
pub const ENDORSE_HEADER: &str = "phpxe-desktop key endorsement v1";
pub const ENV_ENDORSEMENTS: &str = "PHPXE_SIGNING_ENDORSEMENTS";

/// What an endorsement signs: the public key it vouches for.
pub fn endorsement_message(public: &str) -> String {
    format!("{ENDORSE_HEADER}\n{public}\n")
}

/// `by` vouches for `public` (hex): the `endorsed-by …` line for .sig files.
pub fn endorse(by: &SigningKey, public: &str) -> Result<String> {
    let public = public.trim().to_lowercase();
    VerifyingKey::from_bytes(&from_hex::<32>(&public, "the public key")?).context("that isn't an Ed25519 public key")?;
    if public == public_of(by) {
        bail!("a key can't vouch for itself: endorse a new main key with your backup key");
    }
    let sig = by.sign(endorsement_message(&public).as_bytes());
    Ok(format!("endorsed-by {} {}", public_of(by), hex::encode(sig.to_bytes())))
}

/// Checks an `endorsed-by <key> <sig>` line for `public`. Returns the endorsing key.
pub fn check_endorsement(line: &str, public: &str) -> Result<String> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    let ["endorsed-by", by, sig] = parts.as_slice() else { bail!("not an endorsement line: {line}") };
    let key = VerifyingKey::from_bytes(&from_hex::<32>(by, "the endorsing key")?).context("the endorsing key isn't an Ed25519 key")?;
    let sig = Signature::from_bytes(&from_hex::<64>(sig, "the endorsement")?);
    key.verify(endorsement_message(public).as_bytes(), &sig)
        .map_err(|_| anyhow::anyhow!("the endorsement by {by} isn't for the key {public}"))?;
    Ok(by.to_lowercase())
}

/// The endorsements to put in .sig files made with this key: env PHPXE_SIGNING_ENDORSEMENTS and `<key file>.endorsements`,
/// each checked (one for another key is an error, so a mix-up is found when signing, not by the people installing).
pub fn endorsements_for(key: &SigningKey, source: &str) -> Result<Vec<String>> {
    let mut text = std::env::var(ENV_ENDORSEMENTS).unwrap_or_default();
    if source != "env" {
        let mut f = std::ffi::OsString::from(crate::package::expand_home(source));
        f.push(".endorsements");
        if let Ok(t) = fs::read_to_string(&f) {
            text += "\n";
            text += &t;
        }
    }
    let public = public_of(key);
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        check_endorsement(line, &public).with_context(|| format!("{ENV_ENDORSEMENTS} / .endorsements"))?;
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !out.contains(&line) {
            out.push(line);
        }
    }
    Ok(out)
}

/// The message a signature covers.
pub fn message(sha256: &str) -> String {
    format!("{HEADER}\n{sha256}\n")
}

pub fn default_key_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("phpxe-desktop").join("signing.key")
}

pub fn sha256_file(file: &Path) -> Result<String> {
    let mut f = fs::File::open(file).with_context(|| format!("can't read {}", file.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

fn from_hex<const N: usize>(text: &str, what: &str) -> Result<[u8; N]> {
    let bytes = hex::decode(text.trim()).with_context(|| format!("{what} isn't hex"))?;
    bytes.try_into().map_err(|_| anyhow::anyhow!("{what} should be {N} bytes ({} hex characters)", N * 2))
}

/// A new key in `file` (never over an existing one). Returns the public key.
pub fn new_key(file: &Path) -> Result<String> {
    if file.exists() {
        bail!("{} already exists: a key you replace can't sign updates people will trust", file.display());
    }
    let mut seed = [0u8; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
    let key = SigningKey::from_bytes(&seed);
    if let Some(d) = file.parent() {
        fs::create_dir_all(d).with_context(|| format!("can't create {}: is it the right folder, and yours to write?", d.display()))?;
    }
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::io::Write;
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file)
            .with_context(|| format!("can't write {}: is it the right folder, and yours to write?", file.display()))?;
        writeln!(f, "{}", hex::encode(seed))?;
    }
    let public = hex::encode(key.verifying_key().to_bytes());
    fs::write(file.with_extension("pub"), format!("{public}\n"))?;
    Ok(public)
}

/// The signing key from a key file, or from env PHPXE_SIGNING_KEY when `source` is "env".
pub fn load(source: &str) -> Result<SigningKey> {
    let text = if source == "env" {
        std::env::var(ENV).with_context(|| format!("{ENV} isn't set"))?
    } else {
        let path = crate::package::expand_home(source);
        fs::read_to_string(&path).with_context(|| format!("can't read the signing key {path}"))?
    };
    Ok(SigningKey::from_bytes(&from_hex::<32>(&text, "the signing key")?))
}

pub fn public_of(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().to_bytes())
}

/// Signs `file` into `<file>.sig`, with these endorsements of the key. Returns the .sig path.
pub fn sign(file: &Path, key: &SigningKey, endorsements: &[String]) -> Result<PathBuf> {
    let sha = sha256_file(file)?;
    let sig = key.sign(message(&sha).as_bytes());
    let out = sig_path(file);
    let mut text = format!("{HEADER}\nkey {}\nsha256 {sha}\nsig {}\n", public_of(key), hex::encode(sig.to_bytes()));
    for e in endorsements {
        text += e;
        text += "\n";
    }
    fs::write(&out, text)?;
    Ok(out)
}

pub fn sig_path(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

/// Checks `file` against its .sig and the expected public key (hex): signed by that key, or by a key that one
/// endorsed, and unchanged. Returns the key that signed it.
pub fn verify(file: &Path, sig_file: &Path, public: &str) -> Result<String> {
    let text = fs::read_to_string(sig_file).with_context(|| format!("can't read {}", sig_file.display()))?;
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        bail!("{} isn't a phpxe-desktop signature", sig_file.display());
    }
    let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{name} ")).map(str::to_string));
    let sig_hex = field("sig").context("the signature has no sig line")?;
    let sha = sha256_file(file)?;
    if field("sha256").as_deref() != Some(sha.as_str()) {
        bail!("{} has changed since it was signed", file.display());
    }
    let public = public.trim().to_lowercase();
    let signer = field("key").context("the signature has no key line")?.to_lowercase();
    if signer != public {
        let endorsed = text.lines().filter(|l| l.starts_with("endorsed-by ")).any(|l| check_endorsement(l, &signer).ok().as_deref() == Some(public.as_str()));
        if !endorsed {
            bail!("it's signed by {signer}, which isn't that key and isn't endorsed by it");
        }
    }
    let key = VerifyingKey::from_bytes(&from_hex::<32>(&signer, "the public key")?).context("that isn't an Ed25519 public key")?;
    let sig = Signature::from_bytes(&from_hex::<64>(&sig_hex, "the signature")?);
    key.verify(message(&sha).as_bytes(), &sig).map_err(|_| anyhow::anyhow!("the signature isn't valid"))?;
    Ok(signer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify() {
        let dir = std::env::temp_dir().join(format!("phpxe-sign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("k.key");
        let public = new_key(&key_file).unwrap();
        assert!(new_key(&key_file).is_err(), "never over a key");
        assert_eq!(fs::read_to_string(dir.join("k.pub")).unwrap().trim(), public);
        let key = load(key_file.to_str().unwrap()).unwrap();
        assert_eq!(public_of(&key), public);
        let file = dir.join("app");
        fs::write(&file, b"an app").unwrap();
        let sig = sign(&file, &key, &[]).unwrap();
        verify(&file, &sig, &public).unwrap();
        let other = new_key(&dir.join("other.key")).unwrap();
        assert!(verify(&file, &sig, &other).is_err(), "another key");
        fs::write(&file, b"an app, changed").unwrap();
        assert!(verify(&file, &sig, &public).is_err(), "changed file");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_backup_key_vouches_for_a_new_main_key() {
        let dir = std::env::temp_dir().join(format!("phpxe-endorse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let backup_pub = new_key(&dir.join("backup.key")).unwrap();
        let backup = load(dir.join("backup.key").to_str().unwrap()).unwrap();
        let main_pub = new_key(&dir.join("main.key")).unwrap();
        let main = load(dir.join("main.key").to_str().unwrap()).unwrap();
        let line = endorse(&backup, &main_pub).unwrap();
        assert!(endorse(&backup, &backup_pub).is_err(), "not itself");
        assert_eq!(check_endorsement(&line, &main_pub).unwrap(), backup_pub);
        assert!(check_endorsement(&line, &backup_pub).is_err(), "only for the key it names");
        // Beside the key file, it's carried into every .sig; one for another key is refused.
        fs::write(dir.join("main.key.endorsements"), format!("# from my backup key\n{line}\n")).unwrap();
        let src = dir.join("main.key").to_string_lossy().to_string();
        let found = endorsements_for(&main, &src).unwrap();
        assert_eq!(found, vec![line.clone()]);
        assert!(endorsements_for(&backup, dir.join("x.key").to_str().unwrap()).unwrap().is_empty());
        let file = dir.join("app");
        fs::write(&file, b"an app").unwrap();
        let sig = sign(&file, &main, &found).unwrap();
        assert_eq!(verify(&file, &sig, &main_pub).unwrap(), main_pub);
        assert_eq!(verify(&file, &sig, &backup_pub).unwrap(), main_pub, "accepted for the backup key");
        let stranger = new_key(&dir.join("s.key")).unwrap();
        assert!(verify(&file, &sig, &stranger).is_err());
        fs::write(dir.join("backup.key.endorsements"), &line).unwrap();
        assert!(endorsements_for(&backup, dir.join("backup.key").to_str().unwrap()).is_err(), "an endorsement of another key");
        fs::remove_dir_all(&dir).unwrap();
    }
}
