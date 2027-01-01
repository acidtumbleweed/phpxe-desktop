//! `phpxe-desktop build`: an app folder → one executable file (this launcher + a zip of the app, and of PHP when
//! it's bundled).

use crate::manifest::Manifest;
use crate::payload;
use crate::runtime::{self, RuntimeInfo};
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::write::SimpleFileOptions;

/// Never packaged.
pub const ALWAYS_EXCLUDED: &[&str] = &[".git/", ".phpxe-desktop/", "dist/", "node_modules/", "*.partial", ".DS_Store", ".idea/", ".vscode/"];

pub struct BuildOptions {
    pub mode: Option<String>,
    pub runtime: Option<String>,
    pub out: Option<PathBuf>,
    pub skip_before: bool,
    /// none | strip | pack (else the manifest's build.protect, else none).
    pub protect: Option<String>,
    /// The system the app is for (`fetch::TARGETS`; none = this one): another system's build takes its launcher from
    /// phpxe-desktop's release of this version and a runtime made for it.
    pub target: Option<String>,
}

pub struct Built {
    pub file: PathBuf,
    pub size: u64,
    pub files: usize,
    pub runtime: Option<RuntimeInfo>,
    pub mode: String,
    pub protect: String,
    /// The system it runs on ("x86_64-linux", "x86_64-windows").
    pub target: String,
}

pub fn build(dir: &Path, opts: &BuildOptions) -> Result<Built> {
    let m = Manifest::load(dir)?;
    let mode = opts.mode.clone().unwrap_or_else(|| m.build.mode.clone());
    if !matches!(mode.as_str(), "bundled" | "fetched" | "system" | "script") {
        bail!("--mode is bundled, fetched, system or script");
    }
    if mode == "fetched" && m.is_console() {
        bail!("--mode fetched is for window apps (a console app: bundled, system or script)");
    }
    if mode == "script" && !m.is_console() {
        bail!("--mode script is for console apps (\"kind\": \"console\")");
    }
    let here = crate::fetch::target();
    let target = opts.target.clone().unwrap_or_else(|| here.clone());
    if !crate::fetch::TARGETS.contains(&target.as_str()) {
        bail!("--target is one of {} (not \"{target}\")", crate::fetch::TARGETS.join(", "));
    }
    // Another system's build: its launcher is a release file, so the console launcher can make window apps for it.
    let cross = target != here;
    if !m.is_console() && !cfg!(feature = "gui") && !cross {
        bail!("{} is a window app: build it with the full phpxe-desktop (this is the console launcher)", m.name);
    }
    let protect = opts.protect.clone().or(m.build.protect.clone()).unwrap_or_else(|| "none".into());
    if !PROTECT.contains(&protect.as_str()) {
        bail!("protect is one of {} (not \"{protect}\")", PROTECT.join(", "));
    }
    if !opts.skip_before && !m.build.before.is_empty() {
        // The commands get a PHP that runs here on their PATH (the one `phpxe-desktop run` would use), when there is one.
        let php_dir = crate::runtime::system_for(&m.php).ok().and_then(|p| p.binary.parent().map(Path::to_path_buf));
        for cmd in &m.build.before {
            eprintln!("> {cmd}");
            let status = crate::platform::project_command(cmd, dir, php_dir.as_deref()).status().with_context(|| format!("can't run {cmd}"))?;
            if !status.success() {
                bail!("\"{cmd}\" failed ({status})");
            }
        }
    }
    if !dir.join(&m.entry).is_file() {
        bail!("the app's entry {} doesn't exist", m.entry);
    }

    // The PHP to bundle, checked against what the app needs before anything is written.
    let rt = if mode == "bundled" {
        let source = opts.runtime.clone().or(m.build.runtime.clone().map(|r| resolve(dir, &r)));
        let (rt_dir, _tmp) = runtime_folder(source.as_deref(), &m, &target)?;
        let php = runtime::bundled(&rt_dir)?;
        let problems = php.problems(&m.php);
        if !problems.is_empty() {
            bail!("the PHP to bundle doesn't fit: {}", problems.join("; "));
        }
        let info: RuntimeInfo = serde_json::from_str(&fs::read_to_string(rt_dir.join("runtime.json"))?)?;
        Some((rt_dir, info, _tmp))
    } else {
        None
    };
    // Fetched: the runtime the app is built with (the newest in the runtimes index that fits, or --runtime <name>),
    // downloaded now (checked, and used to protect the code) and pinned in fetch.json, not carried. For another
    // system it's only pinned: the index says what it holds, and it couldn't run here.
    let pin: Option<(crate::fetch::Entry, Option<PathBuf>)> = if mode == "fetched" {
        let entry = crate::fetch::choose(&crate::fetch::index()?, &m.php, opts.runtime.as_deref().or(m.build.runtime.as_deref()), &target)?;
        if cross {
            Some((entry, None))
        } else {
            let rt_dir = crate::fetch::download(&entry)?;
            let problems = runtime::bundled(&rt_dir)?.problems(&m.php);
            if !problems.is_empty() {
                bail!("the runtime {} doesn't fit: {}", entry.name, problems.join("; "));
            }
            Some((entry, Some(rt_dir)))
        }
    } else {
        None
    };

    let out = match &opts.out {
        Some(o) => o.clone(),
        None => dir.join("dist").join(if target.ends_with("-windows") && mode != "script" { format!("{}.exe", m.command()) } else { m.command() }),
    };
    if let Some(d) = out.parent() {
        fs::create_dir_all(d)?;
    }
    let mut excludes: Vec<String> = ALWAYS_EXCLUDED.iter().map(|s| s.to_string()).collect();
    excludes.extend(m.build.exclude.iter().cloned());
    let out_abs = fs::canonicalize(out.parent().unwrap_or(dir)).unwrap_or_default().join(out.file_name().unwrap_or_default());

    let mut files = Vec::new();
    walk(dir, dir, &excludes, &mut files)?;
    files.retain(|f| fs::canonicalize(f).ok().as_ref() != Some(&out_abs));
    let count = files.len();

    // Protected builds package a staged copy: stripped, and/or packed into app.phar.
    let staged;
    let (src_dir, files) = if protect == "none" {
        (dir.to_path_buf(), files)
    } else {
        // The PHP that strips or packs the code: the one going in (it runs here), else this computer's.
        let php = match (&rt, &pin) {
            (Some((rt_dir, _, _)), _) if !cross => runtime::bundled(rt_dir)?,
            (None, Some((_, Some(rt_dir)))) => runtime::bundled(rt_dir)?,
            _ => runtime::system_for(&m.php).context("protecting the code needs PHP (with phar for pack)")?,
        };
        staged = TempDir::new("protect")?;
        protect_code(dir, &files, &staged.0, &m, &php, &protect)?;
        let mut staged_files = Vec::new();
        walk(&staged.0, &staged.0, &[], &mut staged_files)?;
        (staged.0.clone(), staged_files)
    };

    let mut zip_bytes = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut zip_bytes);
        // A script's zip is read by its PHP bootstrap without the zip extension: stored, not deflated.
        let stored = mode == "script";
        for f in files {
            let rel = f.strip_prefix(&src_dir)?.to_string_lossy().replace('\\', "/");
            add_file(&mut z, &f, &format!("app/{rel}"), stored)?;
        }
        if let Some((rt_dir, _, _)) = &rt {
            let mut files = Vec::new();
            walk(rt_dir, rt_dir, &[], &mut files)?;
            for f in files {
                let rel = f.strip_prefix(rt_dir)?.to_string_lossy().replace('\\', "/");
                add_file(&mut z, &f, &format!("runtime/{rel}"), false)?;
            }
        }
        if let Some((entry, _)) = &pin {
            z.start_file(crate::fetch::PIN_FILE, SimpleFileOptions::default())?;
            z.write_all(serde_json::to_string_pretty(entry)?.as_bytes())?;
        }
        z.finish()?;
    }
    let launcher = if mode == "script" {
        SCRIPT_PHP.as_bytes().to_vec()
    } else if cross {
        release_launcher(m.is_console(), &target)?
    } else if m.is_console() && cfg!(feature = "gui") {
        console_launcher()?
    } else {
        payload::launcher_bytes(&std::env::current_exe()?)?
    };
    payload::write(&out, &launcher, zip_bytes.get_ref())?;
    Ok(Built { size: fs::metadata(&out)?.len(), file: out, files: count, runtime: rt.map(|(_, i, _)| i).or_else(|| pin.map(|(e, _)| RuntimeInfo { version: e.php, extensions: e.extensions, kind: e.kind, target: e.target })), mode, protect, target })
}

/// The front of a script build (build.mode "script"): PHP that unpacks and runs the zip after it.
const SCRIPT_PHP: &str = include_str!("../assets/script.php");

/// The release file of a launcher for a system: phpxe-desktop-linux-x86_64, phpxe-desktop-console-windows-x86_64.exe
/// (`platform::release_asset` = this system's).
pub fn asset_for(console: bool, target: &str) -> String {
    let (arch, os) = target.rsplit_once('-').unwrap_or((target, ""));
    format!("phpxe-desktop{}-{os}-{arch}{}", if console { "-console" } else { "" }, if os == "windows" { ".exe" } else { "" })
}

/// A launcher of this same version from phpxe-desktop's release, for a system: the file of that name in
/// $PHPXE_LAUNCHERS when that folder has it, else downloaded once (checked against its .sha256) into
/// ~/.cache/phpxe-desktop/launchers/<asset>-<version>.
fn release_launcher_file(console: bool, target: &str) -> Result<PathBuf> {
    let version = env!("CARGO_PKG_VERSION");
    let asset = asset_for(console, target);
    if let Some(dir) = std::env::var_os("PHPXE_LAUNCHERS") {
        let p = PathBuf::from(dir).join(&asset);
        if p.is_file() {
            return Ok(p);
        }
    }
    let cache = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop").join("launchers");
    let path = cache.join(format!("{asset}-{version}"));
    if !path.is_file() {
        let tmp = TempDir::new("launcher")?;
        eprintln!("Downloading {asset} (phpxe-desktop v{version}'s launcher for {target})");
        let tag = format!("v{version}");
        let file = crate::setup::download(Some(&tag), &asset, &tmp.0)
            .with_context(|| format!("a build for {target} needs phpxe-desktop v{version}'s launcher {asset} (from its release, or a folder named in PHPXE_LAUNCHERS)"))?;
        crate::setup::verify(Some(&tag), &file)?;
        fs::create_dir_all(&cache)?;
        let part = cache.join(format!(".{}.partial", std::process::id()));
        fs::copy(&file, &part)?;
        fs::rename(&part, &path)?;
    }
    Ok(path)
}

/// The launcher of an app built for another system (never run here: checked by its .sha256 alone).
fn release_launcher(console: bool, target: &str) -> Result<Vec<u8>> {
    payload::launcher_bytes(&release_launcher_file(console, target)?)
}

/// The launcher a console app gets (no GTK/WebKit: it runs where no desktop is installed): this program when it is
/// one, else $PHPXE_CONSOLE_LAUNCHER, else the one of this same version from phpxe-desktop's release
/// (`release_launcher_file`). It must say it's this version.
fn console_launcher() -> Result<Vec<u8>> {
    let version = env!("CARGO_PKG_VERSION");
    let path = match std::env::var_os("PHPXE_CONSOLE_LAUNCHER") {
        Some(p) => PathBuf::from(p),
        None => release_launcher_file(true, &crate::fetch::target()).context("console apps need phpxe-desktop's console launcher (or set PHPXE_CONSOLE_LAUNCHER to one)")?,
    };
    let _ = crate::platform::make_executable(&path);
    let out = Command::new(&path).arg("version").output().with_context(|| format!("can't run the console launcher {}", path.display()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    if !said.starts_with(&format!("phpxe-desktop {version} (console")) {
        bail!("{} isn't phpxe-desktop {version}'s console launcher (it says: {})", path.display(), said.trim());
    }
    payload::launcher_bytes(&path)
}

/// The ways a build can carry the app's code (manifest build.protect, --protect).
pub const PROTECT: &[&str] = &["none", "strip", "pack"];

const PROTECT_PHP: &str = include_str!("../assets/protect.php");

/// Copies the app's files into `to`, then strips their PHP and (pack) moves them into app.phar with the app's own PHP.
/// The manifest and the icon stay files (the launcher reads them); a packed manifest asks for phar (and zlib).
fn protect_code(dir: &Path, files: &[PathBuf], to: &Path, m: &Manifest, php: &runtime::Php, protect: &str) -> Result<()> {
    for f in files {
        let dest = to.join(f.strip_prefix(dir)?);
        if let Some(d) = dest.parent() {
            fs::create_dir_all(d)?;
        }
        fs::copy(f, &dest).with_context(|| format!("can't copy {}", f.display()))?;
    }
    let script = to.with_extension("protect.php");
    fs::write(&script, PROTECT_PHP)?;
    let mut keep = vec![crate::manifest::FILE.to_string()];
    if let Some(icon) = &m.window.icon {
        keep.push(icon.trim_start_matches("./").to_string());
    }
    let phar = if protect == "pack" { to.join(crate::manifest::PACKED).to_string_lossy().to_string() } else { String::new() };
    let out = php
        .command()
        .arg("-d")
        .arg("phar.readonly=0")
        .arg(&script)
        .arg(to)
        .arg(if protect == "none" { "0" } else { "1" })
        .arg(&phar)
        .args(&keep)
        .output()
        .context("can't run PHP to protect the code")?;
    let _ = fs::remove_file(&script);
    if !out.status.success() {
        bail!("protecting the code failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).context("protecting the code gave no report")?;
    if protect == "pack" {
        // The phar needs these wherever the app runs: checked like any other extension the app asks for.
        let path = to.join(crate::manifest::FILE);
        let mut json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        let mut need = vec!["phar"];
        if report["compressed"].as_bool() == Some(true) {
            need.push("zlib");
        }
        let php_cfg = json.as_object_mut().context("phpxe-desktop.json isn't an object")?.entry("php").or_insert(serde_json::json!({}));
        let exts = php_cfg.as_object_mut().context("\"php\" isn't an object")?.entry("extensions").or_insert(serde_json::json!([]));
        if let Some(list) = exts.as_array_mut() {
            for e in need {
                if !list.iter().any(|x| x.as_str().map(|s| s.eq_ignore_ascii_case(e)).unwrap_or(false)) {
                    list.push(serde_json::Value::String(e.into()));
                }
            }
        }
        fs::write(&path, serde_json::to_string_pretty(&json)?)?;
        // The packed PHP must load with the PHP the app will get (checked again at launch).
        if let Some(problem) = php.problems(&crate::manifest::Manifest::parse(&fs::read_to_string(&path)?)?.php).first() {
            bail!("the packed app can't run with this PHP: {problem}");
        }
    }
    eprintln!("Protected ({protect}): {}", report);
    Ok(())
}

fn resolve(dir: &Path, p: &str) -> String {
    if p.starts_with('/') || p.starts_with("~") || !dir.join(p).exists() { p.to_string() } else { dir.join(p).to_string_lossy().to_string() }
}

fn add_file<W: Write + io::Seek>(z: &mut zip::ZipWriter<W>, path: &Path, name: &str, stored: bool) -> Result<()> {
    let meta = fs::metadata(path)?;
    let opts = SimpleFileOptions::default()
        .compression_method(if stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated })
        .unix_permissions(crate::platform::file_mode(&meta))
        .large_file(meta.len() > 0xFFFF_0000);
    z.start_file(name, opts)?;
    io::copy(&mut File::open(path)?, z)?;
    Ok(())
}

/// Every file under `dir` (following no symlinked folders out of it), minus the excluded ones.
pub fn walk(root: &Path, dir: &Path, excludes: &[String], out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir).with_context(|| format!("can't read {}", dir.display()))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        let rel = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
        let meta = fs::metadata(&path);
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        if excluded(&rel, is_dir, excludes) {
            continue;
        }
        if is_dir {
            if e.file_type()?.is_symlink() {
                // A linked folder (e.g. a path repository in vendor/): its files, by their place here.
                walk_linked(root, &path, &fs::canonicalize(&path)?, excludes, out)?;
            } else {
                walk(root, &path, excludes, out)?;
            }
        } else if meta.is_ok() {
            out.push(path);
        }
    }
    Ok(())
}

fn walk_linked(root: &Path, at: &Path, real: &Path, excludes: &[String], out: &mut Vec<PathBuf>) -> Result<()> {
    let mut found = Vec::new();
    // A linked package (a composer path repository) brings its files, not its own dependencies or history:
    // the app's autoloader never reads a package's own vendor/.
    // What it leaves out of git and of its published archives is left out here too.
    let mut skip: Vec<String> = [".git/", "/vendor/", "/node_modules/"].iter().map(|s| s.to_string()).collect();
    for line in fs::read_to_string(real.join(".gitignore")).unwrap_or_default().lines() {
        let l = line.trim();
        if !l.is_empty() && !l.starts_with('#') && !l.starts_with('!') {
            skip.push(l.to_string());
        }
    }
    if let Ok(c) = fs::read_to_string(real.join("composer.json")).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str::<serde_json::Value>(&t)?)) {
        for e in c["archive"]["exclude"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            if !e.starts_with('!') {
                skip.push(e.to_string());
            }
        }
    }
    walk(real, real, &skip, &mut found)?;
    for f in found {
        let rel = f.strip_prefix(real)?;
        let place = at.join(rel);
        let r = place.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
        if !excluded(&r, false, excludes) {
            out.push(place);
        }
    }
    Ok(())
}

/// gitignore-like: "tests/" a folder anywhere (or "a/tests/" from the root), "*.md" a name anywhere,
/// "storage/**" or "docs/*.pdf" a path from the root.
pub fn excluded(rel: &str, is_dir: bool, patterns: &[String]) -> bool {
    patterns.iter().any(|p| {
        let p = p.trim().trim_start_matches("./");
        if p.is_empty() || p.starts_with('#') {
            return false;
        }
        let (p, dir_only) = match p.strip_suffix('/') {
            Some(d) => (d, true),
            None => (p, false),
        };
        let anchored = p.contains('/');
        let p = p.trim_start_matches('/');
        let parts: Vec<&str> = rel.split('/').collect();
        // Any folder on the way counts too: "tests/" excludes "tests/a/b.php".
        for i in 0..parts.len() {
            let last = i == parts.len() - 1;
            let this_is_dir = !last || is_dir;
            if dir_only && !this_is_dir {
                continue;
            }
            let hit = if anchored { glob(p, &parts[..=i].join("/")) } else { glob(p, parts[i]) };
            if hit {
                return true;
            }
        }
        false
    })
}

/// `*` = anything but "/", `**` = anything, `?` = one character.
pub fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                let rest = if p.get(2) == Some(&b'/') { &p[3..] } else { &p[2..] };
                (0..=t.len()).any(|i| go(rest, &t[i..])) || go(&p[2..], t)
            }
            Some(b'*') => (0..=t.len()).take_while(|&i| i == 0 || t[i - 1] != b'/').any(|i| go(&p[1..], &t[i..])),
            Some(b'?') => !t.is_empty() && t[0] != b'/' && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(pattern.as_bytes(), text.as_bytes())
}

// region Runtimes to bundle

/// Where `runtime pack` and `runtime import` keep runtimes for bundling.
pub fn store() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop").join("runtimes")
}

/// The runtimes in the store: (name, folder, info).
pub fn stored() -> Vec<(String, PathBuf, RuntimeInfo)> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(store()) {
        for e in entries.flatten() {
            let p = e.path();
            if let Ok(info) = fs::read_to_string(p.join("runtime.json")).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str::<RuntimeInfo>(&t)?)) {
                out.push((e.file_name().to_string_lossy().to_string(), p, info));
            }
        }
    }
    out.sort_by(|a, b| crate::version::compare(&b.2.version, &a.2.version).then(a.2.kind.cmp(&b.2.kind)));
    out
}

/// A runtime folder from a source: a folder with runtime.json, a .tar.gz of one, a php binary (packed on the spot),
/// a name in the store, or (none given) the newest runtime in the store that fits. It must be made for `target`
/// (`fetch::TARGETS`: this machine, or the system the app is built for). The second value keeps a temporary folder
/// alive.
pub fn runtime_folder(source: Option<&str>, m: &Manifest, target: &str) -> Result<(PathBuf, Option<TempDir>)> {
    let here = target == crate::fetch::target();
    let for_target = |dir: &Path| -> Result<()> {
        let info: RuntimeInfo = serde_json::from_str(&fs::read_to_string(dir.join("runtime.json"))?).context("runtime.json can't be read")?;
        if !crate::fetch::target_fits(&info.target, target) {
            bail!("the runtime {} is for {}, the build is for {target}", dir.display(), if info.target.is_empty() { "this computer" } else { &info.target });
        }
        Ok(())
    };
    let Some(src) = source else {
        let all = stored();
        for (_, dir, info) in &all {
            let fits = crate::fetch::target_fits(&info.target, target)
                && crate::version::satisfies(&info.version, &m.php.version)
                && m.php.extensions.iter().all(|e| info.extensions.contains(&e.to_lowercase()));
            if fits {
                return Ok((dir.clone(), None));
            }
        }
        let fit = if all.is_empty() { String::new() } else { format!(" that fits ({} {})", if m.php.version.is_empty() { "any PHP" } else { &m.php.version }, m.php.extensions.join(" ")) };
        if !here {
            bail!("There's no PHP for {target} to bundle{fit}. Get a static one from the runtimes index:\n  phpxe-desktop runtime fetch --target {target}");
        }
        bail!(
            "There's no PHP to bundle{fit}. Make one from this computer's PHP:\n  phpxe-desktop runtime pack /usr/bin/php\nor import a static one:\n  phpxe-desktop runtime import php-8.3-static-linux-x86_64.tar.gz\n(or build with --mode system)"
        );
    };
    let src = expand_home(src);
    let path = Path::new(&src);
    if path.is_dir() {
        if !path.join("runtime.json").exists() {
            bail!("{} isn't a runtime folder (no runtime.json)", path.display());
        }
        for_target(path)?;
        return Ok((path.to_path_buf(), None));
    }
    if src.ends_with(".tar.gz") || src.ends_with(".tgz") {
        let tmp = TempDir::new("runtime")?;
        untar(path, &tmp.0)?;
        let dir = runtime_root(&tmp.0)?;
        for_target(&dir)?;
        return Ok((dir, Some(tmp)));
    }
    if path.is_file() {
        if !here {
            bail!("{} is a PHP of this computer: a build for {target} takes a runtime made for it (phpxe-desktop runtime fetch --target {target})", path.display());
        }
        let tmp = TempDir::new("runtime")?;
        crate::pack::pack(path, &tmp.0)?;
        return Ok((tmp.0.clone(), Some(tmp)));
    }
    if let Some((_, dir, _)) = stored().into_iter().find(|(n, _, _)| *n == src) {
        for_target(&dir)?;
        return Ok((dir, None));
    }
    bail!("there's no runtime \"{src}\" (a folder, a .tar.gz, a php binary or a name from `phpxe-desktop runtime list`)")
}

pub fn untar(file: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    let status = Command::new("tar").arg("-xzf").arg(file).arg("-C").arg(to).arg("--no-same-owner").status().context("can't run tar")?;
    if !status.success() {
        bail!("{} can't be unpacked", file.display());
    }
    Ok(())
}

/// The folder holding runtime.json: the root itself or its only folder.
pub fn runtime_root(dir: &Path) -> Result<PathBuf> {
    if dir.join("runtime.json").exists() {
        return Ok(dir.to_path_buf());
    }
    let subs: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|e| e.path()).filter(|p| p.join("runtime.json").exists()).collect();
    match subs.as_slice() {
        [one] => Ok(one.clone()),
        _ => bail!("that isn't a phpxe-desktop runtime (no runtime.json)"),
    }
}

pub fn expand_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map(|h| h.join(rest).to_string_lossy().to_string()).unwrap_or_else(|| p.to_string()),
        None => p.to_string(),
    }
}

/// A temporary folder, removed when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(what: &str) -> Result<TempDir> {
        let p = std::env::temp_dir().join(format!("phpxe-desktop-{what}-{}-{}", std::process::id(), crate::server::token()[..8].to_string()));
        fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_assets_follow_the_target() {
        assert_eq!(asset_for(false, "x86_64-windows"), "phpxe-desktop-windows-x86_64.exe");
        assert_eq!(asset_for(true, "aarch64-linux"), "phpxe-desktop-console-linux-aarch64");
        assert_eq!(asset_for(true, &crate::fetch::target()), crate::platform::release_asset(true), "this system's = the platform's name");
        assert_eq!(asset_for(false, &crate::fetch::target()), crate::platform::release_asset(false));
    }

    #[test]
    fn excludes() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(excluded("tests/a.php", false, &p(&["tests/"])));
        assert!(excluded("vendor/x/tests", true, &p(&["tests/"])));
        assert!(!excluded("tests", false, &p(&["tests/"])), "a file named tests isn't the folder");
        assert!(excluded("README.md", false, &p(&["*.md"])));
        assert!(excluded("docs/x/README.md", false, &p(&["*.md"])));
        assert!(excluded("storage/a/b.db", false, &p(&["storage/**"])));
        assert!(!excluded("src/storage/b.db", false, &p(&["storage/**"])));
        assert!(excluded("docs/a.pdf", false, &p(&["docs/*.pdf"])));
        assert!(!excluded("docs/x/a.pdf", false, &p(&["docs/*.pdf"])));
        assert!(excluded("a/b/c.log", false, &p(&["**/*.log"])));
        assert!(excluded("c.log", false, &p(&["**/*.log"])));
        assert!(excluded("vendor/x", false, &p(&["/vendor/"])));
        assert!(!excluded("src/vendor/x", false, &p(&["/vendor/"])));
        assert!(excluded(".git", true, &p(ALWAYS_EXCLUDED.iter().map(|s| *s).collect::<Vec<_>>().as_slice())));
    }
}
