#!/usr/bin/env bash
# phpxe-desktop's installer for Linux: one command from nothing to a working phpxe-desktop and xe-market.
#
#   curl -fsSL https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.sh | bash -s -- --dev
#
# 1. The libraries apps need to open a window (WebKitGTK 4.1, GTK 3, libxdo), from your distribution (asks for your
#    password through sudo; apt, dnf, pacman and zypper are known).
# 2. The phpxe-desktop command: the release file for this computer, sha256-checked, installs itself in ~/.local/bin
#    (on your PATH: added to ~/.profile, ~/.bashrc and ~/.zshrc when it isn't).
# 3. xe-market, the app store for phpxe-desktop apps, and xe-control, phpxe-desktop's control panel (updates, settings
#    for app windows, PHP), and xe-widget, the board for apps' widgets (it doesn't start by itself: turn that on in its
#    Settings): checked against their publisher's keys, then added to your applications. Install more apps from xe-market.
# 4. With --dev (or yes when asked): what making apps needs: build tools and the -dev libraries, PHP and its extensions,
#    Composer and Rust (rustup, for building phpxe-desktop itself).
#
# Options: --dev | --no-dev   tools for making apps (asked when there's a terminal, else no)
#          --no-market        no xe-market (and no xe-control or xe-widget)
#          --no-control       no xe-control
#          --no-widget        no xe-widget
#          --no-deps          don't install system packages (say what's missing instead)
#          --version v0.3.0   that phpxe-desktop release instead of the latest
#          --system           phpxe-desktop for everyone in /usr/local/bin (sudo)
#          --yes              no questions (the defaults: no --dev)
# Running it again is safe: it updates phpxe-desktop, xe-market, xe-control and xe-widget and skips what's there.
set -euo pipefail

repo=acidtumbleweed/phpxe-desktop
market_repo=acidtumbleweed/xe-market
control_repo=acidtumbleweed/xe-control
widget_repo=acidtumbleweed/xe-widget
# xe-market's and xe-control's publisher keys (main, backup): its download must be signed by one of them (or by a key one vouches for).
# These are pinned in xe-market's own settings too, so it trusts its own updates from the same publisher.
market_keys=(
  a691a0359ebc16447cc4d515aaae7cdacd975dac9879ca2dcb6aca55b680cb65  # main
  262f6be98880bbfe4cb7989ef591baaf91a5d389d44825935d228fd8b6aaec9b  # backup (kept offline)
)

tag=
dev=ask
market=yes
control=yes
widget=yes
deps=yes
yes=no
setup_args=()
while [ $# -gt 0 ]; do
    case $1 in
        --dev) dev=yes; shift ;;
        --no-dev) dev=no; shift ;;
        --no-market) market=no; shift ;;
        --no-control) control=no; shift ;;
        --no-widget) widget=no; shift ;;
        --no-deps) deps=no; shift ;;
        --version) tag=${2:?--version needs a value, e.g. v0.3.0}; [[ $tag == v* ]] || tag=v$tag; shift 2 ;;
        --system) setup_args+=(--system); shift ;;
        --yes|-y) yes=yes; shift ;;
        -h|--help) sed -n '2,25p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//' || echo "See https://github.com/$repo"; exit 0 ;;
        *) echo "Unknown option: $1 (--help lists them)" >&2; exit 2 ;;
    esac
done

bold() { printf '\n\033[1m%s\033[0m\n' "$*"; }
note() { printf '  %s\n' "$*"; }
die() { printf '\n%s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = Linux ] || die "phpxe-desktop runs on Linux for now."
case $(uname -m) in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) die "There's no phpxe-desktop for $(uname -m) yet (x86_64 and aarch64 only)." ;;
esac
command -v curl >/dev/null || die "This needs curl: install it with your package manager, then run this again."

# Questions read the terminal, since the script itself comes in on stdin (curl … | bash).
ask() { # question → 0 for yes
    [ "$yes" = yes ] && return 1
    { : < /dev/tty; } 2>/dev/null || return 1
    local answer
    printf '%s [y/N] ' "$1" > /dev/tty
    read -r answer < /dev/tty || return 1
    [[ $answer =~ ^[Yy] ]]
}
if [ "$dev" = ask ]; then
    if ask "Also install the tools for making apps (build tools, PHP, Composer, Rust)?"; then dev=yes; else dev=no; fi
fi

sudo_cmd=()
if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null; then sudo_cmd=(sudo); else sudo_cmd=(); fi
fi
as_root() {
    if [ "$(id -u)" -eq 0 ] || [ ${#sudo_cmd[@]} -gt 0 ]; then "${sudo_cmd[@]}" "$@"; else return 1; fi
}

# --- 1. System packages ------------------------------------------------------------------------------------------
pm=
for p in apt-get dnf pacman zypper; do command -v "$p" >/dev/null && { pm=$p; break; }; done

runtime_pkgs=()
video_pkgs=()
dev_pkgs=()
case $pm in
    apt-get)
        runtime_pkgs=(libwebkit2gtk-4.1-0 libgtk-3-0 libxdo3 ca-certificates desktop-file-utils)
        video_pkgs=(gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav)
        dev_pkgs=(build-essential pkg-config git unzip libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libssl-dev
            php-cli php-mbstring php-xml php-curl php-zip php-sqlite3 php-gd) ;;
    dnf)
        runtime_pkgs=(webkit2gtk4.1 gtk3 libxdo ca-certificates desktop-file-utils)
        video_pkgs=(gstreamer1-plugins-good gstreamer1-plugins-bad-free)
        dev_pkgs=(gcc gcc-c++ make pkgconf-pkg-config git unzip webkit2gtk4.1-devel gtk3-devel libxdo-devel openssl-devel
            php-cli php-mbstring php-xml php-pdo php-gd php-sodium) ;;
    pacman)
        runtime_pkgs=(webkit2gtk-4.1 gtk3 xdotool ca-certificates desktop-file-utils)
        video_pkgs=(gst-plugins-good gst-plugins-bad gst-libav)
        dev_pkgs=(base-devel git unzip openssl php php-sqlite php-gd) ;;
    zypper)
        runtime_pkgs=(libwebkit2gtk-4_1-0 libgtk-3-0 libxdo3 ca-certificates desktop-file-utils)
        video_pkgs=(gstreamer-plugins-good gstreamer-plugins-bad)
        dev_pkgs=(gcc gcc-c++ make pkg-config git unzip webkit2gtk3-devel gtk3-devel libxdo-devel libopenssl-devel
            php8 php8-mbstring php8-xmlreader php8-sqlite php8-gd php8-sodium php8-zip php8-curl) ;;
esac

install_pkgs() { # packages…
    case $pm in
        apt-get) as_root apt-get update -qq && as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@" ;;
        dnf) as_root dnf install -y -q "$@" ;;
        pacman) as_root pacman -S --needed --noconfirm "$@" ;;
        zypper) as_root zypper --non-interactive install "$@" ;;
        *) return 1 ;;
    esac
}

have_libs() { # the libraries the launcher links to
    local lib
    for lib in libwebkit2gtk-4.1.so.0 libgtk-3.so.0 libxdo.so.3; do
        /sbin/ldconfig -p 2>/dev/null | grep -q "$lib" || ldconfig -p 2>/dev/null | grep -q "$lib" || return 1
    done
}

have_video() { # the GStreamer plugins web video needs (WebKit plays through GStreamer): VP8/VP9, the H.264/VP9 parsers, H.264/AAC
    local plugin dir found
    for plugin in libgstvpx.so libgstvideoparsersbad.so libgstlibav.so; do
        found=no
        for dir in /usr/lib/*/gstreamer-1.0 /usr/lib64/gstreamer-1.0 /usr/lib/gstreamer-1.0; do
            [ -e "$dir/$plugin" ] && found=yes
        done
        [ "$found" = yes ] || return 1
    done
}

bold "1. Libraries for app windows"
if have_libs; then
    note "WebKitGTK 4.1, GTK 3 and libxdo are here."
elif [ "$deps" = no ] || [ -z "$pm" ]; then
    note "Missing: WebKitGTK 4.1, GTK 3 or libxdo. Install them with your package manager${pm:+ ($pm install ${runtime_pkgs[*]})}."
else
    note "Installing ${runtime_pkgs[*]} (${pm}; sudo may ask for your password)…"
    install_pkgs "${runtime_pkgs[@]}" || die "The packages couldn't be installed. On Debian/Ubuntu older than 22.04 there's no WebKitGTK 4.1: phpxe-desktop needs Ubuntu 22.04, Debian 12, Fedora 37 or newer."
    have_libs || note "Note: the libraries still aren't all found; apps may not open their windows."
fi
if have_video; then
    note "Video in app windows: the GStreamer plugins are here."
elif [ "$deps" = no ] || [ -z "$pm" ] || [ ${#video_pkgs[@]} -eq 0 ]; then
    note "Video in app windows needs GStreamer's plugins good, bad and libav${pm:+ ($pm install ${video_pkgs[*]})}; without them videos stay black or crash the player."
else
    note "Installing ${video_pkgs[*]} (video in app windows)…"
    install_pkgs "${video_pkgs[@]}" || note "They couldn't be installed: videos in app windows may stay black (phpxe-desktop doctor says what's missing)."
fi

if [ "$dev" = yes ]; then
    bold "   Tools for making apps"
    if [ "$deps" = no ] || [ -z "$pm" ]; then
        if [ -n "$pm" ]; then note "Skipped system packages: they would be $pm install ${dev_pkgs[*]}"
        else note "Skipped system packages (no package manager this script knows)."; fi
    else
        note "Installing ${dev_pkgs[*]}…"
        install_pkgs "${dev_pkgs[@]}" || note "Some couldn't be installed: check the messages above."
    fi
fi

# --- 2. phpxe-desktop ----------------------------------------------------------------------------------------------
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fetch() { # repo, file name, [tag] → $work/<name>
    local from=$1 name=$2 at=${3:-} url
    if [ -n "$at" ]; then url=https://github.com/$from/releases/download/$at/$name
    else url=https://github.com/$from/releases/latest/download/$name; fi
    curl -fsSL --retry 3 -o "$work/$name" "$url" 2>/dev/null || return 1
}

bold "2. phpxe-desktop"
asset=phpxe-desktop-linux-$arch
note "Downloading $asset (${tag:-the latest release})…"
{ fetch "$repo" "$asset" "$tag" && fetch "$repo" "$asset.sha256" "$tag"; } || die "Couldn't download $asset from github.com/$repo."
(cd "$work" && sha256sum -c --quiet "$asset.sha256") || die "The download doesn't match its checksum: not installing it."
chmod +x "$work/$asset"
"$work/$asset" setup "${setup_args[@]}" | sed 's/^/  /'

if [ ${#setup_args[@]} -gt 0 ]; then bin=/usr/local/bin; else bin=$HOME/.local/bin; fi
pxd=$bin/phpxe-desktop
[ -x "$pxd" ] || die "phpxe-desktop isn't at $pxd after its setup."

# On the PATH from the next terminal on (Ubuntu adds ~/.local/bin by itself only when it existed at sign-in).
path_line="export PATH=\"\$HOME/.local/bin:\$PATH\"  # phpxe-desktop"
if [ "$bin" = "$HOME/.local/bin" ]; then
    added=
    for rc in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
        case $rc in *.profile) ;; *) [ -f "$rc" ] || continue ;; esac
        if ! grep -qs '\.local/bin' "$rc"; then
            printf '\n%s\n' "$path_line" >> "$rc"
            added="$added ${rc/#$HOME/\~}"
        fi
    done
    [ -n "$added" ] && note "Added ~/.local/bin to your PATH in$added."
fi

# --- 3. xe-market, xe-control and xe-widget ------------------------------------------------------------------------------------
# One app from its repository's latest release, checked against the publisher's keys, installed for you.
install_app() { # <label> <repo> <file prefix>
    local label=$1 from=$2 name=$3-linux-$arch verified=no key
    if ! fetch "$from" "$name"; then
        note "$label has no release for $arch yet: skipped (run this again later)."
        return 0
    fi
    if [ ${#market_keys[@]} -gt 0 ]; then
        fetch "$from" "$name.sig" || die "$label's signature couldn't be downloaded: not installing it."
        for key in "${market_keys[@]}"; do
            if "$pxd" verify "$work/$name" --public "$key" >/dev/null 2>&1; then verified=yes; break; fi
        done
        [ "$verified" = yes ] || die "$label's download isn't signed by its publisher's keys: not installing it."
        note "Signed by its publisher: checked."
    elif fetch "$from" "$name.sha256"; then
        (cd "$work" && sha256sum -c --quiet "$name.sha256") || die "$label's download doesn't match its checksum."
        note "Checksum checked (this installer doesn't list the publisher's keys yet, so not its signature)."
    fi
    chmod +x "$work/$name"
    "$work/$name" --install | sed 's/^/  /'
}
if [ "$market" = yes ]; then
    bold "3. xe-market, xe-control and xe-widget"
    install_app xe-market "$market_repo" xe-market
    # xe-control: phpxe-desktop's control panel (updates, settings for app windows, PHP). Comes with xe-market, which
    # keeps both up to date and never uninstalls them.
    [ "$control" = yes ] && install_app xe-control "$control_repo" xe-control
    # xe-widget: the board apps put widgets on, a core part of phpxe-desktop. Installed, never started by itself here:
    # starting it with the computer is the person's choice (its Settings).
    [ "$widget" = yes ] && install_app xe-widget "$widget_repo" xe-widget
    # xe-market trusts its own and xe-control's updates from the keys this installer checked.
    data=${XDG_DATA_HOME:-$HOME/.local/share}/com.acidtumbleweed.xemarket
    if [ ${#market_keys[@]} -gt 0 ] && [ ! -e "$data/settings.json" ] && [ -e "$HOME/.local/bin/xe-market" ]; then
        mkdir -p "$data"
        keys_json=$(printf '"%s",' "${market_keys[@]}")
        printf '{"keys": {"com.acidtumbleweed.xemarket": [%s], "com.acidtumbleweed.xecontrol": [%s], "com.acidtumbleweed.xewidget": [%s]}}\n' \
            "${keys_json%,}" "${keys_json%,}" "${keys_json%,}" > "$data/settings.json"
    fi
fi

# --- 4. Tools for making apps (no root) ----------------------------------------------------------------------------
if [ "$dev" = yes ]; then
    bold "4. Composer and Rust"
    if command -v composer >/dev/null; then
        note "Composer is here: $(composer --version 2>/dev/null | head -1)"
    elif command -v php >/dev/null; then
        expected=$(curl -fsSL https://composer.github.io/installer.sig || true)
        curl -fsSL -o "$work/composer-setup.php" https://getcomposer.org/installer || true
        # shellcheck disable=SC2016 # PHP code, not shell
        if [ -n "$expected" ] && [ "$(php -r 'echo hash_file("sha384", $argv[1]);' "$work/composer-setup.php")" = "$expected" ]; then
            mkdir -p "$HOME/.local/bin"
            php "$work/composer-setup.php" --quiet --install-dir="$HOME/.local/bin" --filename=composer
            note "Composer: ~/.local/bin/composer"
        else
            note "Composer's installer didn't match its checksum: skipped (see getcomposer.org)."
        fi
    else
        note "No PHP, so no Composer: install PHP first."
    fi
    if command -v cargo >/dev/null || [ -x "$HOME/.cargo/bin/cargo" ]; then
        note "Rust is here."
    else
        note "Installing Rust (rustup, just for you)…"
        curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path >/dev/null
        for rc in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
            case $rc in *.profile) ;; *) [ -f "$rc" ] || continue ;; esac
            # shellcheck disable=SC2016 # written as is, expanded when the shell starts
            grep -qs '\.cargo/env' "$rc" || printf '\n. "$HOME/.cargo/env"  # Rust\n' >> "$rc"
        done
        note "Rust: $("$HOME/.cargo/bin/rustc" --version 2>/dev/null || echo installed)"
    fi
fi

bold "Done."
note "phpxe-desktop: $("$pxd" version 2>/dev/null || echo "$pxd")"
if [ "$market" = yes ] && [ -e "$HOME/.local/bin/xe-market" ]; then
    note "Open xe-market from your applications menu (or run xe-market) to install apps."
fi
if [ "$market" = yes ] && [ "$control" = yes ] && [ -e "$HOME/.local/bin/xe-control" ]; then
    note "xe-control (in your applications menu) updates phpxe-desktop and fixes app windows for your graphics driver."
fi
if [ "$market" = yes ] && [ "$widget" = yes ] && [ -e "$HOME/.local/bin/xe-widget" ]; then
    note "xe-widget shows apps' widgets on a board; to have it start with your computer, turn that on in its Settings."
fi
case ":$PATH:" in
    *":$bin:"*) ;;
    *) note "Open a new terminal (or run: export PATH=\"$bin:\$PATH\") to use the phpxe-desktop command." ;;
esac
[ "$dev" = yes ] && note "Make your first app: phpxe-desktop new my-app && cd my-app && phpxe-desktop run ."
exit 0
