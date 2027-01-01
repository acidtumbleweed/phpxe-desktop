//! phpxe-desktop: one executable that is both the developer's tool (new, run, build, runtime…) and, with an app
//! appended to it, that app.

// The console launcher (no `gui` feature) leaves the server and windows unused.
#![cfg_attr(not(feature = "gui"), allow(dead_code, unused_variables))]
// On Windows the GUI launcher is a windows-subsystem program: no console window flashes up for an app started from
// the menu. Run from a command prompt it joins that console (`platform::attach_console`, the first thing main does).
#![cfg_attr(all(windows, feature = "gui"), windows_subsystem = "windows")]

#[cfg(feature = "gui")]
mod app;
mod autostart;
mod cache;
mod cli;
mod console;
mod fetch;
mod handover;
mod install;
mod launch;
mod manifest;
mod pack;
mod package;
mod payload;
mod platform;
mod requires;
mod runtime;
mod server;
mod settings;
mod setup;
mod sign;
mod stop;
#[cfg(feature = "gui")]
#[cfg_attr(target_os = "linux", path = "tray/sni.rs")]
#[cfg_attr(windows, path = "tray/win.rs")]
mod tray;
mod version;
mod video;

fn main() {
    platform::attach_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A dialog asked for by this same program before its window opens (install::ask), in a process of its own.
    if let Some(code) = install::dialog_child(&args) {
        std::process::exit(code);
    }
    // The hand-over (handover.rs): what this launcher is, asked by an app file built with an older one…
    if args.first().map(String::as_str) == Some(handover::PROBE) {
        println!("{}", handover::describe());
        return;
    }
    // …and that app file, run with this launcher instead of its own.
    let (exe, args) = match args.split_first() {
        Some((flag, rest)) if flag == handover::RUN_FILE && !rest.is_empty() => (std::path::PathBuf::from(&rest[0]), rest[1..].to_vec()),
        _ => (std::env::current_exe().expect("can't find this program"), args),
    };
    let found = payload::find(&exe);
    if std::env::current_exe().ok().as_ref() != Some(&exe) && !matches!(found, Ok(Some(_))) {
        eprintln!("Error: {} isn't an app file", exe.display());
        std::process::exit(1);
    }
    // An app file whose launcher is older than the installed command's runs through that one (never returns then).
    if matches!(found, Ok(Some(_))) && std::env::current_exe().ok().as_ref() == Some(&exe) {
        handover::maybe(&exe, &args);
    }
    // This computer's settings for apps' windows (settings.rs: the DMA-BUF renderer off with NVIDIA's driver, …),
    // while this process has no other threads; only for an app or `run` (the other commands open no window, and
    // `settings` shows the environment as it is).
    #[cfg(all(feature = "gui", target_os = "linux"))]
    if matches!(found, Ok(Some(_))) || args.first().map(String::as_str) == Some("run") {
        settings::apply();
    }
    let result = match found {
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
