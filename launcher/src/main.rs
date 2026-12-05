//! phpxe-desktop: one executable that is both the developer's tool (new, run, build, runtime…) and, with an app
//! appended to it, that app.

mod app;
mod cli;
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
mod version;

fn main() {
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
                if !args.iter().any(|a| a.starts_with("--")) {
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
