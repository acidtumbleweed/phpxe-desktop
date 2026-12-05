This chapter gets your computer ready to make phpxe-desktop apps: the system libraries, PHP and Composer, and the `phpxe-desktop` tool itself. It takes about five minutes, or longer if you build the tool from source.

> **Note:** To *run* an app someone gives you, a computer only needs WebKitGTK 4.1, which every Ubuntu desktop already has. Everything below is for *making* apps.

## 1. The libraries and PHP

On Ubuntu or Debian:

```bash
sudo apt update
sudo apt install -y libwebkit2gtk-4.1-0 libgtk-3-0 php-cli php-mbstring php-sqlite3 php-xml php-zip unzip composer
```

| Package | Why |
|---|---|
| `libwebkit2gtk-4.1-0`, `libgtk-3-0` | The window and the webview that shows your pages. |
| `php-cli` | Runs your app while you develop it, and is what `runtime pack` bundles later. PHP 8.2 or newer. |
| `php-mbstring`, `php-sqlite3`, `php-xml`, `php-zip` | Extensions most apps (and Composer) want. |
| `composer`, `unzip` | Installs phpxe and the PHP library into your app. |

Check PHP's version with `php -v`. If your distribution has an older one, add a newer PHP first (on Ubuntu, `ppa:ondrej/php`).

## 2. The phpxe-desktop tool

The tool is a single program called `phpxe-desktop`. It's also the launcher that ends up at the front of every app you build. There are two ways to get it.

### From a release (quickest)

Each release on GitHub has a ready-made launcher for each kind of processor:

| File | For |
|---|---|
| `phpxe-desktop-linux-x86_64` | Ordinary PCs and laptops (Intel and AMD). |
| `phpxe-desktop-linux-aarch64` | 64-bit ARM: Raspberry Pi 4 and 5 with a 64-bit OS, ARM laptops and servers. |

`uname -m` tells you which one you need (`x86_64` or `aarch64`).

The repository is private, so download with the GitHub CLI (`gh`), signed in as someone who can see it. Then check the download against its checksum, make it executable, and put it where your shell finds programs:

```bash
mkdir -p ~/.local/bin && cd ~/.local/bin
gh release download v0.1.0 -R acidtumbleweed/phpxe-desktop -p "phpxe-desktop-linux-$(uname -m)*" --clobber
sha256sum -c "phpxe-desktop-linux-$(uname -m).sha256"
chmod +x "phpxe-desktop-linux-$(uname -m)"
ln -sf "phpxe-desktop-linux-$(uname -m)" phpxe-desktop
rm "phpxe-desktop-linux-$(uname -m).sha256"
```

What each line does:

1. `~/.local/bin` is your own folder for programs. Ubuntu puts it on your `PATH` automatically once it exists (you may need to open a new terminal the first time).
2. `gh release download` fetches the launcher for your processor and its `.sha256` file. `--clobber` replaces an older copy.
3. `sha256sum -c` checks the file arrived whole and unchanged. It should print `OK`.
4. `chmod +x` lets it run as a program. Downloads never are, at first.
5. The link gives it its short name, so you type `phpxe-desktop`, not the long file name.

To update later, run the same lines with the new version number.

### Built from source

Build it yourself if you want the newest code, or you're working on phpxe-desktop itself. You need Rust and the development libraries:

```bash
sudo apt install -y build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libssl-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"
gh repo clone acidtumbleweed/phpxe-desktop
cd phpxe-desktop/launcher && cargo build --release
ln -sf "$PWD/target/release/phpxe-desktop" ~/.local/bin/phpxe-desktop
```

The first build takes a few minutes on a PC (10–20 on a Raspberry Pi). Later builds only redo what changed. Always use `--release`: a debug build works but is about 60 times larger, and it ends up inside every app you build.

## 3. Check everything

```bash
phpxe-desktop doctor
```

`doctor` lists what it finds, with `ok` or `!!` and what to do about each `!!`:

```
phpxe-desktop 0.1.0 (linux-x86_64)
ok WebKitGTK 4.1
ok a display
   runtime config /home/you/.config/phpxe-desktop/runtimes.json (none)
ok PHP "php" 8.3.6 (/usr/bin/php)
!! 0 PHP runtime(s) to bundle
```

The last line is expected on a new computer. You only need a runtime to bundle when you build apps that carry their own PHP: [PHP runtimes](article:desktop-runtimes) explains it, and the [tutorial](article:desktop-tutorial-ship) adds one.

Run `phpxe-desktop doctor <folder>` inside an app's folder and it also checks that app: its manifest, entry file, icon, and whether a PHP here can run it.

## Without a screen

A desktop app needs a desktop: a monitor, or a remote desktop such as VNC or RDP. Over plain SSH, `doctor` shows `!! a display` and windows can't open. You can still **build** apps there (`phpxe-desktop build` needs no screen), then copy the file to a computer with one.

> **Tip:** On a Raspberry Pi you mostly use over SSH, build there and run the file from the Pi's own desktop, or copy it to your laptop. An `aarch64` build only runs on ARM computers, and an `x86_64` build only on PCs.

Next: [Your first app in ten minutes](article:desktop-first-app).
