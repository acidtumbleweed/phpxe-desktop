//! What differs between Linux and Windows, in one place, so the rest of the launcher reads the same on both: where
//! this user's private run-time folder is, how an app's control channel is opened and found (a Unix socket here, a
//! loopback port with a key file there), how the PHP server is tied to the launcher's life (a process group with
//! PDEATHSIG, a job object), how processes are named, checked and ended, file modes, the shell, trusted programs and
//! an administrator check. Everything here is small and has the same signature on both systems; the system-specific
//! half lives in unix.rs and windows.rs.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// This system, as release files and runtimes name it: "linux" or "windows".
pub const OS: &str = if cfg!(windows) { "windows" } else { "linux" };

/// The name of a program file here: `phpxe-desktop` on Linux, `phpxe-desktop.exe` on Windows.
pub fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The release file of this program for this computer: phpxe-desktop-linux-x86_64, phpxe-desktop-windows-x86_64.exe
/// (`console` = the console launcher's).
pub fn release_asset(console: bool) -> String {
    format!("phpxe-desktop{}-{OS}-{}{}", if console { "-console" } else { "" }, std::env::consts::ARCH, std::env::consts::EXE_SUFFIX)
}

/// A path made full and real for other programs and pages: `fs::canonicalize`, whose answer on Windows starts with
/// `\\?\` (a "verbatim" path: PHP's realpath, git and a URL don't take it, and `xe-deploy C:\dev\app` arrived as
/// `\\?\C:\dev\app`), without that prefix (`\\?\UNC\server\share` back to `\\server\share`). Comparisons of two
/// canonical paths may keep using `fs::canonicalize`; anything printed, sent or stored goes through here.
pub fn real_path(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let full = std::fs::canonicalize(path)?;
    Ok(if cfg!(windows) { std::path::PathBuf::from(plain_path(&full.to_string_lossy())) } else { full })
}

/// `real_path`'s text work: a Windows path without its verbatim prefix. (On its own so Linux tests cover it.)
pub(crate) fn plain_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// For tests: another process that lives until killed (ping: Windows has no sleep, and timeout needs a console).
#[cfg(test)]
pub fn long_lived_child() -> std::process::Child {
    if cfg!(windows) {
        std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn()
    } else {
        std::process::Command::new("sleep").arg("30").spawn()
    }
    .expect("a process to watch")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn verbatim_prefix_comes_off() {
        assert_eq!(plain_path(r"\\?\C:\dev\xe-developer"), r"C:\dev\xe-developer");
        assert_eq!(plain_path(r"\\?\UNC\server\share\app"), r"\\server\share\app");
        assert_eq!(plain_path(r"C:\dev\app"), r"C:\dev\app");
        assert_eq!(plain_path("/home/me/app"), "/home/me/app");
        let here = std::env::current_dir().unwrap();
        assert!(!real_path(&here).unwrap().to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn control_channel_round_trip() {
        let dir = std::env::temp_dir().join(format!("pxd-ctl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("t.{CONTROL_EXT}"));
        let listener = control_listen(&path, "com.example.test@p").unwrap();
        let server = std::thread::spawn(move || {
            let conn = listener.incoming().next().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut w = conn;
            w.write_all(format!("echo {line}").as_bytes()).unwrap();
            line
        });
        let mut conn = control_connect(&path).unwrap();
        conn.write_all(b"{\"cmd\":\"app.quit\"}\n").unwrap();
        let mut answer = String::new();
        BufReader::new(conn).read_line(&mut answer).unwrap();
        assert_eq!(answer, "echo {\"cmd\":\"app.quit\"}\n");
        assert_eq!(server.join().unwrap(), "{\"cmd\":\"app.quit\"}\n");
        control_close(&path);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn processes() {
        let me = std::process::id();
        assert!(process_alive(me));
        assert!(process_start(me).is_some());
        assert!(!process_alive(u32::MAX - 7));
        assert!(process_start(u32::MAX - 7).is_none());
    }

    #[test]
    fn private_files() {
        let dir = std::env::temp_dir().join(format!("pxd-priv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("k");
        create_private(&f, true).unwrap().write_all(b"x").unwrap();
        assert!(create_private(&f, true).is_err());
        create_private(&f, false).unwrap().write_all(b"yy").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "yy");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let mut b = [0u8; 16];
        random_bytes(&mut b).unwrap();
        assert!(b.iter().any(|&x| x != 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names() {
        assert!(release_asset(false).starts_with("phpxe-desktop-"));
        assert!(release_asset(true).starts_with("phpxe-desktop-console-"));
        assert!(exe_name("phpxe-desktop").starts_with("phpxe-desktop"));
        #[cfg(unix)]
        assert_eq!(exe_name("x"), "x");
        #[cfg(windows)]
        assert_eq!(exe_name("x"), "x.exe");
    }
}
