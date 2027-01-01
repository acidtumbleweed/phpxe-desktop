# phpxe-desktop: notes for Claude

Desktop apps built with phpxe (and xepress): one executable file per app. Rust launcher (launcher/, tao + wry, the OS
webview: WebKitGTK 4.1 on Linux, WebView2 on Windows) + PHP's built-in server + a PHP library (php/src, composer
`acidtumbleweed/phpxe-desktop`). Linux first; Windows under way (below); macOS later. README.md has the map and every
manifest key.

- **Where the systems differ = `platform/`** (`mod.rs` picks `unix.rs` or `windows.rs`; the same functions on both):
  the control channel (`control_listen/connect/close`, `ControlListener/Stream`, `CONTROL_EXT`, `control_paths_of`),
  private files and dirs (`private_dir`, `create_private`, `make_executable`, `file_mode`), `is_admin`,
  `trusted_program`, `random_bytes`, `exec` (Unix exec; Windows: run the child, pass its exit code, Ctrl-C left to it),
  `replace_file` (rename; Windows moves an open target aside first), `real_path` (`fs::canonicalize` without the
  `\\?\` Windows puts in front: use it for any path that is printed, sent to PHP or a page (`open_url`, the app dir,
  `runtime add`) or stored; plain `canonicalize` only to compare two paths), `project_command` (a manifest's
  `build.before`/`dev.run` command: the shell in the app's folder with the app's PHP first on the PATH, since such
  commands say `php` or run Composer's proxies and a Windows install has no php on the PATH; on Windows a leading
  `vendor/bin/x` is written with backslashes for cmd), `shell` (`sh -c` / `cmd /C`), `quiet` (Windows:
  CREATE_NO_WINDOW for helper commands), the PHP server's lifetime (`server_command`/`server_started`/`stop_server`:
  Linux setpgid + PDEATHSIG + SIGTERM/SIGKILL of the group; Windows a job object that kills on close), processes
  (`process_alive`, `process_start` (a RUNNING process's start time: on Windows None once it ended, though a handle
  held by whoever started it keeps the process object and its times around), `terminate`, `spawn_detached` (`shell.start`:
  setsid / a new process group outside the server's job, no console, a thread reaps it)), `OS`, `exe_name`
  (".exe"), `release_asset`, `redirect_output`
  (keep_log: dup2 / SetStdHandle), `crash_notes` (Linux: the fatal-signal handler; Windows: nothing), `attach_console`
  (first thing in main; the Windows window launcher joins the parent's console when the standard handles are empty).
  Nothing outside it may `use std::os::unix`, `libc` or `windows_sys` (`app/win.rs` uses the `windows` and
  webview2-com crates for WebView2 itself, nothing else). Windows-only there: `start_menu_dir`, `program_files`,
  `shortcut` (.lnk via PowerShell), `add_to_user_path`, `run_at_login` (HKCU Run), `icon_file` (PNG → .ico),
  `app_user_model_id` (the taskbar's grouping id, set before the first window).
  **Windows control channel**: TCP on 127.0.0.1 (an ephemeral port) + a file `<hash>.control` in
  `%LOCALAPPDATA%\phpxe-desktop\run` (lines: `127.0.0.1:port`, a 48-hex key, the label `id[@profile]`, the pid); a
  client writes the key line first (`admit`, 5 s), anything else is dropped; `php/src/Desktop.php` does the same.
  **Windows layout**: apps in `%LOCALAPPDATA%\phpxe-desktop\apps\<id>` (`<command>.exe`, `<id>.ico`), commands as
  `bin\<command>.cmd` shims (the tool itself `bin\phpxe-desktop.exe`, the folder put on the user PATH), a Start Menu
  `.lnk`, autostart = the Run key + `autostart\<id>.txt`; `--system` = `Program Files\phpxe-desktop`. File types =
  `register_file_types`/`unregister_file_types` (Software\Classes under HKCU, HKLM for `--system`, through the
  registry API: `<id>.<ext>` program ids with label/DefaultIcon/shell\open\command `"<exe>" "%1"`, the extension's
  default only when free + OpenWithProgids always, `SHChangeNotify`); what was made is in installed.json `registry`
  (`class:<progid>`, `ext:<.ext>|<progid>|new|default|openwith`) so uninstall takes back exactly that. Runtimes: `bin\php.exe` + the DLLs beside it, `ext\php_<name>.dll`; target `x86_64-windows`
  (`pack::target`, `fetch::target`). **Checks**: `cargo check --target x86_64-pc-windows-gnu` (the window launcher)
  and `--no-default-features` (the console one) must both pass (gcc-mingw-w64 links the console one; the window one
  only type-checks here: webview2-com-sys links WebView2's static loader on MSVC alone, so Windows GUI binaries are
  built on windows-latest), and CI's `windows` job builds both (MSVC; the window launcher into `target/gui`), runs
  both sets of unit tests and `tests/e2e-windows.ps1` (a static PHP from dl.static-php.dev: runtime pack, a console
  app built, run, installed, stopped, uninstalled, `setup`; with `-Gui`: a window app built, started, its window
  title = the page's `<title>`, its `.control` file, stopped through `stop`, exit 0, then `--install` with a file type
  (the registry entries checked) and `--uninstall`). Wine doesn't run in the dev container; the Windows files are only
  exercised in CI.

- **docs/WINDOWS.md** = the Windows guide for people (install/update, folders, making apps there, and every security
  block met so far with its symptom, cause and way past: Smart App Control, SmartScreen, antivirus quarantine of the
  static php.exe, ransomware guards, per-program firewalls). A new Windows-only behaviour, folder or failure we learn
  of goes there (its table of messages too); the apps' READMEs link to it instead of repeating it.

- **One binary, two roles**: `main.rs` looks for a payload at the end of its own file (`payload::find`: trailer
  `[zip len u64 LE][sha256][PHPXEAP1]`): with one it's that app (`launch::app_main`), without it's the CLI (`cli.rs`).
  `build` = this launcher's own bytes (`payload::launcher_bytes`) + a zip of `app/…` (+ `runtime/…` when bundled).
- **Hand-over** (`handover.rs`): an app file (GUI launcher) probes the installed command (`setup::bin_dir` user, then
  system; trusted = owned by the user or root, file and folder not group/other-writable) with `--phpxe-launcher` (JSON
  version/gui/handover) and, when it's newer and `^` its own version, `exec`s `<command> --phpxe-run-file <file> args`
  (env `PHPXE_HANDED_OVER`; off with `PHPXE_NO_HANDOVER=1`). main.rs answers both. So code run inside an app must use
  the payload's `file`, never `current_exe()`, for the app file (current_exe may be the installed command). A change
  to what `--phpxe-run-file` means bumps `handover::HANDOVER`. e2e: a stand-in command in tests/e2e.sh.
- **Manifest** = `manifest.rs` (`phpxe-desktop.json`, serde camelCase, `deny_unknown_fields`): a new key = a field
  there + `check()` if it can be wrong + the README table (+ `examples/hello` if the template should show it).
  Placeholders in env/mounts/folders = `Places::expand` ({data} {cache} {app} {home} {downloads} {version} {hash}).
- **Unpacking**: `~/.cache/<id>/versions/<hash16>/` once (`.complete`); a bundled `runtime/` goes to the shared
  `~/.cache/phpxe-desktop/runtimes/<id16>/` (id = hash of its entries' names/sizes/CRCs, `payload::runtime_id`), named in the
  version folder's `.runtime` (`runtime_of`; an older folder's own runtime/ still works), unpacked again if cleared, and
  swept when no version folder names it (`sweep_runtimes`); `.running` lines ("pid start-time", `payload::mark_running`;
  a pid alone from older launchers) keep a version folder from being removed by a newer one and say an app is running
  (`payload::users/in_use`, `cache::users/running`, `info --json` `running`: a pid given out again to another process
  doesn't count); two starts at once each unpack into a tmp folder and the loser keeps the winner's (never
  remove a complete folder in `unpack`: another copy may be running from it). Never write into it at run time: data = `{data}` (~/.local/share/<id>), cache = `{cache}`.
- **PHP**: bundled = `runtime/` (`runtime::bundled`: `-n`, or `-c php.ini -d extension_dir=ext` + `PHP_INI_SCAN_DIR=`
  + `LD_LIBRARY_PATH=lib` for packed ones); system = `runtimes.json` (user over /etc, or `$PHPXE_RUNTIMES`; default
  first, else newest that fits; probes cached in ~/.cache/phpxe-desktop/probes.json). Requirements = `Php::problems`
  (version ranges in `version.rs`, same rules as xepress plugin `requires`). Runtimes to bundle live in
  ~/.local/share/phpxe-desktop/runtimes (`package::stored`): `runtime pack` (`pack.rs`: binary + ini-loaded extensions in
  order + ldd libraries minus glibc's) or `runtime import/fetch` (static ones from the public phpxe-runtimes repo's
  `index.json`, `fetch::INDEX`; the old `runtimes` release only when the index can't be read). **Fetched** apps
  (`fetch.rs`, build.mode `fetched`, window apps): the zip holds `fetch.json` (the pinned index entry) and no
  `runtime/`; `launch::php_for` takes the newest local runtime that fits (`fetch::local`: shared runtimes + the store,
  never system PHPs; `runs_here` = the arch's linux target, any libc suffix), else downloads the pin (curl, sha256) into
  the shared root as `<sha256[..16]>`, and writes that name in the version folder's `.runtime` (so the sweep keeps
  it). `--phpxe-prefetch` gets it ready; uninstall never downloads. `PHPXE_RUNTIMES_INDEX` = another index (tests:
  a file). e2e: "fetched PHP" in tests/e2e.sh. **Builds for another system** (`build --target`, `fetch::TARGETS`,
  `BuildOptions.target`/`Built.target`): the launcher = the release file of this version for that system
  (`package::asset_for(console, target)`, `release_launcher_file`: `$PHPXE_LAUNCHERS/<asset>` first, else downloaded +
  `.sha256` into ~/.cache/phpxe-desktop/launchers/<asset>-<version>; `console_launcher()` uses the same for this
  system after PHPXE_CONSOLE_LAUNCHER), the runtime must be made for it (`fetch::target_fits(rt.target, target)`;
  `runtime_folder(source, m, target)` filters the store and refuses this computer's, `fetch::choose(…, target)` pins
  without downloading, `runtime import` stores a foreign runtime without running it, `runtime fetch --target`),
  `dist/<command>.exe` for windows targets, protect uses this computer's PHP. e2e: "built for another system".
- **Server** (`server.rs`): `php -S 127.0.0.1:<port> -t docroot router.php`, own process group + PDEATHSIG, port
  stable per id (`stable_port`) so the webview's storage stays, workers 4. **Windows = a pool** (`pooled()`: PHP's
  PHP_CLI_SERVER_WORKERS needs fork, so one server answered one request at a time there): one `php -S` per worker on
  ports of their own + `Door` (the launcher listens on the window's port and passes each connection, bytes untouched,
  to the server with the fewest open; threads), `Server.children`, `stop` closes the door; env `PHPXE_PORT` = the
  window's port (router.php's Host check uses it, not SERVER_PORT, which is a pool member's); `PHPXE_SERVER_POOL=1|0`
  forces it on any system (on Linux each member then also forks PHP's own workers: only for tests). Apps never read
  `$_SERVER['SERVER_PORT']`: the Host header or PHPXE_PORT. `assets/router.php`: Host check, token
  (`?__phpxe=` → HttpOnly cookie → 303), mounts (realpath inside; html/svg/xml get `CSP: sandbox`), docroot files
  (never .php, never a hidden segment but .well-known/), else the entry. `$serve` = ETag/Last-Modified → 304, one
  Range → 206 (416), HEAD, nosniff. It
  loads `Desktop.php` (copied to `{cache}/run/` by `support_files`). Env for PHP = `server::environment` (PHPXE_*).
- **Windows** (`app/mod.rs`, the same on every system: tao event loop with `UserEvent`s, `App::command`, the control
  thread; what differs is the `ui` module = `app/gtk.rs` on Linux, `app/win.rs` on Windows, picked by `cfg_attr(path)`:
  one interface implemented twice: `Shared` (the web context), `prepare`/`started` (before/after the event loop),
  `PageParams` + `build_page(shared, window, params, configure)` (the core's closure adds the cross-platform wry chain,
  ui builds it and wires the system's web view: Ready, staying on the app, the token rejoin, the hung-page watch,
  shortcuts, the bar and its `Views`), `Page` (derefs to the wry WebView; `tick()`, `resized()`), `Views`
  (open/has/show/close/load/back/forward/reload/stop/zoom/move_to/list/devtools/set_bar/resized/tick/count),
  `add_bar`, `keep_layer`, `Shortcuts`/`parse_shortcuts`, `message_box`, `file_dialog`. Shared helpers stay in the
  core: `split_shortcut` (modifiers + one key; GTK names the key for `accelerator_parse`, Windows maps it to a
  virtual-key code), `rejoin_url`, `filters`, `stays_in_app`, `Crashes`/`crash_page`. A new window-side feature =
  both files, or the core when wry has it). **Linux** (`gtk.rs`): WM_CLASS/prgname = the app id (the menu entry's
  StartupWMClass), but the GTK application id (a D-Bus name: a second process with it just exits) only for the installed
  copy of a single-instance app, never in `run` (a dev copy must start beside the installed one: xe-developer running
  its own clone) or for multi-instance apps; each window a wry WebView (`build_gtk` into
  `default_vbox`), one `WebContext` (data in `{cache}/webview`). **Windows the OS** (`win.rs`): the application user
  model id = the class; every page and view is a child of its tao window with bounds from `Layout` (the bar page at
  the top, views below; set again on `WindowEvent::Resized`, `window.setBar`, full screen); WebView2 events through
  webview2-com handlers (ContentLoading = Ready, NavigationStarting = stays_in_app (IsRedirected = only stopped),
  WebResourceResponseReceived = the 403 rejoin, ProcessFailed = reload or the crash page, AcceleratorKeyPressed on the
  controller = shortcuts (modifiers from GetKeyState), ContainsFullScreenElementChanged = `UserEvent::ViewAsk
  Fullscreen` (the core makes the window full screen and hides the bar), WindowCloseRequested = `ViewAsk::Close`);
  a hung page (the `"0"` script unanswered for HUNG_FOR) is reloaded (no call ends a page's process); pop-ups keep
  their opener through wry's `NewWindowResponse::Create` with a view made in the opener's environment (`kind` popup
  only with a size/position, else link); `thirdPartyCookies` is a no-op; `keep_layer` nothing (tao asked at creation). `fit_to_screen` (after a window is built, not for a maximised/full-screen first window): Windows gives a window the size asked for even when its screen's work area (`GetMonitorInfoW` `rcWork`: without the taskbar) is smaller, so it's cut to it and moved inside (`fit_rect`, in the core, tested); GTK's is a no-op (window managers do it). **Desktop windows** (`window.open` option `desktop` =
  frameless + transparent + layer below + all workspaces + skip taskbar/pager + unfocused, each also alone; `Win.desktop`):
  no manifest min size, the layer asked again 400 ms after showing (openbox loses it otherwise), `show()`/`target()`
  prefer the app's own window over them; `window.move/bounds/drag/setLayer`, event `window.moved` (logical px);
  manifest `window.backend` (x11|wayland → `gdk::set_allowed_backends` before the first window) and
  `background.onStart` (a path GET with the token cookie once the server answers, `start_hook`). **Browser windows** (`window.open` with `browser`, `browser_url` = http(s) only, `Win.browser`): another site shown as it is, no bridge (bridge.js checks the origin, no key), devtools on, title follows the page, never what `show()`/`target()` prefer. **Windows open hidden** and show at the page's load Committed (`UserEvent::Ready`, else after `SHOW_ANYWAY`): a WebKitGTK view drawn before its web process is up blocks the UI thread up to 500 ms per window waiting for a first frame (three windows = 1.5 s before any page loaded); keep new windows hidden until then, and ask the layer when shown (`keep_layer`); `window.focus` on a window not shown yet waits for it (`focus_when_shown`: GTK's present() would show it blank). **Hung pages restart** (`watch_page`, the webkit2gtk
  crate for the WebKitGTK calls): a `run_javascript("0")` check every `CHECK_EVERY`, unanswered for `HUNG_FOR` (or
  WebKit's own is-web-process-responsive false that long) = `terminate_web_process`; web-process-terminated = `reload`,
  but the third end within `CRASH_WINDOW` (`Crashes`) = `crash_page` through `load_alternate_html` (what happened, the
  log, the settings to try, a link to load it again), never a loop. **The launcher's own output is kept** (`keep_log`,
  from `launch` for installed apps, never `run`): stdout/stderr that aren't terminals (`IsTerminal`) go to
  `{cache}/logs/launcher.log` (`platform::redirect_output`; turned over past 2 MB; `LOG_FILE` names it on the crash
  page) after a "---- <app> started <date_time>" line, so a window started from the menu or by another app leaves its
  last words somewhere; `crash_notes()` (every launch; `platform::crash_notes`) gives SIGSEGV/BUS/ILL/FPE/ABRT a
  handler on Linux that writes the signal and glibc's `backtrace_symbols_fd` stack to fd 2, then re-raises
  (`SA_RESETHAND`): the log tells WebKit from a driver from GStreamer. **Video** = `video.rs`:
  the GStreamer plugins web video needs (`NEEDS`: vpx, isomp4 (good), videoparsersbad (bad), libav), found in the
  GST_PLUGIN_* folders + the distribution's; `doctor` and `info --json` `video` report `missing`/`install` in the
  package names of the package manager on the PATH (`DISTROS`: apt, dnf, pacman, zypper; libav isn't in Fedora's or
  openSUSE's own repositories); install.sh installs `video_pkgs` (and `have_video` checks the plugin files). **Settings for app windows** (`settings.rs`, ~/.config/phpxe-desktop/settings.json or $PHPXE_SETTINGS; edited by xe-control through `settings set/env`): `apply()` in main before any thread, only for an app or `run`; options dmabuf (auto = off with NVIDIA's driver: black/frozen video windows), compositing, hardwareVideo (GST ranks), backend, `env` (only `ENV_PREFIXES`); a variable already in the environment wins; `applied()` names are removed from PHP's environment (server.rs) so its children see the computer's own. A new option = a field + a `plan()` branch + `command` set + README table + xe-control. `info --json` = what xe-control shows (keep its keys stable; `apps` = `apps_json()`: installed apps' requires + PHP fit, from each file's manifest). Page → `window.phpxe` (`assets/bridge.js`, injected
  only on the app's origin, top frame) → ipc → `App::command`. WebKit gives the ipc handler to EVERY frame, so each
  window has a `key` (`Win.key`, put into bridge.js as `__KEY__`) and a message without it is dropped: a new bridge
  call must go through `call()` (which sends `key`). PHP → control channel (`launch::control_path`: on Linux a socket
  in $XDG_RUNTIME_DIR, 0600, short name; Windows: see platform/; JSON lines with the run's token; `app.activate` (a
  second start) and `app.quit` (`phpxe-desktop stop <id> [--json] [--force]`, `stop.rs`: every process in `.running`
  asked through its channel (the profile's from its cmdline), then `platform::terminate` (SIGTERM, --force SIGKILL;
  Windows TerminateProcess); xe-control's Stop) without one)
  → the same `App::command` with `trusted = true`. **A new command** = a branch in `App::command` + bridge.js (if
  pages get it) + `Desktop.php` (if PHP gets it) + README tables + the e2e app. Pages may never open files/programs
  (`shell.open` is http(s)/mailto for them, `shell.start` refuses them); keep that line. `shell.start` (`Desktop::Start`)
  is how an app starts another program that outlives it (xe-market starting an app, xe-developer's jobs): PHP's own
  children die with the app on Windows (the server's job object). `php/src/Places.php` = where the tool keeps things
  on this system for apps that look after other apps (roots, bin/apps dirs, `Installed($id)`, `Command()`, `Which`,
  `Null`, `Target`): a new folder the launcher uses that such apps need = a method there, on both systems.
- **Opening at a page**: `--phpxe-page=/path` / `--page=` (`launch::page_option`, `app_page` = a path of the app
  only): the first start's `start`; a second start's `app.activate` → `App::go_to` (main window `load_url`, then
  `show`). `Server::first_url` keeps a `#fragment` after the token. **Every app window loads through the token** (`App::open` → `first_url` for app paths: a desktop window opened at login, before any main window, has no cookie yet). A window that loses the cookie anyway (a reload or restarted page process) gets the router's 403 marked `X-Phpxe-Token: missing` and loads the same address again through the token (`rejoin_on_lost_token`, at most every 5 s); e2e `/forget` in tests/e2e/page. **App windows stay on the app** (load-changed in `App::open`, `stays_in_app`): a navigation off the app (link, script) is stopped and opened in the browser; a redirect off it is only stopped; browser windows are exempt. e2e: tests/e2e/page (also an open redirect).
- **Profiles** (`--phpxe-profile=<name>` / `--profile=`, `launch::profile_option`, `valid_profile`: `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`): the
  same app as a separate instance: `control_path(id, dev, profile)` and `stable_port` include it, prgname/program class
  = `<id>.<profile>` (never `with_app_id`), the `WebContext` folder = `{data}/profiles/<name>/webview` (`Places::profile_dir`;
  the plain app keeps `{cache}/webview`), window icon from that folder's icon.png, env `PHPXE_PROFILE`/`PHPXE_PROFILE_DIR`
  (`Desktop::Profile/ProfileDir`), `app.info` `profile`/`profileDir`/`class`, the notify hint names `<class>.desktop` when the
  app wrote one. The app's own file is `PHPXE_APP_FILE` (`Desktop::AppFile`, `app.info` `file`; none in `run`), so it
  can start itself with a profile. xe-web runs one per wrapped site.
- **Views** (tabs; `ui::Views`, the GTK one in `app/gtk.rs` region Views): `window.open(url, {bar: h})` packs the app's page as a bar over a `gtk::Stack` (`Win.views`, widget name = the window's label), and views are
  plain `webkit2gtk::WebView`s in it (widget name = "view-N", `NEXT_VIEW`; made by `new_view` in the shared WebKit
  context `App.webkit`, taken from the first window's page since wry keeps its context private; no bridge, devtools only
  in dev). Commands `view.open/show/close/load/back/forward/reload/stop/zoom/move/list/devtools`, `window.setBar` (which also gives
  a plain window a bar and stack through `give_bar`: an app's first window). **The bar is a `gtk::ScrolledWindow`**
  (policy external, widget name "bar", `bar_of`) holding the page, with the bar's height as its size request: WebKit's
  view reports the height it has as its natural height, and a box gives a child its natural height whenever there's
  room, so a bare page that once filled the window (an app's first window, any window once maximised) took the room
  back from the views; the scrolled window ignores its child's natural size. `window.setBar` sizes or hides (0) that
  wrapper; a page's own full screen hides it and shows it again only if it was shown (name "bar-fullscreen" meanwhile). Events
  to the bar page through `UserEvent::View {label}` (`tell` finds the window from the view's stack name, so `view.move`
  needs no bookkeeping): `view.title/url/loading/icon/fullscreen/closed/newWindow`. `create` (window.open/_blank) makes a
  **related** view (`related_view`: the pop-up keeps its opener) and a middle/Ctrl click (`decide-policy`) a fresh one,
  both hidden, told as `view.newWindow {view, url, new}`: the page shows, moves or closes it. Full screen hides the bar
  (`bar_of`). `shortcuts: [...]` → `parse_shortcuts` → `accelerator()` → `gtk::accelerator_parse`, kept in `Win.shortcuts`
  (an `Rc<RefCell>` the key-press handler reads, so `window.setShortcuts` replaces them), matched in the GTK window's
  key-press-event before the focused widget sees it → `window.shortcut {key}`. `view.newWindow` carries `kind`
  (popup | link). On Windows (`app/win.rs`) a view is a hidden WebView2 child shown one at a time (`Inner.shown`),
  its state for `view.list` kept from its events, its events told through `Entry.place` (the `Views` it's in now, so
  `view.move` needs no bookkeeping either). e2e: "views" in tests/e2e/app.
- **The tool installs itself** (`setup.rs`): `setup` copies the running file to ~/.local/bin (or /usr/local/bin,
  `--system`) by temp name + rename, `update` = `download()` (public URL, then `gh`: the repo is private) + `verify()`
  (.sha256) + the same install; no command from a file that isn't the installed one = `offer()` (tty prompt, else an rfd
  dialog). `install.sh` = the one-command installer (curl | bash: distro libraries, the
  command + PATH lines, xe-market, xe-control and xe-widget (`install_app`; xe-widget's autostart stays the person's choice) checked against `market_keys` and pinned in xe-market's settings, `--dev` tools; keep it
  shellcheck-clean and its questions on /dev/tty). `install.ps1` = the same for Windows (`irm … | iex`: WebView2 from
  Microsoft's bootstrapper when the EdgeUpdate client key has no `pv`, `phpxe-desktop-windows-x86_64.exe` + `.sha256`
  → `setup`, the apps' `<name>-windows-x86_64.exe` + `.sig` through `verify --public` with the same keys, keys in
  `%APPDATA%\com.acidtumbleweed.xemarket\settings.json`, `-Dev` = winget Git.Git / Rustlang.Rustup /
  Microsoft.VisualStudio.2022.BuildTools + `runtime fetch`/`runtime add` + Composer as `bin\composer.cmd`); it never
  `exit`s (under `iex` that closes the window: `Fail` throws `$stopped`), helpers first, `Main` last; parse-check it
  with PowerShell's `Parser::ParseFile` (pwsh runs on Linux; the install itself only on Windows). `runtime fetch` uses the same `download()`. `new` = `TEMPLATES` (hello,
  todo: examples/* via include_str!; `personalise()` swaps name/id/slug) + `composer install`.
- **Dialogs** run on the UI thread (`ui::file_dialog`, `ui::message_box`: `dialog.*` and `fatal`). Linux:
  `gtk::FileChooserNative` and `gtk::MessageDialog`, never rfd's once the event loop runs: rfd hands them to a GTK
  thread of its own and waits, but only tao's thread can run what it queued (the window froze for good). Before the
  loop (the install offer) rfd's GTK thread keeps GTK's main context and tao panics, so those go through `install::ask`
  (a child process of the same file, `--phpxe-dialog`); rfd is only for processes with no event loop. Windows: rfd's
  own dialogs (the system's, run on this thread, `set_parent` the window) are fine everywhere.
- **Protect** (`build.protect` / `--protect`: none | strip | pack; `package::protect_code` + assets/protect.php run with
  the app's PHP): a staged copy, PHP stripped (`php_strip_whitespace`), pack = everything but the manifest and icon in
  `app/app.phar` (gz) + `phar`/`zlib` added to the packaged manifest's extensions. At run time `Places::packed()` sets
  `places.code` = `phar://…/app.phar` (PHPXE_APP_ROOT/DOCROOT/ENTRY, `{app}`); `places.app` stays the real folder
  (icon, cwd, `-t`). router.php serves phar docroots without realpath (rejects `.`/`..` segments) and never chdirs
  into a phar; install hooks are `require`d. No opcache bytecode shipping (phar files aren't file-cached; paths baked).
- **Signing** (`sign.rs`): Ed25519 (ed25519-dalek), key file = hex seed (0600) + `.pub`, or env PHPXE_SIGNING_KEY
  (`env`); `<file>.sig` = header, key, sha256, sig over "phpxe-desktop signature v1\n<sha256>\n" (hex; PHP sodium
  verifies it). `key new|public|endorse`, `sign`, `verify`, `build --sign`. Backup keys: `endorsed-by <key> <sig over "phpxe-desktop key
  endorsement v1\n<signer>\n">` lines in the .sig (from env PHPXE_SIGNING_ENDORSEMENTS + `<key file>.endorsements`,
  checked when signing); `verify` accepts a signer the given key endorsed. xe-market pins each app's keys.
- **Install** (`install.rs`; Linux: copy + `~/.local/bin` symlink + .desktop (`exec_quote`) + hicolor icon + mime
  XML; Windows: copy + `.cmd` shim + .ico + Start Menu .lnk, `places_of` per system), all listed in `installed.json` (+ the app's `name`, `requires` and `offers` (manifest: what it offers other apps by their id, e.g. xe-widget's
  widgets, read without starting it), read by xe-market/xe-control/xe-widget; script.php writes the same) so `--uninstall` removes exactly those; **requires** (`requires.rs`: `phpxe-desktop` = the command on the
  PATH, else app ids via `installed_id`) is checked by `doctor` and noted at start, never fetched here (stores do); side copies of the command = `requires::stored()` in `<data>/phpxe-desktop/versions/<v>/` (`command_for` → first on the app's PATH + PHPXE_DESKTOP_COMMAND in `server::environment`; `info --json` `commands`); `--system` = /opt + /usr/local (root).
- Tests (must stay green): `cd launcher && cargo test`; `tests/e2e.sh launcher/target/release/phpxe-desktop` (needs
  xvfb-run, dbus-launch, php: builds tests/e2e/app, runs every bridge/control call, install/uninstall, a bundled PHP;
  with xdotool + dunst, `tests/e2e/session.sh` also answers message boxes and file dialogs by title and checks notifications).
  Screenshots: `xvfb-run -a -s "-screen 0 1200x800x24" bash -c 'dbus-launch --exit-with-session <app> & sleep 8;
  import -window root out.png; kill %1'`. Never `rm -rf $HOME` in tests: point HOME at a temp folder.
- **Console apps** (`kind` console, `console.rs`): the entry `require`d by `php -r` (works inside a phar) with the
  launcher `exec`ing into PHP (same pid: signals, tty, exit code are PHP's). Cargo feature `gui` (default) = tao, wry,
  rfd, notify-rust, arboard, open, percent-encoding + app/ and tray/, with gtk + webkit2gtk on Linux and
  webview2-com + windows + tray-icon on Windows (per-target dependency tables in Cargo.toml); `--no-default-features` =
  the console launcher (release asset
  `phpxe-desktop-console-<os>-<arch>[.exe]` = `platform::release_asset`, `package::console_launcher`, env
  PHPXE_CONSOLE_LAUNCHER). GUI-only code is `#[cfg(feature = "gui")]`; check both builds (and the Windows console
  target). Launcher options are `--phpxe-*` (`launch::split_options`; window
  apps also take the bare ones). build.mode `script` = assets/script.php (its own unpack, version ranges and console
  install, kept in step with payload.rs, version.rs and install.rs) + a stored zip + the trailer.
- **Background apps** (manifest `background`, `localApi`): `tray/sni.rs` (Linux; `tray/win.rs` on Windows = the
  tray-icon crate's notification-area icon with an Open/Quit menu, `shown()`/`seen()` always true; picked by
  `cfg_attr(path)` in main.rs) = our own StatusNotifierItem + com.canonical.dbusmenu
  over gio (no tray crate on Linux: tray-icon/ksni added 1.3 MB); made even before org.kde.StatusNotifierWatcher exists
  (at login the panel often starts after the apps; it registers whenever one appears, `Tray::shown()` = one has it now,
  `App::has_tray()`); started at login with no panel yet = no window for `TRAY_WAIT` (env PHPXE_TRAY_WAIT), then minimised, `PHPXE_NO_TRAY` off. D-Bus replies are tuples: build them with
  `Variant::tuple_from_iter` (a Rust tuple holding a Variant serialises as `(v)`). `Manifest::keeps_running()`, over which
  `App::keep_override` (`app.keepRunning`, `Desktop::KeepRunning`: an app's own setting, per run) wins; app.rs hides
  instead of exiting / minimises without a tray. **A keep-running app whose icon a panel has shown never ends because the watcher
  went away** (GNOME's lock screen unloads the AppIndicator extension, a shell/panel restart): the loop's last-window
  rule asks `App::tray_seen()` (`Tray::seen()`: shown at some point this run), not `has_tray()`; the icon registers again
  when a watcher is back and a second start shows the app meanwhile. A tray no panel ever showed still ends with the
  last window. Every end says why on stderr (`App::leaving`). `background.timer` = `get_path` every `minutes` on a thread (as `start_hook`). `autostart.rs` = XDG autostart (`--phpxe-background`, off =
  `Hidden=true`, only removed with its marker; Windows: the Run key). Local API: `server.rs` advert (0600, temp + rename,
  pid-checked removal; Windows: `%LOCALAPPDATA%\phpxe-desktop\run\services`, no owner check) + router.php (secret
  header, no `Origin`, only the prefixes; `PHPXE_LOCAL_API`) + `php/src/LocalApi.php`.
  e2e: `tests/e2e/background-session.sh` with `tray-host.py` (a stand-in watcher; needs python3 gi).
- **Cache parts** (`cache.rs`, `phpxe-desktop cache <id> [--json] [--clear a,b]`, xe-control's Clean up): `copy`
  (versions/ + run/: clearing = a fresh unpack at the next start, xe-control's Repair), `web` (webview's `WEB_CACHE`
  folders), `logs`, `app:<path>` per manifest `cache` entry (`CacheEntry`; never a `CACHE_RESERVED` name; copied into
  installed.json, `declared()` re-checks it), `site` (the rest of webview/: sign-ins, settings; `keep`), `other`
  (`keep`). Nothing clears while a version folder is `in_use`; paths never leave the cache folder. `info --json` apps
  carry `icon` (the installed hicolor file; the .ico on Windows), `running` and `fileFound`.
- Keep the release launcher small (profile.release: opt-level s, lto, strip, panic abort); it's in every app. On
  Windows the window launcher is `windows_subsystem = "windows"` (main.rs): no console window for apps; the first
  statement of main is `platform::attach_console()` so `phpxe-desktop.exe build …` from a prompt still prints there.
