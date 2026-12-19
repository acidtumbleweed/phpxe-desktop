//! Console apps (manifest "kind": "console"): the entry runs in the terminal it was started from, with its arguments,
//! stdin/stdout/stderr and exit code. No server, no windows, no control socket.

use crate::manifest::{Manifest, Places};
use crate::runtime::Php;
use crate::server;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// The code PHP runs: the entry `require`d (a packed app's entry is inside its phar, which PHP can't start by name),
/// with $argv[0] = the command and $_SERVER's argv/argc/script name set as a script started by name would have them.
const BOOT: &str = r#"$e = getenv('PHPXE_ENTRY'); $argv[0] = getenv('PHPXE_COMMAND') ?: $e; $_SERVER['argv'] = $argv; $_SERVER['argc'] = $argc = count($argv); $_SERVER['SCRIPT_NAME'] = $_SERVER['SCRIPT_FILENAME'] = $_SERVER['PHP_SELF'] = $e; unset($e); require getenv('PHPXE_ENTRY');"#;

/// Runs the app's entry with `args` in place of this process (returns only when PHP can't be started).
pub fn run(m: &Manifest, places: &Places, php: &Php, args: &[String], dev: bool) -> Result<std::convert::Infallible> {
    let problems = php.problems(&m.php);
    if !problems.is_empty() {
        bail!("{} can't run with this PHP: {}", m.name, problems.join("; "));
    }
    if places.code == places.app && !places.app.join(&m.entry).is_file() {
        bail!("the app's entry {} doesn't exist", m.entry);
    }
    server::folders(m, places)?;
    let mut c = php.command();
    for (k, v) in &m.php.ini {
        c.arg("-d").arg(format!("{k}={v}"));
    }
    c.arg("-r").arg(BOOT).arg("--").args(args);
    let opts = server::Options { dev, control: Path::new("").to_path_buf(), args: args.to_vec(), profile: None, file: None };
    for (k, v) in server::environment(m, places, "", &opts) {
        c.env(k, v);
    }
    c.env("PHPXE_CONSOLE", "1").env("PHPXE_COMMAND", m.command());
    // PHP takes this process over (same pid, so the version folder's .running mark stays true): signals, the
    // terminal and the exit code are simply PHP's.
    use std::os::unix::process::CommandExt;
    let e = c.exec();
    Err(e).with_context(|| format!("can't start {}", php.binary.display()))
}
