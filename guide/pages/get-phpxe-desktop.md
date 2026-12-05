phpxe-desktop runs on **Linux** (Ubuntu 22.04+, Debian 12, Fedora and others with WebKitGTK 4.1), on x86_64 and arm64. Windows and macOS are coming.

## What you need

```bash
sudo apt install -y libwebkit2gtk-4.1-0 libgtk-3-0 php-cli php-mbstring php-sqlite3 php-xml php-zip unzip composer
```

## The tool

Download the launcher for your processor from the latest release, check it, and put it on your PATH:

```bash
mkdir -p ~/.local/bin && cd ~/.local/bin
gh release download v0.1.0 -R acidtumbleweed/phpxe-desktop -p "phpxe-desktop-linux-$(uname -m)*" --clobber
sha256sum -c "phpxe-desktop-linux-$(uname -m).sha256"
chmod +x "phpxe-desktop-linux-$(uname -m)"
ln -sf "phpxe-desktop-linux-$(uname -m)" phpxe-desktop
phpxe-desktop doctor
```

Or build it from source: see [Setting up your computer](article:desktop-setting-up).

## Your first app

```bash
phpxe-desktop new notes
cd notes && composer install
phpxe-desktop run
```

Then read [Your first app in ten minutes](article:desktop-first-app), or build a whole app with the [tutorial](article:desktop-tutorial-start).

## In the repository

| Folder | |
|---|---|
| `launcher/` | The Rust launcher and tool. |
| `php/` | The PHP library (`Phpxe\Desktop\Desktop`), also the Composer package `acidtumbleweed/phpxe-desktop`. |
| `examples/hello` | The template that `new` copies. |
| `examples/todo` | The tutorial's finished app. |
| `examples/xepress` | xepress as a desktop app. |
| `guide/` | This guide, as an xepress content pack. |
