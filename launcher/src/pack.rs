//! `phpxe-desktop runtime pack`: a portable runtime made from a PHP installed on this computer: the binary, the
//! shared extensions its ini files load (in their order), and every library they need except glibc's own (which every
//! Linux has). It runs on this distribution and newer ones; for older ones use a static runtime.

use crate::runtime::{self, RuntimeInfo};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Libraries every glibc Linux has: never copied (a copied libc breaks more than it fixes).
const SYSTEM_LIBS: &[&str] = &[
    "linux-vdso", "ld-linux", "libc.so", "libm.so", "libpthread.so", "libdl.so", "librt.so", "libresolv.so", "libutil.so",
    "libnsl.so", "libanl.so", "libBrokenLocale.so", "libmvec.so", "libgcc_s.so", "libstdc++.so",
];

/// Extensions never worth carrying into an app.
const SKIP_EXTENSIONS: &[&str] = &["xdebug", "pcov", "blackfire", "tideways", "newrelic"];

pub fn pack(php: &Path, out: &Path) -> Result<RuntimeInfo> {
    let php = fs::canonicalize(php).with_context(|| format!("{} doesn't exist", php.display()))?;
    let probed = runtime::probe(&php, vec![], vec![], php.display().to_string())?;
    let q = |code: &str| -> Result<String> {
        let o = Command::new(&php).arg("-r").arg(code).output()?;
        if !o.status.success() {
            bail!("{} doesn't run: {}", php.display(), String::from_utf8_lossy(&o.stderr));
        }
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    };
    let ext_dir = PathBuf::from(q("echo ini_get('extension_dir');")?.trim());
    let inis = q("echo php_ini_loaded_file() ?: '', \"\\n\", str_replace(',', \"\\n\", php_ini_scanned_files() ?: '');")?;

    fs::create_dir_all(out.join("bin"))?;
    fs::create_dir_all(out.join("ext"))?;
    fs::create_dir_all(out.join("lib"))?;
    let bin = out.join("bin/php");
    fs::copy(&php, &bin)?;

    // The extensions, in the order the ini files load them.
    let mut ini = String::from("; Made by phpxe-desktop runtime pack from ");
    ini += &format!("{} {}\n", php.display(), probed.version);
    let mut seen = BTreeSet::new();
    let mut objects = vec![bin.clone()];
    for file in inis.lines().map(str::trim).filter(|l| !l.is_empty()) {
        for line in fs::read_to_string(file).unwrap_or_default().lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once('=') else { continue };
            let key = key.trim();
            if key != "extension" && key != "zend_extension" {
                continue;
            }
            let value = value.trim().trim_matches('"').trim_matches('\'');
            let file_name = Path::new(value).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            let name = file_name.trim_end_matches(".so").to_string();
            if name.is_empty() || SKIP_EXTENSIONS.contains(&name.as_str()) || !seen.insert(name.clone()) {
                continue;
            }
            let src = if Path::new(value).is_absolute() { PathBuf::from(value) } else { ext_dir.join(format!("{name}.so")) };
            if !src.exists() {
                continue;
            }
            let to = out.join("ext").join(format!("{name}.so"));
            fs::copy(&src, &to)?;
            objects.push(to);
            ini += &format!("{key}={name}\n");
        }
    }
    fs::write(out.join("php.ini"), ini)?;

    // The libraries they need.
    let mut libs = BTreeSet::new();
    for o in &objects {
        let ldd = Command::new("ldd").arg(o).output().context("can't run ldd")?;
        for line in String::from_utf8_lossy(&ldd.stdout).lines() {
            let Some((name, rest)) = line.trim().split_once(" => ") else { continue };
            if SYSTEM_LIBS.iter().any(|s| name.starts_with(s)) {
                continue;
            }
            if let Some(path) = rest.split(" (").next().map(str::trim).filter(|p| p.starts_with('/')) {
                libs.insert((name.to_string(), PathBuf::from(path)));
            }
        }
    }
    for (name, path) in &libs {
        fs::copy(path, out.join("lib").join(name)).with_context(|| format!("can't copy {}", path.display()))?;
    }

    // What it turned out to be, from the packed runtime itself.
    fs::write(out.join("runtime.json"), "{\"version\": \"0\"}")?;
    let packed = runtime::bundled(out)?;
    let o = packed
        .command()
        .arg("-r")
        .arg("echo json_encode([PHP_VERSION, array_map('strtolower', get_loaded_extensions())]);")
        .output()?;
    if !o.status.success() {
        bail!("the packed PHP doesn't run: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    let (version, extensions): (String, Vec<String>) = serde_json::from_slice(&o.stdout).context("the packed PHP doesn't answer")?;
    let lost: Vec<&String> = probed.extensions.iter().filter(|e| !extensions.contains(e) && !SKIP_EXTENSIONS.contains(&e.as_str())).collect();
    if !lost.is_empty() {
        eprintln!("Note: these extensions didn't come along: {}", lost.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
    }
    let info = RuntimeInfo { version, extensions, kind: "packed".into(), target: target() };
    fs::write(out.join("runtime.json"), serde_json::to_string_pretty(&info)? + "\n")?;
    Ok(info)
}

pub fn target() -> String {
    format!("{}-linux-gnu", std::env::consts::ARCH)
}
