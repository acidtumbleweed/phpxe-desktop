//! The developer's commands: phpxe-desktop new | run | build | runtime | doctor | setup | update.

#[cfg(feature = "gui")]
use crate::launch::Launch;
use crate::launch;
use crate::manifest::{self, Manifest};
use crate::package::{self, BuildOptions};
use crate::runtime::{self, SystemRuntime};
#[cfg(feature = "gui")]
use crate::app::UserEvent;
use crate::{pack, payload, setup, sign, version};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(feature = "gui")]
use std::time::{Duration, SystemTime};
#[cfg(feature = "gui")]
use tao::event_loop::EventLoopProxy;

pub const HELP: &str = "phpxe-desktop: desktop apps built with phpxe

Making an app
  phpxe-desktop new <folder> [--template hello|todo|console] [--name \"My App\"] [--id com.example.myapp]
                              A new app in <folder> (. = here), ready to run: composer install
                              runs too unless --no-install. Templates: hello (a page and an
                              about page), todo (the guide's to-do list: SQLite, forms, dialogs),
                              console (a command-line app: plain PHP, no windows)
  phpxe-desktop run [folder] [-- <app arguments>]
                              Run it while you work on it: reloads when files change,
                              F12 opens the inspector; a console app runs in this terminal
  phpxe-desktop build [folder] [--mode bundled|fetched|system|script] [--runtime <php>] [-o <file>]
                    [--protect none|strip|pack] [--sign [<key file>|env]] [--target <system>]
                              The whole app as one executable file (dist/<name>); fetched = no
                              PHP inside: the newest on the computer that fits, else the runtime
                              it's built with (from the runtimes index), downloaded once; script = a
                              console app as one PHP file run by the computer's php; --protect
                              strips the PHP or packs it into a phar, --sign writes <file>.sig
                              (no key given: env PHPXE_SIGNING_KEY, else your key file); --target
                              x86_64-linux|aarch64-linux|x86_64-windows builds for another system
                              (its launcher from this version's release, a runtime made for it:
                              runtime fetch --target)
  phpxe-desktop inspect <file>  What a built file holds

Signing (so people can check a download is yours and unchanged)
  phpxe-desktop key new [file]    A signing key (default ~/.config/phpxe-desktop/signing.key) and
                                  its public key (<file>.pub, the one you publish)
  phpxe-desktop key public [file] The public key of a signing key
  phpxe-desktop key endorse <new public key> <backup key file>
                                  A line by which your backup key vouches for a new main key: put
                                  it in <main key file>.endorsements (or PHPXE_SIGNING_ENDORSEMENTS)
  phpxe-desktop sign <file> [--key <key file>|env]
                                  Writes <file>.sig (env = $PHPXE_SIGNING_KEY, for CI)
  phpxe-desktop verify <file> --public <hex> [--sig <file.sig>]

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
  phpxe-desktop runtime fetch [8.4|<name>] [--target <system>]
                              Download a static PHP from the runtimes index (for another
                              system: stored for builds with --target, never run here)
  phpxe-desktop runtime info <name>    php -i of a runtime, run as apps run it

  phpxe-desktop doctor [folder]  Is everything in place?
  phpxe-desktop settings [--json] | set <name> <value> | env <NAME> [value] | reset
                                 Settings for every app's window: dmabuf, compositing, hardwareVideo
                                 (auto|on|off), backend (auto|x11|wayland), graphics/media variables
  phpxe-desktop info --json      Version, settings and PHP runtimes, for programs (xe-control)
  phpxe-desktop cache <app id> [--json] [--clear part,part]
                                 What an app keeps in its cache folder, part by part (its unpacked
                                 copy, web cache, logs, what the app lists, saved page data), and
                                 clearing parts; clearing \"copy\" makes the next start unpack it fresh
  phpxe-desktop stop <app id> [--json] [--force]
                                 End a running app (its windows, or in the tray): it's asked to quit,
                                 one that doesn't is ended; --force kills one that won't stop
  phpxe-desktop version

This tool
  phpxe-desktop setup [--system]  Install this file as the phpxe-desktop command (~/.local/bin;
                                  --system: /usr/local/bin for everyone, with sudo)
  phpxe-desktop setup --uninstall [--system]
  phpxe-desktop update [--version v0.1.0] [--force]
                                  Download the newest release and replace the installed command";

pub fn main(args: Vec<String>) -> Result<()> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] => {
            if !setup::offer() {
                println!("{HELP}");
            }
        }
        ["help" | "--help" | "-h", ..] => println!("{HELP}"),
        ["setup", rest @ ..] => setup::setup(rest)?,
        ["update", rest @ ..] => setup::update(rest)?,
        ["version" | "--version" | "-V", ..] => {
            println!("phpxe-desktop {}{}", env!("CARGO_PKG_VERSION"), if cfg!(feature = "gui") { "" } else { " (console launcher: no windows)" })
        }
        ["new", rest @ ..] => new(rest)?,
        ["run", rest @ ..] => run(rest)?,
        ["build", rest @ ..] => build(rest)?,
        ["inspect", file] => inspect(Path::new(file))?,
        ["runtime", rest @ ..] => runtime_cmd(rest)?,
        ["key", rest @ ..] => key_cmd(rest)?,
        ["sign", rest @ ..] => sign_cmd(rest)?,
        ["verify", rest @ ..] => verify_cmd(rest)?,
        ["doctor", rest @ ..] => doctor(rest)?,
        ["pty", rest @ ..] => pty(rest)?,
        ["settings", rest @ ..] => crate::settings::command(rest)?,
        ["info", rest @ ..] => info(rest)?,
        ["cache", rest @ ..] => {
            let (pos, o) = parse(rest, &["json"])?;
            let [id] = pos.as_slice() else { bail!("phpxe-desktop cache <app id> [--json] [--clear part,part]") };
            crate::cache::command(id, o.contains_key("json"), o.get("clear").map(String::as_str))?
        }
        ["stop", rest @ ..] => {
            let (pos, o) = parse(rest, &["json", "force"])?;
            let [id] = pos.as_slice() else { bail!("phpxe-desktop stop <app id> [--json] [--force]") };
            crate::stop::command(id, o.contains_key("json"), o.contains_key("force"))?
        }
        [other, ..] => bail!("there's no command \"{other}\"\n\n{HELP}"),
    }
    Ok(())
}

/// Splits `args` into positional values and --options (a flag in `flags` takes no value).
/// Options that may be given without a value ("" = their default).
const OPTIONAL_VALUE: &[&str] = &["sign"];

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
                // A value never starts with "-" (that's the next option: write --name=-x for one that does).
                match args.get(i + 1).filter(|v| !(v.starts_with('-') && v.len() > 1)) {
                    Some(v) => {
                        opts.insert(name.to_string(), v.to_string());
                        i += 1;
                    }
                    None if OPTIONAL_VALUE.contains(&name) => {
                        opts.insert(name.to_string(), String::new());
                    }
                    None => bail!("--{name} needs a value"),
                }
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
    let dir = crate::platform::real_path(&dir).with_context(|| format!("{} doesn't exist", dir.display()))?;
    if !dir.join(manifest::FILE).exists() {
        bail!("{} has no {} (phpxe-desktop new <folder> makes an app)", dir.display(), manifest::FILE);
    }
    Ok(dir)
}

// region new

/// A starting point for `new`: its files, and the name, id and slug they're written with (replaced by the new app's).
struct Template {
    files: &'static [(&'static str, &'static str)],
    icon: &'static [u8],
    name: &'static str,
    id: &'static str,
    slug: &'static str,
}

const HELLO: Template = Template {
    files: &[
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
    ],
    icon: include_bytes!("../../examples/hello/icon.png"),
    name: "Hello",
    id: "com.example.hello",
    slug: "hello",
};

const TODO: Template = Template {
    files: &[
        ("phpxe-desktop.json", include_str!("../../examples/todo/phpxe-desktop.json")),
        ("composer.json", include_str!("../../examples/todo/composer.json")),
        ("phpxe.json", include_str!("../../examples/todo/phpxe.json")),
        (".gitignore", include_str!("../../examples/todo/.gitignore")),
        ("README.md", include_str!("../../examples/todo/README.md")),
        ("components/layout.html", include_str!("../../examples/todo/components/layout.html")),
        ("components/task-item.html", include_str!("../../examples/todo/components/task-item.html")),
        ("pages/index.html", include_str!("../../examples/todo/pages/index.html")),
        ("public/index.php", include_str!("../../examples/todo/public/index.php")),
        ("public/app.js", include_str!("../../examples/todo/public/app.js")),
        ("public/app.css", include_str!("../../examples/todo/public/app.css")),
        ("src/Tasks.php", include_str!("../../examples/todo/src/Tasks.php")),
    ],
    icon: include_bytes!("../../examples/todo/icon.png"),
    name: "To-do",
    id: "com.example.todo",
    slug: "todo",
};

const CONSOLE: Template = Template {
    files: &[
        ("phpxe-desktop.json", include_str!("../../examples/console/phpxe-desktop.json")),
        ("composer.json", include_str!("../../examples/console/composer.json")),
        (".gitignore", include_str!("../../examples/console/.gitignore")),
        ("README.md", include_str!("../../examples/console/README.md")),
        ("bin/notes.php", include_str!("../../examples/console/bin/notes.php")),
        ("src/Notes.php", include_str!("../../examples/console/src/Notes.php")),
    ],
    icon: include_bytes!("../../examples/console/icon.png"),
    name: "Notes",
    id: "com.example.notes",
    slug: "notes",
};

const TEMPLATES: &[(&str, &Template)] = &[("hello", &HELLO), ("todo", &TODO), ("console", &CONSOLE)];

/// A template file with the new app's name, id and slug in place of the template's.
fn personalise(t: &Template, path: &str, text: &str, name: &str, id: &str, slug: &str) -> Result<String> {
    let json = serde_json::to_string(name)?;
    let n = t.name;
    Ok(match path {
        "composer.json" => text.replace(&format!("example/{}", t.slug), &format!("example/{slug}")),
        "public/app.js" => {
            // A JS string ('…') and a template literal (`…`) holding the name.
            let tpl = name.replace('\\', "\\\\").replace('`', "\\`").replace("${", "\\${");
            text.replace(&format!("phpxe.notify('{n}'"), &format!("phpxe.notify({}", json.replace('\'', "\\'")))
                .replace(&format!("`{n} ("), &format!("`{tpl} ("))
                .replace(&format!(": '{n}'"), &format!(": {json}"))
                .replace(t.id, id)
        }
        _ => text
            .replace(t.id, id)
            .replace(&format!("\"name\": \"{n}\""), &format!("\"name\": {json}"))
            .replace(&format!("\"{n}\""), &json)
            .replace(&format!("# {n}\n"), &format!("# {name}\n"))
            .replace(&format!("title=\"{n}\""), &format!("title=\"{}\"", html(name)))
            .replace(&format!("<h1>{n}</h1>"), &format!("<h1>{}</h1>", html(name)))
            .replace(&format!("About {n}"), &format!("About {}", html(name)))
            .replace(&format!("dist/{}", t.slug), &format!("dist/{slug}"))
            .replace(&format!("\"command\": \"{}\"", t.slug), &format!("\"command\": \"{slug}\""))
            .replace(&format!("the `{}` command", t.slug), &format!("the `{slug}` command")),
    })
}

fn new(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &["no-install"])?;
    let Some(folder) = pos.first() else {
        bail!("which folder? phpxe-desktop new <folder> (or `new .` for the one you're in)")
    };
    let which = opts.get("template").map(String::as_str).unwrap_or("hello");
    let Some((_, t)) = TEMPLATES.iter().find(|(k, _)| *k == which) else {
        bail!("there's no template \"{which}\" (there's {})", TEMPLATES.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", "))
    };
    let dir = PathBuf::from(folder);
    if dir.exists() {
        // An empty folder, or a fresh git clone, is fine.
        let busy = fs::read_dir(&dir)?.filter_map(|e| e.ok()).any(|e| e.file_name() != ".git");
        if busy {
            bail!("{} isn't empty (new makes an app in an empty or new folder)", dir.display());
        }
    }
    fs::create_dir_all(&dir)?;
    let dir = crate::platform::real_path(&dir)?;
    let base = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "app".into());
    let name = opts.get("name").cloned().unwrap_or_else(|| title_case(&base));
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>();
    let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    let slug = if slug.is_empty() { "app".to_string() } else { slug };
    let id = opts.get("id").cloned().unwrap_or_else(|| format!("com.example.{}", slug.replace('-', "")));
    for (path, text) in t.files {
        let to = dir.join(path);
        fs::create_dir_all(to.parent().unwrap())?;
        fs::write(&to, personalise(t, path, text, &name, &id, &slug)?)?;
    }
    fs::write(dir.join("icon.png"), t.icon)?;
    Manifest::load(&dir).context("the new app's manifest doesn't check out (try another --name or --id)")?;
    println!("{name} ({id}, from the {which} template) is in {}.", dir.display());

    let shown = if PathBuf::from(folder) == Path::new(".") { None } else { Some(folder.to_string()) };
    let mut next: Vec<String> = shown.iter().map(|f| format!("cd {f}")).collect();
    let composer = Command::new("composer").arg("--version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    if opts.contains_key("no-install") {
        next.push("composer install".into());
    } else if !composer {
        println!("\nComposer isn't installed here, so its packages aren't in yet (https://getcomposer.org).");
        next.push("composer install".into());
    } else {
        println!("\nRunning composer install…");
        let ok = Command::new("composer").args(["install", "--no-interaction"]).current_dir(&dir).status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            println!("\ncomposer install didn't finish: fix what it says, then run it again in {}.", dir.display());
            next.push("composer install".into());
        }
    }
    next.push("phpxe-desktop run".into());
    println!("\nNext:\n  {}", next.join("\n  "));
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
    // Everything after "--" goes to the app as it is (a console app's own options).
    let (args, passed): (&[&str], Vec<String>) = match args.iter().position(|a| *a == "--") {
        Some(i) => (&args[..i], args[i + 1..].iter().map(|s| s.to_string()).collect()),
        None => (args, Vec::new()),
    };
    let (pos, opts) = parse(args, &[])?;
    let dir = app_dir(&pos)?;
    let m = Manifest::load(&dir)?;
    let php = match opts.get("runtime") {
        Some(r) => {
            let (rt, tmp) = package::runtime_folder(Some(r), &m, &crate::fetch::target())?;
            std::mem::forget(tmp);
            runtime::bundled(&rt)?
        }
        None => runtime::system_for(&m.php)?,
    };
    // Its build step first, so the first page is current.
    let php_dir = php.binary.parent().map(Path::to_path_buf);
    run_dev_commands(&m, &dir, php_dir.as_deref());
    let app_args: Vec<String> = pos.iter().skip(1).map(|s| s.to_string()).chain(passed.iter().cloned()).collect();
    if m.is_console() {
        let places = manifest::Places::for_app(&m, crate::platform::real_path(&dir)?);
        match crate::console::run(&m, &places, &php, &app_args, true)? {}
    }
    run_window(m, dir, php, app_args)
}

#[cfg(not(feature = "gui"))]
fn run_window(m: Manifest, _: PathBuf, _: runtime::Php, _: Vec<String>) -> Result<()> {
    bail!("{} is a window app: run it with the full phpxe-desktop (this is the console launcher)", m.name)
}

#[cfg(feature = "gui")]
fn run_window(m: Manifest, dir: PathBuf, php: runtime::Php, app_args: Vec<String>) -> Result<()> {
    let (m2, dir2, php_dir) = (m.clone(), dir.clone(), php.binary.parent().map(Path::to_path_buf));
    launch::launch(Launch {
        manifest: m,
        app_dir: dir,
        php,
        dev: true,
        args: app_args.clone(),
        hash: String::new(),
        background: app_args.iter().any(|a| a == "--phpxe-background"),
        profile: launch::profile_option(&app_args),
        file: None,
        on_start: Some(Box::new(move |proxy| watch(m2, dir2, php_dir, proxy))),
    })
}

/// The manifest's dev.run commands, with the app's PHP (`php_dir`) first on their PATH.
fn run_dev_commands(m: &Manifest, dir: &Path, php_dir: Option<&Path>) -> bool {
    for cmd in &m.dev.run {
        eprintln!("> {cmd}");
        match crate::platform::project_command(cmd, dir, php_dir).status() {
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
#[cfg(feature = "gui")]
const WATCH_IGNORED: &[&str] = &[".git/", "vendor/", "node_modules/", "dist/", "build/", "storage/", "*.sqlite", "*.sqlite-*", "*.db", "*.log", ".phpxe-desktop/"];

#[cfg(feature = "gui")]
fn watch(m: Manifest, dir: PathBuf, php_dir: Option<PathBuf>, proxy: EventLoopProxy<UserEvent>) {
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
                if run_dev_commands(&m, &dir, php_dir.as_deref()) && proxy.send_event(UserEvent::Reload).is_err() {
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
            protect: opts.get("protect").cloned(),
            target: opts.get("target").cloned(),
        },
    )?;
    let php = match &built.runtime {
        Some(r) if built.mode == "fetched" => format!("pinned to PHP {} ({}), not inside", r.version, r.kind),
        Some(r) => format!("PHP {} ({}) inside", r.version, r.kind),
        None => "uses this computer's PHP (phpxe-desktop runtime list)".into(),
    };
    let php = if built.protect == "none" { php } else { format!("{php}, code: {}", built.protect) };
    if let Some(source) = opts.get("sign") {
        let source = default_key_source(source);
        let key = sign::load(&source)?;
        let endorsed = sign::endorsements_for(&key, &source)?;
        let sig = sign::sign(&built.file, &key, &endorsed)?;
        eprintln!("Signed: {} (public key {}{})", sig.display(), sign::public_of(&key), endorsed_note(&endorsed));
    }
    let m = Manifest::load(&dir)?;
    let install = if m.is_console() { "--phpxe-install" } else { "--install" };
    let php = if built.mode == "script" { "runs with this computer's php".to_string() } else { php };
    if built.target != crate::fetch::target() {
        println!(
            "Built {} for {} ({:.1} MB, {} files, {}).\n\nIt runs on that system: copy it there, run it, and install it with {install}.",
            built.file.display(),
            built.target,
            built.size as f64 / 1_048_576.0,
            built.files,
            php
        );
    } else {
        println!(
            "Built {} ({:.1} MB, {} files, {}).\n\nRun it:      {}\nInstall it:  {} {install}",
            built.file.display(),
            built.size as f64 / 1_048_576.0,
            built.files,
            php,
            built.file.display(),
            built.file.display()
        );
    }
    if built.mode == "fetched" {
        println!("\nIt carries no PHP: it uses the newest on the computer that fits, else downloads PHP {} once.", built.runtime.as_ref().map(|r| r.version.as_str()).unwrap_or("?"));
    } else if built.mode != "bundled" {
        println!(
            "\nIt needs {} wherever it runs, with PHP {}.",
            if built.mode == "script" { "php on the PATH" } else { "phpxe-desktop's runtime config (or php on the PATH)" },
            if m.php.version.is_empty() { "of any version".to_string() } else { m.php.version.clone() }
        );
    }
    Ok(())
}

fn key_cmd(args: &[&str]) -> Result<()> {
    let (pos, _) = parse(args, &[])?;
    let file = |p: Option<&&str>| p.map(|f| PathBuf::from(package::expand_home(f))).unwrap_or_else(sign::default_key_file);
    match pos.as_slice() {
        ["new", rest @ ..] => {
            let f = file(rest.first());
            let public = sign::new_key(&f)?;
            println!("Your signing key: {} (keep it secret and backed up: a lost key can't sign updates)", f.display());
            println!("Its public key:   {public}\n                  (also in {})", f.with_extension("pub").display());
        }
        ["public", rest @ ..] => println!("{}", sign::public_of(&sign::load(&file(rest.first()).to_string_lossy())?)),
        ["endorse", public, rest @ ..] => {
            let Some(by) = rest.first() else { bail!("phpxe-desktop key endorse <new public key> <backup key file>") };
            println!("{}", sign::endorse(&sign::load(&file(Some(by)).to_string_lossy())?, public)?);
        }
        _ => bail!("phpxe-desktop key new [file] | key public [file] | key endorse <new public key> <backup key file>"),
    }
    Ok(())
}

fn endorsed_note(e: &[String]) -> String {
    match e.len() {
        0 => String::new(),
        n => format!(", vouched for by {n} other key{}", if n == 1 { "" } else { "s" }),
    }
}

/// A key source as given, or the default one: env PHPXE_SIGNING_KEY when it's set, else the default key file.
fn default_key_source(given: &str) -> String {
    if !given.is_empty() {
        given.to_string()
    } else if std::env::var_os(sign::ENV).is_some() {
        "env".into()
    } else {
        sign::default_key_file().to_string_lossy().into()
    }
}

fn sign_cmd(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &[])?;
    let [file] = pos.as_slice() else { bail!("phpxe-desktop sign <file> [--key <key file>|env]") };
    let source = opts.get("key").cloned().unwrap_or_else(|| default_key_source(""));
    let key = sign::load(&source)?;
    let endorsed = sign::endorsements_for(&key, &source)?;
    let sig = sign::sign(Path::new(file), &key, &endorsed)?;
    println!("Signed: {} (public key {}{})", sig.display(), sign::public_of(&key), endorsed_note(&endorsed));
    Ok(())
}

fn verify_cmd(args: &[&str]) -> Result<()> {
    let (pos, opts) = parse(args, &[])?;
    let [file] = pos.as_slice() else { bail!("phpxe-desktop verify <file> --public <hex> [--sig <file.sig>]") };
    let public = opts.get("public").context("--public <the publisher's public key, hex>")?;
    let sig = opts.get("sig").map(PathBuf::from).unwrap_or_else(|| sign::sig_path(Path::new(file)));
    let signer = sign::verify(Path::new(file), &sig, public)?;
    if signer == public.trim().to_lowercase() {
        println!("OK: {file} is signed by {public} and unchanged.");
    } else {
        println!("OK: {file} is signed by {signer}, which {public} vouches for, and unchanged.");
    }
    Ok(())
}

fn inspect(file: &Path) -> Result<()> {
    let p = payload::find(file)?.with_context(|| format!("{} isn't a phpxe-desktop app", file.display()))?;
    let m = launch::payload_manifest(&p)?;
    let mut zip = zip::ZipArchive::new(payload::Slice::open(&p)?)?;
    let (mut app_files, mut app_bytes, mut rt_bytes) = (0, 0u64, 0u64);
    let mut rt = None;
    let mut pin: Option<crate::fetch::Entry> = None;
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
        } else if name == crate::fetch::PIN_FILE {
            pin = serde_json::from_reader(e).ok();
        }
    }
    println!("{} {} ({})", m.name, m.version, m.id);
    println!("  app:     {app_files} files, {:.1} MB", app_bytes as f64 / 1_048_576.0);
    match (rt, pin) {
        (Some(r), _) => println!("  PHP:     {} {} ({}), {:.1} MB, {}", r.version, r.kind, r.target, rt_bytes as f64 / 1_048_576.0, r.extensions.join(" ")),
        (None, Some(e)) => println!(
            "  PHP:     fetched: the newest on the computer that fits {}, else {} ({:.1} MB, {})",
            if m.php.version.is_empty() { "any version" } else { &m.php.version },
            e.name,
            e.size as f64 / 1_048_576.0,
            e.url
        ),
        (None, None) => println!("  PHP:     this computer's ({})", if m.php.version.is_empty() { "any version" } else { &m.php.version }),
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
            let p = crate::platform::real_path(Path::new(php)).with_context(|| format!("{php} doesn't exist"))?;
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
        ["info", name] => {
            // `php -i` of a runtime, run the way apps run it (its own ini and libraries): xe-control's PHP info.
            let php = runtime_by_name(name)?;
            let status = php.command().arg("-i").status().context("couldn't run it")?;
            if !status.success() {
                bail!("php -i ended with {status}");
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
            // From the runtimes index (phpxe-runtimes): a name there, or the newest of a minor ("8.4"), or the newest;
            // for this machine, or --target <system> (to build apps for it: such a runtime is stored, never run here).
            let want = rest.first().copied();
            let target = opts.get("target").cloned().unwrap_or_else(crate::fetch::target);
            if !crate::fetch::TARGETS.contains(&target.as_str()) {
                bail!("--target is one of {} (not \"{target}\")", crate::fetch::TARGETS.join(", "));
            }
            match crate::fetch::index() {
                Ok(all) => {
                    let entry = all
                        .iter()
                        .filter(|e| crate::fetch::target_fits(&e.target, &target) && want.is_none_or(|w| e.name == w || e.php == w || e.php.starts_with(&format!("{w}."))))
                        .max_by(|a, b| version::compare(&a.php, &b.php).then(a.build.cmp(&b.build)))
                        .cloned()
                        .with_context(|| format!("the runtimes index has no PHP {} for {target}", want.unwrap_or("")))?;
                    eprintln!("Downloading {} ({:.0} MB)", entry.name, entry.size as f64 / 1_048_576.0);
                    let dir = crate::fetch::download(&entry)?;
                    let name = opts.get("name").cloned().unwrap_or_else(|| entry.name.clone());
                    return runtime_cmd(&["import", dir.to_str().unwrap(), "--name", &name]);
                }
                Err(e) => eprintln!("The runtimes index can't be read ({e:#}): using the \"{RUNTIMES_TAG}\" release"),
            }
            if target != crate::fetch::target() {
                bail!("that release has no runtimes for {target}");
            }
            let minor = want.unwrap_or(DEFAULT_STATIC);
            let file = format!("php-{minor}-static-linux-{}.tar.gz", std::env::consts::ARCH);
            let tmp = package::TempDir::new("fetch")?;
            eprintln!("Downloading {file} (the \"{RUNTIMES_TAG}\" release of {})", setup::REPO);
            let tar = setup::download(Some(RUNTIMES_TAG), &file, &tmp.0)?;
            setup::verify(Some(RUNTIMES_TAG), &tar)?;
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
            let info: runtime::RuntimeInfo = serde_json::from_str(&fs::read_to_string(root.join("runtime.json"))?)?;
            // One made for this machine must run; another system's is only stored, for builds with --target.
            let foreign = !crate::fetch::runs_here(&info.target);
            if !foreign {
                let out = php.command().arg("-r").arg("echo PHP_VERSION;").output()?;
                if !out.status.success() {
                    bail!("that PHP doesn't run here: {}", String::from_utf8_lossy(&out.stderr).trim());
                }
            }
            let name = opts.get("name").cloned().unwrap_or_else(|| format!("php-{}-{}", info.version, if info.kind.is_empty() { "imported" } else { &info.kind }));
            let to = package::store().join(&name);
            let _ = fs::remove_dir_all(&to);
            fs::create_dir_all(package::store())?;
            copy_dir(&root, &to)?;
            println!("Imported PHP {} as \"{name}\" in {}{}.", info.version, to.display(), if foreign { format!(" (for {}: builds with --target {} bundle it)", info.target, info.target) } else { String::new() });
        }
        _ => bail!("phpxe-desktop runtime list | add <php> | default <name> | remove <name> | info <name> | detect | pack [php] | import <file> | fetch [8.3] [--target <system>]"),
    }
    Ok(())
}

/// Where `runtime fetch` downloads static PHPs from: the release this project's Static PHP workflow publishes.
const RUNTIMES_TAG: &str = "runtimes";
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
        println!("  {name:<24} PHP {:<8} {:<7} {:<18} {:.1} MB  [{}]", info.version, info.kind, if info.target.is_empty() { "this computer" } else { &info.target }, dir_size(&dir) as f64 / 1_048_576.0, info.extensions.join(" "));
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

/// A runtime by name: one of this computer's (runtimes.json), else one stored to bundle.
fn runtime_by_name(name: &str) -> Result<runtime::Php> {
    for (n, php) in runtime::system_candidates()? {
        if n == name {
            return php;
        }
    }
    for (n, dir, _) in package::stored() {
        if n == name {
            return runtime::bundled(&dir);
        }
    }
    bail!("there's no runtime \"{name}\" (phpxe-desktop runtime list)")
}

// region info

/// `phpxe-desktop info --json`: everything xe-control (the control panel) shows, in one call.
fn info(args: &[&str]) -> Result<()> {
    if args != ["--json"] {
        bail!("phpxe-desktop info --json");
    }
    let config = runtime::merged_config()?;
    let system: Vec<serde_json::Value> = runtime::system_candidates()?
        .into_iter()
        .map(|(name, php)| match php {
            Ok(p) => serde_json::json!({ "name": name, "ok": true, "version": p.version, "binary": p.binary, "extensions": p.extensions,
                "default": config.default.as_deref() == Some(name.as_str()) }),
            Err(e) => serde_json::json!({ "name": name, "ok": false, "error": format!("{e:#}") }),
        })
        .collect();
    let stored: Vec<serde_json::Value> = package::stored()
        .into_iter()
        .map(|(name, dir, i)| serde_json::json!({ "name": name, "version": i.version, "kind": i.kind, "target": i.target,
            "extensions": i.extensions, "bytes": dir_size(&dir), "folder": dir }))
        .collect();
    let webkit = webkit_found();
    let exe = std::env::current_exe().ok();
    let installed: Vec<PathBuf> = [crate::setup::bin_dir(false).ok(), crate::setup::bin_dir(true).ok()]
        .into_iter()
        .flatten()
        .map(|d| d.join(crate::platform::exe_name("phpxe-desktop")))
        .filter(|p| p.exists())
        .collect();
    let out = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "target": pack::target(),
        "file": exe,
        "installed": installed,
        "webkit": webkit,
        "video": crate::video::check(),
        "display": std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok(),
        "settings": crate::settings::json(&crate::settings::path())?,
        "runtimes": { "configFiles": runtime::config_paths(), "system": system, "stored": stored, "store": package::store() },
        "apps": apps_json(),
        "commands": {
            "shared": crate::requires::command_version(),
            "store": crate::requires::versions_dir(),
            "stored": crate::requires::stored().into_iter().map(|(v, p)| serde_json::json!({ "version": v, "file": p })).collect::<Vec<_>>(),
        },
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

// endregion

// region doctor

/// WebKitGTK 4.1 in the linker's cache. ldconfig lives in /sbin, often not on a user's PATH (or an app's); nothing
/// on stderr, so `info --json` stays plain JSON.
#[cfg(target_os = "linux")]
fn webkit_found() -> bool {
    Command::new("sh")
        .arg("-c")
        .arg("PATH=\"$PATH:/sbin:/usr/sbin\" ldconfig -p 2>/dev/null | grep -q libwebkit2gtk-4.1")
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Elsewhere the system's own web view draws the windows. On Windows that's WebView2 (part of Windows 11, and of
/// Windows 10 since Edge came with it): found when the GUI launcher can ask its version.
#[cfg(not(target_os = "linux"))]
fn webkit_found() -> bool {
    webview_version().is_some()
}

/// The WebView2 runtime's version on Windows (the console launcher has no webview to ask).
#[cfg(all(windows, feature = "gui"))]
fn webview_version() -> Option<String> {
    wry::webview_version().ok()
}

#[cfg(all(windows, not(feature = "gui")))]
fn webview_version() -> Option<String> {
    Some(String::new())
}

fn doctor(args: &[&str]) -> Result<()> {
    let (pos, _) = parse(args, &[])?;
    let ok = |b: bool| if b { "ok " } else { "!! " };
    println!("phpxe-desktop {} ({})", env!("CARGO_PKG_VERSION"), pack::target());
    let webkit = webkit_found();
    #[cfg(target_os = "linux")]
    {
        println!("{}WebKitGTK 4.1{}", ok(webkit), if webkit { "" } else { ": sudo apt install libwebkit2gtk-4.1-0" });
        let video = crate::video::check();
        match (&video.install, video.lacking.is_empty()) {
            (_, true) => println!("{}video in app windows: GStreamer plugins for WebM, MP4, H.264 and VP9", ok(true)),
            (Some(cmd), _) => println!("{}video in app windows: GStreamer plugins missing for {}: {cmd}", ok(false), video.lacking.join(", ")),
            (None, _) => println!("{}video in app windows: GStreamer plugins missing for {} (gstreamer libav, from RPM Fusion or Packman on this distribution)", ok(false), video.lacking.join(", ")),
        }
        let display = std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok();
        println!("{}a display{}", ok(display), if display { "" } else { " (no DISPLAY or WAYLAND_DISPLAY: windows can't open here)" });
        #[cfg(feature = "gui")]
        match notify_rust::get_server_information() {
            Ok(i) => println!("{}notifications ({} {})", ok(true), i.name, i.version),
            Err(e) => println!("{}notifications: no notification service answers ({e}); apps' notifications won't show", ok(false)),
        }
    }
    #[cfg(windows)]
    match webview_version() {
        Some(v) if v.is_empty() => println!("{}WebView2 (not checked by the console launcher)", ok(webkit)),
        Some(v) => println!("{}WebView2 {v}", ok(webkit)),
        None => println!("{}WebView2: not installed (it comes with Microsoft Edge; the Evergreen runtime installer is at https://developer.microsoft.com/microsoft-edge/webview2/)", ok(webkit)),
    }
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
                    match package::runtime_folder(None, &m, &crate::fetch::target()) {
                        Ok((d, _)) => println!("{}builds bundle {}", ok(true), d.display()),
                        Err(_) => println!("{}nothing to bundle yet (phpxe-desktop runtime pack)", ok(false)),
                    }
                }
                if let Some(icon) = &m.window.icon {
                    println!("{}its icon {}", ok(dir.join(icon).is_file()), icon);
                }
                for need in crate::requires::check(&m) {
                    println!("{}needs {}", ok(need.ok), need.describe());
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

/// Every installed app and what it needs: other apps and the phpxe-desktop command (`requires`), and for apps that
/// use this computer's PHP, the PHP they'd get or why none fits (`missing` = extensions the nearest PHP lacks).
fn apps_json() -> Vec<serde_json::Value> {
    let mut command = None;
    let candidates: Vec<runtime::Php> = runtime::system_candidates().unwrap_or_default().into_iter().filter_map(|(_, p)| p.ok()).collect();
    crate::install::all_installed()
        .into_iter()
        .map(|i| {
            // The file's own manifest when it can be read (a script app or a missing file: the record alone).
            let found = payload::find(&i.file).ok().flatten();
            let manifest = found.as_ref().and_then(|p| launch::payload_manifest(p).ok());
            let mut pin: Option<crate::fetch::Entry> = None;
            let bundled = found.as_ref().and_then(|p| payload::Slice::open(p).ok()).and_then(|s| zip::ZipArchive::new(s).ok())
                .map(|mut z| {
                    if let Ok(mut f) = z.by_name(crate::fetch::PIN_FILE) {
                        let mut t = String::new();
                        let _ = std::io::Read::read_to_string(&mut f, &mut t);
                        pin = serde_json::from_str(&t).ok();
                    }
                    z.by_name("runtime/runtime.json").is_ok()
                });
            let requires = manifest.as_ref().map(|m| m.requires.clone()).unwrap_or_else(|| i.requires.clone());
            let needs: Vec<serde_json::Value> = crate::requires::check_all(&requires, &mut command)
                .into_iter()
                .map(|n| serde_json::json!({ "name": n.name, "range": n.range, "have": n.have, "ok": n.ok }))
                .collect();
            let php = match (&manifest, bundled) {
                (Some(_), Some(true)) => serde_json::json!({ "mode": "bundled" }),
                (Some(m), Some(false)) if pin.is_some() => {
                    let pin = pin.as_ref().unwrap();
                    let using = crate::fetch::best_local(&m.php).map(|(dir, i)| serde_json::json!({ "version": i.version, "folder": dir }));
                    serde_json::json!({ "mode": "fetched", "version": m.php.version, "extensions": m.php.extensions, "using": using,
                        "pinned": { "name": pin.name, "php": pin.php, "url": pin.url, "size": pin.size } })
                }
                (Some(m), Some(false)) => {
                    let (using, problem) = match runtime::system_for(&m.php) {
                        Ok(p) => (Some(serde_json::json!({ "version": p.version, "binary": p.binary, "source": p.source })), None),
                        Err(e) => (None, Some(format!("{e:#}").lines().next().unwrap_or_default().to_string())),
                    };
                    // The PHP closest to fitting: the fewest missing extensions among those of the right version.
                    let nearest = candidates.iter().filter(|p| version::satisfies(&p.version, &m.php.version)).min_by_key(|p| {
                        m.php.extensions.iter().filter(|e| !p.extensions.contains(&e.to_lowercase())).count()
                    });
                    let missing: Vec<&String> = match nearest {
                        Some(p) => m.php.extensions.iter().filter(|e| !p.extensions.contains(&e.to_lowercase())).collect(),
                        None => m.php.extensions.iter().collect(),
                    };
                    serde_json::json!({ "mode": "system", "version": m.php.version, "extensions": m.php.extensions, "using": using,
                        "problem": problem, "versionFound": nearest.is_some(), "missing": if using.is_some() { vec![] } else { missing } })
                }
                _ => serde_json::json!({ "mode": "unknown" }),
            };
            // Its icon as installed (the biggest picture: an SVG, else the largest PNG size folder; the .ico on Windows).
            let icon = i.files.iter().filter(|f| f.to_string_lossy().contains("/icons/hicolor/") || f.extension().is_some_and(|x| x == "ico")).max_by_key(|f| {
                let s = f.to_string_lossy();
                if s.ends_with(".svg") || s.ends_with(".ico") { u32::MAX } else { s.split("/hicolor/").nth(1).and_then(|r| r.split('x').next()).and_then(|n| n.parse().ok()).unwrap_or(0) }
            });
            serde_json::json!({ "id": i.id, "name": manifest.as_ref().map(|m| m.name.clone()).unwrap_or(i.name.clone()), "version": i.version,
                "kind": i.kind, "system": i.system, "file": i.file, "needs": needs, "php": php, "icon": icon,
                "running": crate::cache::running(&crate::cache::folder(&i.id)), "fileFound": found.is_some() })
        })
        .collect()
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_never_take_the_next_option_as_their_value() {
        let (pos, o) = parse(&["app", "--sign", "-o", "out"], &[]).unwrap();
        assert_eq!(pos, ["app"]);
        assert_eq!(o.get("sign").map(String::as_str), Some(""));
        assert_eq!(o.get("o").map(String::as_str), Some("out"));
        let (_, o) = parse(&["--sign", "my.key", "--mode=system"], &[]).unwrap();
        assert_eq!(o.get("sign").map(String::as_str), Some("my.key"));
        assert!(parse(&["--runtime", "--sign"], &[]).is_err(), "--runtime needs a value");
        assert!(parse(&["-o"], &[]).is_err());
    }
}

/// `pty [--cols N] [--rows N] [--size FILE] [--out FILE] -- program [arguments]`: runs a program in a pseudo-terminal,
/// what it prints on this command's output (or appended to --out's file, which another program may trim meanwhile)
/// and this command's input as its keys (a terminal inside an app: xe-developer's).
/// FILE holds "cols rows" and is read again a few times a second: writing it resizes the terminal. Windows only
/// (ConPTY); Linux has script(1) and stty for the same.
fn pty(args: &[&str]) -> Result<()> {
    let (mut cols, mut rows, mut size, mut out) = (100u16, 30u16, None, None);
    let mut i = 0;
    while i < args.len() && args[i] != "--" {
        let value = args.get(i + 1).copied().with_context(|| format!("{} needs a value", args[i]))?;
        match args[i] {
            "--cols" => cols = value.parse().context("--cols takes a number")?,
            "--rows" => rows = value.parse().context("--rows takes a number")?,
            "--size" => size = Some(std::path::PathBuf::from(value)),
            "--out" => out = Some(std::path::PathBuf::from(value)),
            other => bail!("pty doesn't know {other}"),
        }
        i += 2;
    }
    let program: Vec<String> = args.iter().skip(i + 1).map(|s| s.to_string()).collect();
    if program.is_empty() {
        bail!("usage: phpxe-desktop pty [--cols N] [--rows N] [--size FILE] [--out FILE] -- program [arguments]");
    }
    let code = crate::platform::pty(cols.clamp(2, 1000), rows.clamp(2, 1000), size.as_deref(), out.as_deref(), &program)?;
    std::process::exit(code);
}
