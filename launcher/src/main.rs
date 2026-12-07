//! phpxe-desktop: one executable that is both the developer's tool (new, run, build, runtime…) and, with an app
//! appended to it, that app.

// The console launcher (no `gui` feature) leaves the server and windows unused.
#![cfg_attr(not(feature = "gui"), allow(dead_code, unused_variables))]

#[cfg(feature = "gui")]
mod app;
mod autostart;
mod cli;
mod console;
mod install;
mod launch;
mod manifest;
mod pack;
mod package;
mod payload;
mod runtime;
mod server;
mod setup;
mod sign;
#[cfg(feature = "gui")]
mod tray;
mod version;

/// WebKitGTK's DMA-BUF renderer with NVIDIA's own driver (laptops with Intel + NVIDIA included) leaves windows black
/// or frozen after a while of video, while the page itself keeps running: with that driver loaded, WebKit is told to
/// use its older shared-memory path, unless WEBKIT_DISABLE_DMABUF_RENDERER is already set (0 keeps the new one).
/// Set here, first thing, while this process has no other threads.
#[cfg(all(feature = "gui", target_os = "linux"))]
fn webkit_quirks() {
    let nvidia = std::path::Path::new("/sys/module/nvidia").exists() || std::path::Path::new("/proc/driver/nvidia").exists();
    if nvidia && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
}

fn main() {
    #[cfg(all(feature = "gui", target_os = "linux"))]
    webkit_quirks();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A dialog asked for by this same program before its window opens (install::ask), in a process of its own.
    if let Some(code) = install::dialog_child(&args) {
        std::process::exit(code);
    }
    let exe = std::env::current_exe().expect("can't find this program");
    let result = match payload::find(&exe) {
        Ok(Some(p)) => {
            let r = launch::app_main(p, args.clone());
            if let Err(e) = &r {
                // Started from the menu there's no terminal: say it in a window too.
                #[cfg(feature = "gui")]
                if !args.iter().any(|a| a.starts_with("--")) && std::env::var_os("PHPXE_NO_DIALOG").is_none() {
                    let _ = rfd::MessageDialog::new()
                        .set_title("This app can't start")
                        .set_description(format!("{e:#}"))
                        .set_level(rfd::MessageLevel::Error)
                        .show();
                }
            }
            r
        }
        Ok(None) => cli::main(args),
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}
