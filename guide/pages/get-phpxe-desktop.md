phpxe-desktop runs on **Linux** (Ubuntu 22.04+, Debian 12, Fedora and others with WebKitGTK 4.1), on x86_64 and arm64. Windows and macOS are coming.

## What you need

```bash
sudo apt install -y libwebkit2gtk-4.1-0 libgtk-3-0 php-cli php-mbstring php-sqlite3 php-xml php-zip unzip composer
```

## The tool

From a copy of the repository, the install script downloads the launcher for your processor, checks it and installs it as the `phpxe-desktop` command:

```bash
gh repo clone acidtumbleweed/phpxe-desktop
bash phpxe-desktop/install.sh
phpxe-desktop doctor
```

Or download it from the latest release and run it: it offers to install itself.

```bash
gh release download -R acidtumbleweed/phpxe-desktop -p "phpxe-desktop-linux-$(uname -m)*"
sha256sum -c "phpxe-desktop-linux-$(uname -m).sha256"
chmod +x "phpxe-desktop-linux-$(uname -m)" && "./phpxe-desktop-linux-$(uname -m)"
```

Later, `phpxe-desktop update` brings the newest release.

Or build it from source: see [Setting up your computer](article:desktop-setting-up).

## Your first app

```bash
phpxe-desktop new notes
cd notes
phpxe-desktop run
```

`new` runs `composer install` for you. `--template todo` starts from the tutorial's finished to-do app instead.

Then read [Your first app in ten minutes](article:desktop-first-app), or build a whole app with the [tutorial](article:desktop-tutorial-start).

## In the repository

| Folder | |
|---|---|
| `launcher/` | The Rust launcher and tool. |
| `php/` | The PHP library (`Phpxe\Desktop\Desktop`), also the Composer package `acidtumbleweed/phpxe-desktop`. |
| `examples/hello` | The template that `new` copies (`--template hello`, the default). |
| `examples/todo` | The tutorial's to-do app, also a template (`--template todo`). |
| `install.sh` | Downloads and installs the `phpxe-desktop` command. |
| `examples/todo` | The tutorial's finished app. |
| `examples/xepress` | xepress as a desktop app. |
| `guide/` | This guide, as an xepress content pack. |
