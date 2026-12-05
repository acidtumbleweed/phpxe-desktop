//! The developer's commands: phpxe-desktop new | run | build | runtime | doctor.

use crate::launch::{self, Launch};
use crate::manifest::{self, Manifest};
use crate::package::{self, BuildOptions};
use crate::runtime::{self, SystemRuntime};
use crate::{app::UserEvent, pack, payload, version};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use tao::event_loop::EventLoopProxy;

pub const HELP: &str = "phpxe-desktop: desktop apps built with phpxe

Making an app
  phpxe-desktop new <folder> [--name \"My App\"] [--id com.example.myapp]
                              A new app from the hello template
  phpxe-desktop run [folder]  Run it while you work on it: reloads when files change,
                              F12 opens the inspector
  phpxe-desktop build [folder] [--mode bundled|system] [--runtime <php>] [-o <file>]
                              The whole app as one executable file (dist/<name>)
  phpxe-desktop inspect <file>  What a built file holds

PHP
  phpxe-desktop runtime list           The PHPs apps can use
  phpxe-desktop runtime add <php> [--name n] [--system]
                                       Name this computer's PHP once, for every app built
                                       with --mode system (--system: for every user)
  phpxe-desktop runtime default <name> The one apps get when several fit
  phpxe-desktop runtime remove <name>
  phpxe-desktop runtime detect         Find the PHPs installed here and add them
  phpxe-desktop runtime pack [php] [--name n]
                                       A PHP to bundle, made from an installed one
  phpxe-desktop runtime import <file.tar.gz|folder> [--name n]
                                       A PHP to bundle, e.g. a static build
  phpxe-desktop runtime fetch [8.3]    Download the static PHP built by this project

  phpxe-desktop doctor [folder]  Is everything in place?
  phpxe-desktop version";

pub fn main(args: Vec<String>) -> Result<()> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["help" | "--help" | "-h", ..] => println!("{HELP}"),
        ["version" | "--version" | "-V", ..] => println!("phpxe-desktop {}", env!("CARGO_PKG_VERSION")),
        ["new", rest @ ..] => new(rest)?,
        ["run", rest @ ..] => run(rest)?,
        ["build", rest @ ..] => build(rest)?,
        ["inspect", file] => inspect(Path::new(file))?,
        ["runtime", rest @ ..] => runtime_cmd(rest)?,
        ["doctor", rest @ ..] => doctor(rest)?,
        [other, ..] => bail!("there's no command \"{other}\"\n\n{HELP}"),
    }
    Ok(())
}

/// Splits `args` into positional values and --options (a flag in `flags` takes no value).
fn parse<'a>(args: &[&'a str], flags: &[&str]) -> Result<(Vec<&'a str>, BTreeMap<String, String>)> {
    let mut pos = Vec::new();
    let mut opts = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        if let Some(name) = a.strip_prefix("--").or_else(|| a.strip_prefix('-').filter(|n| n.len() == 1)) {
            if let Some((k, v)) = name.split_once('=') {
                opts.insert(k.to_string(), v.to_string());
            } else if flags.contains(&name) {
                opts.insert(name.to_string(), "1".into());
            } else {
                let v = args.get(i + 1).with_context(|| format!("--{name} needs a value"))?;
                opts.insert(name.to_string(), v.to_string());
                i += 1;
            }
        } else {
            pos.push(a);
        }
        i += 1;
    }
    Ok((pos, opts))
}

fn app_dir(pos: &[&str]) -> Result<PathBuf> {
    let dir = PathBuf::from(pos.first().copied().unwrap_or("."));
    let dir = fs::canonicalize(&dir).with_context(|| format!("{} doesn't exist", dir.display()))?;
    if !dir.join(manifest::FILE).exists() {
        bail!("{} has no {} (phpxe-desktop new <folder> makes an app)", dir.display(), manifest::FILE);
    }
    Ok(dir)
}

// region new

const TEMPLATE: &[(&str, &str)] = &[
    ("phpxe-desktop.json", include_str!("../../examples/hello/phpxe-desktop.json")),
    ("composer.json", include_str!("../../examples/hello/composer.json")),
    ("phpxe.json", include_str!("../../examples/hello/phpxe.json")),
    (".gitignore", include_str!("../../examples/hello/.gitignore")),
    ("README.md", include_str!("../../examples/hello/README.md")),
    ("components/layout.html", include_str!("../../examples/hello/components/layout.html")),
    ("pages/index.html", include_str!("../../examples/hello/pages/index.html")),
    ("pages/about.html", include_str!("../../examples/hello/pages/about.html")),
    ("public/index.php", include_str!("../../examples/hello/public/index.php")),
    ("public/app.js", include_str!("../../examples/hello/public/app.js")),
    ("public/app.css", include_str!("../../examples/hello/public/app.css")),
];
const TEMPLATE_ICON: &[u8] = include_bytes!("../../examples/hello/icon.png");

fn new(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &[])?;
    let Some(folder) = pos.first() else { bail!("phpxe-desktop new <folder>") };
    let dir = PathBuf::from(folder);
    if dir.exists() && fs::read_dir(&dir)?.next().is_some() {
        bail!("{} isn't empty", dir.display());
    }
    let base = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "app".into());
    let name = opts.get("name").cloned().unwrap_or_else(|| title_case(&base));
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>();
    let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    let id = opts.get("id").cloned().unwrap_or_else(|| format!("com.example.{}", slug.replace('-', "")));
    for (path, text) in TEMPLATE {
        let to = dir.join(path);
        fs::create_dir_all(to.parent().unwrap())?;
        let text = match *path {
            "phpxe-desktop.json" | "README.md" | "pages/index.html" | "components/layout.html" | "pages/about.html" | "public/app.js" => text
                .replace("com.example.hello", &id)
                .replace("\"Hello\"", &serde_json::to_string(&name)?)
                .replace("# Hello", &format!("# {name}"))
                .replace("title=\"Hello\"", &format!("title=\"{}\"", html(&name)))
                .replace("<h1>Hello</h1>", &format!("<h1>{}</h1>", html(&name)))
                .replace("About Hello", &format!("About {}", html(&name)))
                .replace("dist/hello", &format!("dist/{slug}"))
                .replace("phpxe.notify('Hello'", &format!("phpxe.notify({}", serde_json::to_string(&name)?.replace('\'', "\\'"))),
            "composer.json" => text.replace("example/hello", &format!("example/{slug}")),
            _ => text.to_string(),
        };
        fs::write(&to, text)?;
    }
    fs::write(dir.join("icon.png"), TEMPLATE_ICON)?;
    Manifest::load(&dir)?;
    println!("{name} is in {}.\n\nNext:\n  cd {}\n  composer install\n  phpxe-desktop run", dir.display(), dir.display());
    Ok(())
}

fn title_case(s: &str) -> String {
    s.split(['-', '_', ' ']).filter(|w| !w.is_empty()).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" ")
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('{', "&#123;")
}

// endregion

// region run

fn run(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &[])?;
    let dir = app_dir(&pos)?;
    let m = Manifest::load(&dir)?;
    let php = match opts.get("runtime") {
        Some(r) => {
            let (rt, tmp) = package::runtime_folder(Some(r), &m)?;
            std::mem::forget(tmp);
            runtime::bundled(&rt)?
        }
        None => runtime::system_for(&m.php)?,
    };
    // Its build step first, so the first page is current.
    run_dev_commands(&m, &dir);
    let app_args: Vec<String> = pos.iter().skip(1).map(|s| s.to_string()).collect();
    let (m2, dir2) = (m.clone(), dir.clone());
    launch::launch(Launch {
        manifest: m,
        app_dir: dir,
        php,
        dev: true,
        args: app_args,
        hash: String::new(),
        on_start: Some(Box::new(move |proxy| watch(m2, dir2, proxy))),
    })
}

fn run_dev_commands(m: &Manifest, dir: &Path) -> bool {
    for cmd in &m.dev.run {
        eprintln!("> {cmd}");
        match Command::new("sh").arg("-c").arg(cmd).current_dir(dir).status() {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("\"{cmd}\" failed ({s})");
                return false;
            }
            Err(e) => {
                eprintln!("can't run \"{cmd}\": {e}");
                return false;
            }
        }
    }
    true
}

/// Folders never watched by default: dependencies and what the app writes or builds.
const WATCH_IGNORED: &[&str] = &[".git/", "vendor/", "node_modules/", "dist/", "build/", "storage/", "*.sqlite", "*.sqlite-*", "*.db", "*.log", ".phpxe-desktop/"];

fn watch(m: Manifest, dir: PathBuf, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut ignore: Vec<String> = WATCH_IGNORED.iter().map(|s| s.to_string()).collect();
        ignore.extend(m.dev.ignore.iter().cloned());
        let roots: Vec<PathBuf> = if m.dev.watch.is_empty() { vec![dir.clone()] } else { m.dev.watch.iter().map(|w| dir.join(w)).collect() };
        let snapshot = || {
            let mut all = BTreeMap::new();
            for r in &roots {
                let mut files = Vec::new();
                if r.is_dir() {
                    let _ = package::walk(&dir, r, &ignore, &mut files);
                } else if r.exists() {
                    files.push(r.clone());
                }
                for f in files {
                    if let Ok(meta) = fs::metadata(&f) {
                        all.insert(f, (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()));
                    }
                }
            }
            all
        };
        let mut last = snapshot();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = snapshot();
            if now != last {
                // Let a save that writes several files finish.
                std::thread::sleep(Duration::from_millis(150));
                last = snapshot();
                eprintln!("Changed: reloading");
                if run_dev_commands(&m, &dir) && proxy.send_event(UserEvent::Reload).is_err() {
                    return;
                }
            }
        }
    });
}

// endregion

// region build

fn build(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &["skip-before"])?;
    let dir = app_dir(&pos)?;
    let built = package::build(
        &dir,
        &BuildOptions {
            mode: opts.get("mode").cloned(),
            runtime: opts.get("runtime").cloned(),
            out: opts.get("o").or(opts.get("out")).map(PathBuf::from),
            skip_before: opts.contains_key("skip-before"),
        },
    )?;
    let php = match &built.runtime {
        Some(r) => format!("PHP {} ({}) inside", r.version, r.kind),
        None => "uses this computer's PHP (phpxe-desktop runtime list)".into(),
    };
    println!(
        "Built {} ({:.1} MB, {} files, {}).\n\nRun it:      {}\nInstall it:  {} --install",
        built.file.display(),
        built.size as f64 / 1_048_576.0,
        built.files,
        php,
        built.file.display(),
        built.file.display()
    );
    if built.mode == "system" {
        println!("\nIt needs phpxe-desktop's runtime config wherever it runs (or php on the PATH) with PHP {}.", {
            let m = Manifest::load(&dir)?;
            if m.php.version.is_empty() { "of any version".to_string() } else { m.php.version }
        });
    }
    Ok(())
}

fn inspect(file: &Path) -> Result<()> {
    let p = payload::find(file)?.with_context(|| format!("{} isn't a phpxe-desktop app", file.display()))?;
    let m = launch::payload_manifest(&p)?;
    let mut zip = zip::ZipArchive::new(payload::Slice::open(&p)?)?;
    let (mut app_files, mut app_bytes, mut rt_bytes) = (0, 0u64, 0u64);
    let mut rt = None;
    for i in 0..zip.len() {
        let e = zip.by_index(i)?;
        let name = e.name()?.to_string();
        if name.starts_with("runtime/") {
            rt_bytes += e.size();
        } else {
            app_files += 1;
            app_bytes += e.size();
        }
        if name == "runtime/runtime.json" {
            rt = Some(serde_json::from_reader::<_, runtime::RuntimeInfo>(e)?);
        }
    }
    println!("{} {} ({})", m.name, m.version, m.id);
    println!("  app:     {app_files} files, {:.1} MB", app_bytes as f64 / 1_048_576.0);
    match rt {
        Some(r) => println!("  PHP:     {} {} ({}), {:.1} MB, {}", r.version, r.kind, r.target, rt_bytes as f64 / 1_048_576.0, r.extensions.join(" ")),
        None => println!("  PHP:     this computer's ({})", if m.php.version.is_empty() { "any version" } else { &m.php.version }),
    }
    println!("  payload: {} (sha256 {})", p.len, &p.hash[..16]);
    Ok(())
}

// endregion

// region runtime

fn runtime_cmd(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &["system"])?;
    let system = opts.contains_key("system");
    let config_path = if system { runtime::system_config_path() } else { runtime::user_config_path() };
    match pos.as_slice() {
        [] | ["list"] => list_runtimes()?,
        ["add", php] => {
            let p = fs::canonicalize(php).with_context(|| format!("{php} doesn't exist"))?;
            let probed = runtime::probe(&p, vec![], vec![], p.display().to_string())?;
            let name = opts.get("name").cloned().unwrap_or_else(|| format!("php{}", short(&probed.version)));
            let mut c = runtime::read_config(&config_path)?;
            c.runtimes.insert(name.clone(), SystemRuntime { php: p.display().to_string(), ..Default::default() });
            if c.default.is_none() {
                c.default = Some(name.clone());
            }
            runtime::write_config(&config_path, &c)?;
            println!("Added \"{name}\": PHP {} ({}) in {}", probed.version, p.display(), config_path.display());
        }
        ["default", name] => {
            let mut c = runtime::read_config(&config_path)?;
            if !c.runtimes.contains_key(*name) && !runtime::merged_config()?.runtimes.contains_key(*name) {
                bail!("there's no runtime \"{name}\" (phpxe-desktop runtime list)");
            }
            c.default = Some(name.to_string());
            runtime::write_config(&config_path, &c)?;
            println!("Apps get \"{name}\" when it fits.");
        }
        ["remove", name] => {
            let mut c = runtime::read_config(&config_path)?;
            if c.runtimes.remove(*name).is_some() {
                if c.default.as_deref() == Some(*name) {
                    c.default = c.runtimes.keys().next().cloned();
                }
                runtime::write_config(&config_path, &c)?;
                println!("Removed \"{name}\".");
            } else if let Some((_, dir, _)) = package::stored().into_iter().find(|(n, _, _)| n == name) {
                fs::remove_dir_all(&dir)?;
                println!("Removed the bundling runtime \"{name}\".");
            } else {
                bail!("there's no runtime \"{name}\"");
            }
        }
        ["detect"] => {
            let mut c = runtime::read_config(&config_path)?;
            let known: Vec<PathBuf> = c.runtimes.values().filter_map(|r| fs::canonicalize(&r.php).ok()).collect();
            let mut found = 0;
            for dir in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin", "/usr/local/php/bin"] {
                let Ok(entries) = fs::read_dir(dir) else { continue };
                let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                names.sort();
                for p in names {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let is_php = n == "php" || (n.starts_with("php") && n[3..].chars().all(|c| c.is_ascii_digit() || c == '.') && n.len() > 3);
                    let Ok(real) = fs::canonicalize(&p) else { continue };
                    if !is_php || known.contains(&real) || c.runtimes.values().any(|r| fs::canonicalize(&r.php).ok().as_ref() == Some(&real)) {
                        continue;
                    }
                    if let Ok(probed) = runtime::probe(&real, vec![], vec![], real.display().to_string()) {
                        let name = format!("php{}", short(&probed.version));
                        if c.runtimes.contains_key(&name) {
                            continue;
                        }
                        println!("Found PHP {} at {}", probed.version, p.display());
                        c.runtimes.insert(name, SystemRuntime { php: p.display().to_string(), ..Default::default() });
                        found += 1;
                    }
                }
            }
            if c.default.is_none() {
                c.default = c.runtimes.iter().max_by(|a, b| version::compare(&ver_of(a.1), &ver_of(b.1))).map(|(n, _)| n.clone());
            }
            runtime::write_config(&config_path, &c)?;
            println!("{found} added to {}.", config_path.display());
        }
        ["pack", rest @ ..] => {
            let php = match rest.first() {
                Some(p) => PathBuf::from(p),
                None => runtime::which("php").context("there's no php on the PATH: name one (phpxe-desktop runtime pack /usr/bin/php8.3)")?,
            };
            let tmp = package::TempDir::new("pack")?;
            let info = pack::pack(&php, &tmp.0)?;
            let name = opts.get("name").cloned().unwrap_or_else(|| format!("php-{}-packed", info.version));
            let to = package::store().join(&name);
            let _ = fs::remove_dir_all(&to);
            fs::create_dir_all(package::store())?;
            copy_dir(&tmp.0, &to)?;
            println!(
                "Packed PHP {} from {} as \"{name}\" ({:.1} MB, {} extensions) in {}.\nBuilds bundle it when it fits the app (or --runtime {name}).",
                info.version,
                php.display(),
                dir_size(&to) as f64 / 1_048_576.0,
                info.extensions.len(),
                to.display()
            );
        }
        ["fetch", rest @ ..] => {
            let minor = rest.first().copied().unwrap_or(DEFAULT_STATIC);
            let file = format!("php-{minor}-static-linux-{}.tar.gz", std::env::consts::ARCH);
            let url = format!("{RUNTIMES_URL}/{file}");
            let tmp = package::TempDir::new("fetch")?;
            let tar = tmp.0.join(&file);
            eprintln!("Downloading {url}");
            for (u, to) in [(url.clone(), tar.clone()), (format!("{url}.sha256"), tmp.0.join("sum"))] {
                let ok = Command::new("curl").args(["-fL", "--retry", "3", "-o"]).arg(&to).arg(&u).status().context("can't run curl")?.success();
                if !ok {
                    bail!("can't download {u}");
                }
            }
            let want = fs::read_to_string(tmp.0.join("sum"))?.split_whitespace().next().unwrap_or("").to_lowercase();
            use sha2::Digest;
            let got = hex::encode(sha2::Sha256::digest(fs::read(&tar)?));
            if want != got {
                bail!("the download doesn't match its checksum");
            }
            let name = opts.get("name").cloned().unwrap_or_else(|| format!("php-{minor}-static"));
            return runtime_cmd(&["import", tar.to_str().unwrap(), "--name", &name]);
        }
        ["import", source] => {
            let tmp = package::TempDir::new("import")?;
            let src = PathBuf::from(package::expand_home(source));
            let root = if src.is_dir() {
                package::runtime_root(&src)?
            } else {
                package::untar(&src, &tmp.0)?;
                package::runtime_root(&tmp.0)?
            };
            let php = runtime::bundled(&root)?;
            let out = php.command().arg("-r").arg("echo PHP_VERSION;").output()?;
            if !out.status.success() {
                bail!("that PHP doesn't run here: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            let info: runtime::RuntimeInfo = serde_json::from_str(&fs::read_to_string(root.join("runtime.json"))?)?;
            let name = opts.get("name").cloned().unwrap_or_else(|| format!("php-{}-{}", info.version, if info.kind.is_empty() { "imported" } else { &info.kind }));
            let to = package::store().join(&name);
            let _ = fs::remove_dir_all(&to);
            fs::create_dir_all(package::store())?;
            copy_dir(&root, &to)?;
            println!("Imported PHP {} as \"{name}\" in {}.", info.version, to.display());
        }
        _ => bail!("phpxe-desktop runtime list | add <php> | default <name> | remove <name> | detect | pack [php] | import <file> | fetch [8.3]"),
    }
    Ok(())
}

/// Where `runtime fetch` downloads static PHPs from: the release this project's Static PHP workflow publishes.
const RUNTIMES_URL: &str = "https://github.com/acidtumbleweed/phpxe-desktop/releases/download/runtimes";
const DEFAULT_STATIC: &str = "8.3";

fn ver_of(r: &SystemRuntime) -> String {
    runtime::probe(Path::new(&r.php), vec![], vec![], String::new()).map(|p| p.version).unwrap_or_default()
}

fn short(v: &str) -> String {
    v.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn list_runtimes() -> Result<()> {
    let config = runtime::merged_config()?;
    println!("For apps built with --mode system ({}):", runtime::config_paths().iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    for (name, php) in runtime::system_candidates()? {
        let mark = if config.default.as_deref() == Some(name.as_str()) { " (default)" } else { "" };
        match php {
            Ok(p) => println!("  {name:<12} PHP {:<8} {}{mark}  [{}]", p.version, p.binary.display(), p.extensions.join(" ")),
            Err(e) => println!("  {name:<12} doesn't work: {e}"),
        }
    }
    let stored = package::stored();
    println!("\nTo bundle into apps ({}):", package::store().display());
    if stored.is_empty() {
        println!("  none yet: phpxe-desktop runtime pack | import <file>");
    }
    for (name, dir, info) in stored {
        println!("  {name:<24} PHP {:<8} {:<7} {:.1} MB  [{}]", info.version, info.kind, dir_size(&dir) as f64 / 1_048_576.0, info.extensions.join(" "));
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    let mut files = Vec::new();
    package::walk(from, from, &[], &mut files)?;
    for f in files {
        let dest = to.join(f.strip_prefix(from)?);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(&f, &dest)?;
    }
    Ok(())
}

fn dir_size(dir: &Path) -> u64 {
    let mut files = Vec::new();
    let _ = package::walk(dir, dir, &[], &mut files);
    files.iter().filter_map(|f| fs::metadata(f).ok()).map(|m| m.len()).sum()
}

// endregion

// region doctor

fn doctor(args: &[&str]) -> Result<()> {
    let (pos, _) = parse(args, &[])?;
    let ok = |b: bool| if b { "ok " } else { "!! " };
    println!("phpxe-desktop {} ({})", env!("CARGO_PKG_VERSION"), pack::target());
    let webkit = Command::new("sh").arg("-c").arg("ldconfig -p | grep -q libwebkit2gtk-4.1").status().map(|s| s.success()).unwrap_or(false);
    println!("{}WebKitGTK 4.1{}", ok(webkit), if webkit { "" } else { ": sudo apt install libwebkit2gtk-4.1-0" });
    let display = std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok();
    println!("{}a display{}", ok(display), if display { "" } else { " (no DISPLAY or WAYLAND_DISPLAY: windows can't open here)" });
    for p in runtime::config_paths() {
        println!("   runtime config {} {}", p.display(), if p.exists() { "" } else { "(none)" });
    }
    let candidates = runtime::system_candidates()?;
    for (name, php) in &candidates {
        match php {
            Ok(p) => println!("{}PHP \"{name}\" {} ({})", ok(true), p.version, p.binary.display()),
            Err(e) => println!("{}PHP \"{name}\": {e}", ok(false)),
        }
    }
    let stored = package::stored();
    println!("{}{} PHP runtime(s) to bundle", ok(!stored.is_empty()), stored.len());
    let dir = PathBuf::from(pos.first().copied().unwrap_or("."));
    if dir.join(manifest::FILE).exists() {
        match Manifest::load(&dir) {
            Ok(m) => {
                println!("{}{} ({}) in {}", ok(true), m.name, m.id, dir.display());
                println!("{}its entry {}", ok(dir.join(&m.entry).is_file()), m.entry);
                match runtime::system_for(&m.php) {
                    Ok(p) => println!("{}runs with {} {} (phpxe-desktop run)", ok(true), p.source, p.version),
                    Err(e) => println!("{}no PHP here runs it: {e}", ok(false)),
                }
                if m.build.mode == "bundled" {
                    match package::runtime_folder(None, &m) {
                        Ok((d, _)) => println!("{}builds bundle {}", ok(true), d.display()),
                        Err(_) => println!("{}nothing to bundle yet (phpxe-desktop runtime pack)", ok(false)),
                    }
                }
                if let Some(icon) = &m.window.icon {
                    println!("{}its icon {}", ok(dir.join(icon).is_file()), icon);
                }
                for dep in ["vendor/autoload.php"] {
                    if dir.join("composer.json").exists() {
                        println!("{}{dep}{}", ok(dir.join(dep).exists()), if dir.join(dep).exists() { "" } else { " (composer install)" });
                    }
                }
            }
            Err(e) => println!("{}{}: {e:#}", ok(false), manifest::FILE),
        }
    }
    Ok(())
}

// endregion
