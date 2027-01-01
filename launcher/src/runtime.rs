//! Which PHP runs an app.
//!
//! - **Bundled**: the app's file carries a runtime folder (`runtime/`): `bin/php`, and for a runtime packed from an
//!   installed PHP its shared libraries (`lib/`), extensions (`ext/`) and `php.ini`. `runtime.json` says what it is.
//! - **System**: the computer's own PHP, named once for every app in a runtime config:
//!   `~/.config/phpxe-desktop/runtimes.json` (this user) over `/etc/phpxe-desktop/runtimes.json` (everyone), or
//!   `$PHPXE_RUNTIMES`. Without one, `php` on the PATH. Each app picks the one that fits its `php` requirements:
//!   the default first, then the newest.

use crate::manifest::PhpConfig;
use crate::version;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A PHP ready to run: the binary, the arguments it always gets, its environment, what it is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Php {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub version: String,
    pub extensions: Vec<String>,
    /// Where it came from, for messages: "bundled", "8.3 (runtimes.json)", "php on the PATH".
    pub source: String,
}

impl Php {
    pub fn command(&self) -> Command {
        let mut c = Command::new(&self.binary);
        c.args(&self.args);
        for (k, v) in &self.env {
            c.env(k, v);
        }
        c
    }

    /// Why this PHP can't run an app that asks for `want` (empty = it can).
    pub fn problems(&self, want: &PhpConfig) -> Vec<String> {
        let mut out = Vec::new();
        if !version::satisfies(&self.version, &want.version) {
            out.push(format!("it needs PHP {}; {} is {}", want.version, self.source, self.version));
        }
        let missing: Vec<&String> = want.extensions.iter().filter(|e| !self.extensions.contains(&e.to_lowercase())).collect();
        if !missing.is_empty() {
            out.push(format!(
                "it needs the PHP extension{} {}, which {} doesn't have",
                if missing.len() > 1 { "s" } else { "" },
                missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
                self.source
            ));
        }
        out
    }
}

// region Bundled

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub version: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// "static" (one self-contained binary) or "packed" (an installed PHP with its libraries).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub target: String,
}

/// The runtime folder inside an unpacked app (or any runtime folder).
pub fn bundled(dir: &Path) -> Result<Php> {
    let info: RuntimeInfo = serde_json::from_str(&fs::read_to_string(dir.join("runtime.json")).context("the bundled PHP has no runtime.json")?)?;
    let binary = [dir.join("bin").join("php"), dir.join("bin").join("php.exe")].into_iter().find(|p| p.exists()).unwrap_or_else(|| dir.join("bin").join(crate::platform::exe_name("php")));
    if !binary.exists() {
        bail!("the bundled PHP is missing ({})", binary.display());
    }
    let mut args = Vec::new();
    let mut env = Vec::new();
    if dir.join("php.ini").exists() {
        args.push("-c".into());
        args.push(dir.join("php.ini").to_string_lossy().into());
        // A packed runtime's ini names extensions by file name: they're in ext/.
        args.push("-d".into());
        args.push(format!("extension_dir={}", dir.join("ext").display()));
        // Only its own ini: never the scan folder the binary was built with (/etc/php/…/conf.d).
        env.push(("PHP_INI_SCAN_DIR".into(), String::new()));
    } else {
        // Never the computer's php.ini: the bundled PHP is exactly what the app was built with.
        args.push("-n".into());
    }
    if dir.join("lib").is_dir() {
        let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        let lib = dir.join("lib").to_string_lossy().to_string();
        env.push(("LD_LIBRARY_PATH".into(), if old.is_empty() { lib } else { format!("{lib}:{old}") }));
    }
    let extensions = info.extensions.iter().map(|e| e.to_lowercase()).collect();
    Ok(Php { binary, args, env, version: info.version, extensions, source: "the bundled PHP".into() })
}

// endregion

// region System

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// The name of the runtime apps get when several fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub runtimes: BTreeMap<String, SystemRuntime>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SystemRuntime {
    /// The php binary: "/usr/bin/php8.3".
    pub php: String,
    /// A php.ini to use instead of the binary's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ini: Option<String>,
    /// More arguments, e.g. ["-d", "memory_limit=1G"].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

pub fn user_config_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop").join("runtimes.json")
}

pub fn system_config_path() -> PathBuf {
    PathBuf::from("/etc/phpxe-desktop/runtimes.json")
}

/// The config files that apply here, most general first.
pub fn config_paths() -> Vec<PathBuf> {
    if let Ok(p) = std::env::var("PHPXE_RUNTIMES") {
        return vec![PathBuf::from(p)];
    }
    vec![system_config_path(), user_config_path()]
}

pub fn read_config(path: &Path) -> Result<RuntimeConfig> {
    if !path.exists() {
        return Ok(RuntimeConfig::default());
    }
    let mut c: RuntimeConfig = serde_json::from_str(&fs::read_to_string(path)?).with_context(|| format!("{} isn't valid", path.display()))?;
    // `runtime add` before 0.5.36 stored the canonical path, which on Windows starts with \\?\ (PHP code reading
    // this file, xe-developer's, can't open that): read as a plain path, written back plain at the next change.
    for r in c.runtimes.values_mut() {
        r.php = crate::platform::plain_path(&r.php);
    }
    Ok(c)
}

pub fn write_config(path: &Path, config: &RuntimeConfig) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, serde_json::to_string_pretty(config)? + "\n").with_context(|| format!("can't write {}", path.display()))
}

/// Every config merged: the user's entries (and default) over the system's.
pub fn merged_config() -> Result<RuntimeConfig> {
    let mut merged = RuntimeConfig::default();
    for path in config_paths() {
        let c = read_config(&path)?;
        merged.runtimes.extend(c.runtimes);
        if c.default.is_some() {
            merged.default = c.default;
        }
    }
    Ok(merged)
}

/// Every PHP the config names (or `php` on the PATH when it names none), each probed.
pub fn system_candidates() -> Result<Vec<(String, Result<Php>)>> {
    let config = merged_config()?;
    let mut out = Vec::new();
    for (name, r) in &config.runtimes {
        let mut args = Vec::new();
        if let Some(ini) = &r.ini {
            args.push("-c".into());
            args.push(ini.clone());
        }
        args.extend(r.args.iter().cloned());
        out.push((name.clone(), probe(Path::new(&r.php), args, vec![], format!("PHP \"{name}\" ({})", r.php))));
    }
    if out.is_empty() {
        match which("php") {
            Some(php) => out.push(("php".into(), probe(&php, vec![], vec![], format!("php on the PATH ({})", php.display())))),
            None => out.push(("php".into(), Err(anyhow::anyhow!("there's no php on the PATH")))),
        }
    }
    if let Some(d) = &config.default {
        out.sort_by_key(|(name, _)| name != d);
    }
    Ok(out)
}

/// The system PHP for an app: the default if it fits, else the newest that fits.
pub fn system_for(want: &PhpConfig) -> Result<Php> {
    let candidates = system_candidates()?;
    let default_name = merged_config()?.default;
    let mut fitting: Vec<&Php> = Vec::new();
    let mut why = Vec::new();
    for (name, php) in &candidates {
        match php {
            Ok(p) => {
                let problems = p.problems(want);
                if problems.is_empty() {
                    if default_name.as_deref() == Some(name.as_str()) {
                        return Ok(p.clone());
                    }
                    fitting.push(p);
                } else {
                    why.extend(problems);
                }
            }
            Err(e) => why.push(format!("{name}: {e}")),
        }
    }
    fitting.sort_by(|a, b| version::compare(&b.version, &a.version));
    if let Some(p) = fitting.first() {
        return Ok((*p).clone());
    }
    bail!(
        "No PHP on this computer can run it: {}.\n\nInstall one (sudo apt install php8.3-cli php8.3-sqlite3 …) and tell phpxe-desktop where it is:\n  phpxe-desktop runtime add /usr/bin/php8.3",
        why.join("; ")
    )
}

/// What a PHP binary is: its version and extensions (cached by the binary's size and time).
pub fn probe(binary: &Path, args: Vec<String>, env: Vec<(String, String)>, source: String) -> Result<Php> {
    let meta = fs::metadata(binary).with_context(|| format!("{} doesn't exist", binary.display()))?;
    let key = format!(
        "{}|{}|{:?}|{}",
        binary.display(),
        meta.len(),
        meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        args.join(" ")
    );
    let cache_file = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop").join("probes.json");
    let mut cache: BTreeMap<String, (String, Vec<String>)> =
        fs::read_to_string(&cache_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let (version, extensions) = match cache.get(&key) {
        Some(hit) => hit.clone(),
        None => {
            let mut c = Command::new(binary);
            c.args(&args).arg("-r").arg("echo json_encode([PHP_VERSION, array_map('strtolower', get_loaded_extensions())]);");
            for (k, v) in &env {
                c.env(k, v);
            }
            let out = c.output().with_context(|| format!("{} doesn't run", binary.display()))?;
            if !out.status.success() {
                bail!("{} doesn't run: {}", binary.display(), String::from_utf8_lossy(&out.stderr).trim());
            }
            let found: (String, Vec<String>) =
                serde_json::from_slice(&out.stdout).with_context(|| format!("{} isn't PHP", binary.display()))?;
            cache.insert(key, found.clone());
            if let Some(dir) = cache_file.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let _ = fs::write(&cache_file, serde_json::to_string(&cache).unwrap_or_default());
            found
        }
    };
    Ok(Php { binary: binary.to_path_buf(), args, env, version, extensions, source })
}

pub fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| p.is_file()))
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements() {
        let php = Php {
            binary: "/usr/bin/php".into(),
            args: vec![],
            env: vec![],
            version: "8.3.6".into(),
            extensions: vec!["pdo_sqlite".into(), "mbstring".into()],
            source: "test".into(),
        };
        let mut want = PhpConfig { version: ">=8.2".into(), extensions: vec!["PDO_SQLite".into()], ..Default::default() };
        assert!(php.problems(&want).is_empty());
        want.version = ">=8.4".into();
        want.extensions.push("gd".into());
        let p = php.problems(&want);
        assert_eq!(p.len(), 2);
        assert!(p[1].contains("gd"));
    }
}
