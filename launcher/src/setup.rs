//! The tool installing itself: `setup` puts this file on the PATH as `phpxe-desktop`, `update` swaps in the newest
//! release, and a first start from a download offers `setup`. Apps (a file with a payload) never come here.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const REPO: &str = "acidtumbleweed/phpxe-desktop";
const NAME: &str = "phpxe-desktop";

/// Where `setup` puts the command: ~/.local/bin (just you) or /usr/local/bin (everyone, root).
pub fn bin_dir(system: bool) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        if system {
            return Ok(PathBuf::from("/usr/local/bin"));
        }
        Ok(dirs::home_dir().context("there's no home folder")?.join(".local/bin"))
    }
    #[cfg(windows)]
    {
        // The same folder installed apps' commands go in (install.rs), so one PATH entry serves all.
        if system {
            return Ok(crate::platform::program_files().join("phpxe-desktop").join("bin"));
        }
        Ok(dirs::data_local_dir().context("there's no local application data folder")?.join("phpxe-desktop").join("bin"))
    }
}

/// The release file for this computer: phpxe-desktop-linux-x86_64 / -aarch64, phpxe-desktop-windows-x86_64.exe.
pub fn asset_name() -> String {
    crate::platform::release_asset(false)
}

/// The command's file name: phpxe-desktop, phpxe-desktop.exe.
fn file_name() -> String {
    crate::platform::exe_name(NAME)
}

fn is_root() -> bool {
    crate::platform::is_admin()
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The `phpxe-desktop` the shell finds first, if any.
pub fn on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(file_name())).find(|p| p.is_file())
}

fn path_has(dir: &Path) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d == dir)).unwrap_or(false)
}

fn home_short(p: &Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(&h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// Copies `source` to <bin>/phpxe-desktop (a temporary name, then a rename, so a running copy is never half written).
/// Returns where it went. A symlink left by a hand install (phpxe-desktop → phpxe-desktop-linux-…) is replaced and
/// the file it pointed at, in the same folder, removed.
pub fn install(source: &Path, system: bool) -> Result<PathBuf> {
    if system && !is_root() {
        bail!("installing for everyone needs root: sudo {} setup --system", source.display());
    }
    let dir = bin_dir(system)?;
    let dest = dir.join(file_name());
    if same_file(source, &dest) && !dest.is_symlink() {
        return Ok(dest);
    }
    fs::create_dir_all(&dir).with_context(|| format!("can't make {}", dir.display()))?;
    let old_target = fs::read_link(&dest).ok().map(|t| if t.is_absolute() { t } else { dir.join(t) }).filter(|t| {
        t.parent() == Some(dir.as_path()) && t.file_name().map(|n| n.to_string_lossy().starts_with(&format!("{NAME}-linux-"))).unwrap_or(false)
    });
    let tmp = dir.join(format!(".{NAME}.new-{}", std::process::id()));
    fs::copy(source, &tmp).with_context(|| format!("can't write {}", tmp.display()))?;
    crate::platform::make_executable(&tmp)?;
    if let Err(e) = crate::platform::replace_file(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("can't replace {}", dest.display()));
    }
    if let Some(old) = old_target {
        if !same_file(&old, &dest) && fs::remove_file(&old).is_ok() {
            println!("Removed {} (the command is one file now).", home_short(&old));
        }
    }
    Ok(dest)
}

/// What to tell someone after an install: is it reachable by name, and is another copy in the way? (Windows: the
/// folder is added to the user's PATH for new terminals.)
fn after_install(dest: &Path) {
    let dir = dest.parent().unwrap_or(Path::new("/"));
    #[cfg(windows)]
    match crate::platform::add_to_user_path(dir) {
        Ok(true) => {
            println!("{} is on your PATH from the next terminal you open: type `{NAME}` there to use it. Start with `{NAME} doctor`.", dir.display());
            return;
        }
        Ok(false) => {
            // Already on the user's PATH (the registry), only not in this terminal's: the shell advice below is Unix's.
            if !path_has(dir) {
                println!("{} is on your PATH in every new terminal: type `{NAME}` there to use it. Start with `{NAME} doctor`.", dir.display());
                return;
            }
        }
        Err(e) => {
            println!("Note: {} couldn't be added to your PATH ({e:#}): run it as {}.", dir.display(), dest.display());
            return;
        }
    }
    match on_path() {
        Some(found) if same_file(&found, dest) => println!("Type `{NAME}` in any terminal to use it. Start with `{NAME} doctor`."),
        Some(found) => println!(
            "Note: another {NAME} comes first on your PATH: {}. Remove it, or run this one as {}.",
            found.display(),
            dest.display()
        ),
        None if path_has(dir) => println!("Type `{NAME}` in any terminal to use it. Start with `{NAME} doctor`."),
        None => {
            println!("{} isn't on your PATH in this terminal yet.", home_short(dir));
            println!("Ubuntu and Raspberry Pi OS add it to the PATH when you sign in again, now that it exists. To use it right away:");
            let shown = home_short(dir);
            let shown = shown.strip_prefix("~/").map(|r| format!("$HOME/{r}")).unwrap_or(shown);
            println!("  export PATH=\"{shown}:$PATH\"");
            println!("To make that permanent elsewhere, add the same line to ~/.bashrc.");
        }
    }
}

const SETUP_HELP: &str = "phpxe-desktop setup [--system]           Install this file as the phpxe-desktop command
                                         (~/.local/bin; --system: /usr/local/bin, with sudo)
phpxe-desktop setup --uninstall [--system]
phpxe-desktop update [--version v0.1.0] [--force]
                                         Download the newest release (checksum checked) and
                                         replace the installed command
phpxe-desktop update --version v0.1.0 --keep
                                         Keep that version beside the installed one, for apps
                                         that need it (~/.local/share/phpxe-desktop/versions)
phpxe-desktop update --forget 0.1.0      Remove a kept version";

pub fn setup(args: &[&str]) -> Result<()> {
    if args.iter().any(|a| matches!(*a, "--help" | "-h" | "help")) {
        println!("{SETUP_HELP}");
        return Ok(());
    }
    let system = args.contains(&"--system");
    if let Some(bad) = args.iter().find(|a| !matches!(**a, "--system" | "--uninstall")) {
        bail!("{NAME} setup [--system] | setup --uninstall [--system] (not \"{bad}\")");
    }
    if args.contains(&"--uninstall") {
        return uninstall(system);
    }
    let exe = std::env::current_exe().context("can't find this program")?;
    let dest = bin_dir(system)?.join(file_name());
    let already = same_file(&exe, &dest) && !dest.is_symlink();
    let dest = install(&exe, system)?;
    if already {
        println!("{NAME} {} is already installed: {}", env!("CARGO_PKG_VERSION"), dest.display());
    } else {
        println!("{NAME} {} is installed: {}", env!("CARGO_PKG_VERSION"), dest.display());
    }
    after_install(&dest);
    Ok(())
}

fn uninstall(system: bool) -> Result<()> {
    if system && !is_root() {
        bail!("removing it for everyone needs root: sudo {NAME} setup --uninstall --system");
    }
    let dest = bin_dir(system)?.join(file_name());
    if !dest.exists() && !dest.is_symlink() {
        println!("{NAME} isn't installed in {}.", home_short(dest.parent().unwrap()));
        return Ok(());
    }
    crate::platform::remove_file(&dest).with_context(|| format!("can't remove {}", dest.display()))?;
    println!("Removed {}.", dest.display());
    let store = dirs::data_dir().map(|d| d.join(NAME));
    if let Some(s) = store.filter(|s| s.exists()) {
        println!("Your PHP runtimes and settings stay in {} (delete that folder to remove them too).", home_short(&s));
    }
    println!("Apps you built and installed keep working: they don't need {NAME}.");
    Ok(())
}

/// Downloads one file of a release into `dir`: the public address first, then `gh` (a private repository, or one
/// GitHub refuses to an anonymous request). `tag` None = the latest release.
pub fn download(tag: Option<&str>, asset: &str, dir: &Path) -> Result<PathBuf> {
    let to = dir.join(asset);
    let url = match tag {
        Some(t) => format!("https://github.com/{REPO}/releases/download/{t}/{asset}"),
        None => format!("https://github.com/{REPO}/releases/latest/download/{asset}"),
    };
    let curl = Command::new("curl").args(["-fsSL", "--retry", "2", "-o"]).arg(&to).arg(&url).stderr(Stdio::null()).status();
    if matches!(curl, Ok(s) if s.success()) {
        return Ok(to);
    }
    let _ = fs::remove_file(&to);
    let mut gh = Command::new("gh");
    gh.args(["release", "download"]);
    if let Some(t) = tag {
        gh.arg(t);
    }
    gh.args(["-R", REPO, "-p", asset, "--clobber", "-D"]).arg(dir);
    match gh.status() {
        Ok(s) if s.success() && to.is_file() => Ok(to),
        Ok(_) => bail!("can't download {asset} (is `gh auth status` signed in to an account that can see {REPO}?)"),
        Err(_) => bail!("can't download {url}: the repository may be private, and `gh` (GitHub's command line) isn't installed"),
    }
}

/// Checks `file` against its .sha256 (downloaded beside it).
pub fn verify(tag: Option<&str>, file: &Path) -> Result<()> {
    let dir = file.parent().unwrap();
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    let sum = download(tag, &format!("{name}.sha256"), dir)?;
    let want = fs::read_to_string(&sum)?.split_whitespace().next().unwrap_or("").to_lowercase();
    use sha2::Digest;
    let got = hex::encode(sha2::Sha256::digest(fs::read(file)?));
    if want.is_empty() || want != got {
        bail!("{name} doesn't match its checksum: not installing it");
    }
    Ok(())
}

pub fn update(args: &[&str]) -> Result<()> {
    if args.iter().any(|a| matches!(*a, "--help" | "-h" | "help")) {
        println!("{SETUP_HELP}");
        return Ok(());
    }
    let mut tag: Option<String> = None;
    let mut force = false;
    let mut keep = false;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--force" => force = true,
            "--keep" => keep = true,
            "--forget" => {
                let v = args.get(i + 1).context("--forget needs a version, e.g. 0.4.9")?.trim_start_matches('v');
                if !crate::version::valid(&format!("={v}")) {
                    bail!("\"{v}\" isn't a version");
                }
                let dir = crate::requires::versions_dir().join(v);
                if !dir.join(file_name()).is_file() {
                    bail!("{NAME} {v} isn't kept here");
                }
                fs::remove_dir_all(&dir)?;
                println!("Removed the kept {NAME} {v}.");
                return Ok(());
            }
            "--version" => {
                let v = args.get(i + 1).context("--version needs a value, e.g. v0.1.0")?;
                tag = Some(if v.starts_with('v') { v.to_string() } else { format!("v{v}") });
                i += 1;
            }
            other => bail!("{NAME} update [--version v0.1.0] [--force] [--keep] (not \"{other}\")"),
        }
        i += 1;
    }
    if keep && tag.is_none() {
        bail!("--keep needs --version: which version to keep");
    }
    let exe = std::env::current_exe().context("can't find this program")?;
    let system = same_file(&exe, &bin_dir(true)?.join(file_name()));
    if system && !is_root() {
        bail!("it's installed for everyone ({}): sudo {NAME} update", exe.display());
    }
    let tmp = crate::package::TempDir::new("update")?;
    let asset = asset_name();
    eprintln!("Downloading {asset} ({})…", tag.as_deref().unwrap_or("the latest release"));
    let file = download(tag.as_deref(), &asset, &tmp.0)?;
    verify(tag.as_deref(), &file)?;
    crate::platform::make_executable(&file)?;
    let out = Command::new(&file).arg("version").output().context("the download doesn't run here")?;
    let new = String::from_utf8_lossy(&out.stdout).trim().trim_start_matches(&format!("{NAME} ")).to_string();
    if !out.status.success() || new.is_empty() {
        bail!("the download doesn't run here");
    }
    if keep {
        if !crate::version::valid(&format!("={new}")) {
            bail!("the download says its version is \"{new}\"");
        }
        let dir = crate::requires::versions_dir().join(&new);
        fs::create_dir_all(&dir)?;
        let part = dir.join(format!(".{NAME}.part"));
        fs::copy(&file, &part)?;
        crate::platform::replace_file(&part, &dir.join(file_name()))?;
        println!("Kept {NAME} {new}: {}", dir.join(file_name()).display());
        return Ok(());
    }
    let current = env!("CARGO_PKG_VERSION");
    if new == current && !force {
        println!("{NAME} {current} is the newest (--force installs it again).");
        return Ok(());
    }
    let dest = install(&file, system)?;
    println!("{NAME} {current} → {new}: {}", dest.display());
    after_install(&dest);
    Ok(())
}

/// Started with no command from a file that isn't the installed one (a fresh download): offer `setup` once, in the
/// terminal, or in a window when there's no terminal (opened from a file manager). Returns true when it handled it.
pub fn offer() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let Ok(dest) = bin_dir(false).map(|d| d.join(file_name())) else { return false };
    let installed_here = [Some(dest.clone()), bin_dir(true).ok().map(|d| d.join(file_name()))].iter().flatten().any(|p| same_file(&exe, p));
    if installed_here || on_path().is_some_and(|p| same_file(&exe, &p)) {
        return false;
    }
    let version = env!("CARGO_PKG_VERSION");
    let question = format!("Install {NAME} {version} as the `{NAME}` command (in {})?", home_short(dest.parent().unwrap()));
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        print!("This is {NAME} {version}, run from {}.\n{question} [Y/n] ", exe.display());
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).is_err() {
            return false;
        }
        let a = answer.trim().to_lowercase();
        if !(a.is_empty() || a == "y" || a == "yes") {
            println!("Not installed. `{} setup` installs it whenever you like.\n", exe.display());
            return false;
        }
        match install(&exe, false) {
            Ok(dest) => {
                println!("Installed: {}", dest.display());
                after_install(&dest);
            }
            Err(e) => eprintln!("Error: {e:#}"),
        }
        return true;
    }
    offer_dialog(&exe, &question)
}

#[cfg(not(feature = "gui"))]
fn offer_dialog(_: &Path, _: &str) -> bool {
    false
}

#[cfg(feature = "gui")]
fn offer_dialog(exe: &Path, question: &str) -> bool {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    let yes = rfd::MessageDialog::new()
        .set_title(format!("Install {NAME}?"))
        .set_description(format!("{question}\n\nIt's a command-line tool: after this, type `{NAME}` in a terminal."))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    if matches!(yes, rfd::MessageDialogResult::Yes) {
        let (level, text) = match install(exe, false) {
            Ok(dest) => (rfd::MessageLevel::Info, format!("Installed: {}\n\nOpen a terminal and type `{NAME} doctor` to start.", dest.display())),
            Err(e) => (rfd::MessageLevel::Error, format!("It couldn't be installed: {e:#}")),
        };
        let _ = rfd::MessageDialog::new().set_title(NAME).set_description(text).set_level(level).show();
    }
    true
}
