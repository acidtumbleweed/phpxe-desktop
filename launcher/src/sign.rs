//! Signed builds: Ed25519 over a file's SHA-256, in a `<file>.sig` beside it. Whoever installs the file (xe-market,
//! a script) checks it against the publisher's public key, so a changed or swapped download is refused.
//!
//!   <file>.sig:  phpxe-desktop signature v1
//!                key <public key, hex>
//!                sha256 <the file's sha256, hex>
//!                sig <Ed25519 signature of "phpxe-desktop signature v1\n<sha256>\n", hex>
//!
//! A signing key is a file holding the 32-byte secret seed in hex (0600), or env PHPXE_SIGNING_KEY (for CI).

use anyhow::{Context, Result, bail};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const HEADER: &str = "phpxe-desktop signature v1";
pub const ENV: &str = "PHPXE_SIGNING_KEY";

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
        fs::create_dir_all(d)?;
    }
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::io::Write;
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file)?;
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

/// Signs `file` into `<file>.sig`. Returns the .sig path.
pub fn sign(file: &Path, key: &SigningKey) -> Result<PathBuf> {
    let sha = sha256_file(file)?;
    let sig = key.sign(message(&sha).as_bytes());
    let out = sig_path(file);
    fs::write(&out, format!("{HEADER}\nkey {}\nsha256 {sha}\nsig {}\n", public_of(key), hex::encode(sig.to_bytes())))?;
    Ok(out)
}

pub fn sig_path(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

/// Checks `file` against its .sig and the expected public key (hex). Ok = signed by that key, unchanged.
pub fn verify(file: &Path, sig_file: &Path, public: &str) -> Result<()> {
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
    let key = VerifyingKey::from_bytes(&from_hex::<32>(public, "the public key")?).context("that isn't an Ed25519 public key")?;
    let sig = Signature::from_bytes(&from_hex::<64>(&sig_hex, "the signature")?);
    key.verify(message(&sha).as_bytes(), &sig).map_err(|_| anyhow::anyhow!("the signature isn't from that key"))?;
    Ok(())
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
        let sig = sign(&file, &key).unwrap();
        verify(&file, &sig, &public).unwrap();
        let other = new_key(&dir.join("other.key")).unwrap();
        assert!(verify(&file, &sig, &other).is_err(), "another key");
        fs::write(&file, b"an app, changed").unwrap();
        assert!(verify(&file, &sig, &public).is_err(), "changed file");
        fs::remove_dir_all(&dir).unwrap();
    }
}
