#!/usr/bin/env bash
# Installs the phpxe-desktop command: downloads this computer's file from a release, checks its sha256, and lets it
# install itself (phpxe-desktop setup: ~/.local/bin, or /usr/local/bin with --system).
#   bash install.sh [--version v0.2.0] [--system]
# The repository is private, so the download goes through GitHub's command line (gh, signed in) when the plain
# address doesn't answer.
set -euo pipefail
repo=acidtumbleweed/phpxe-desktop
tag=
setup_args=()
while [ $# -gt 0 ]; do
    case $1 in
        --version) tag=${2:?--version needs a value, e.g. v0.2.0}; [[ $tag == v* ]] || tag=v$tag; shift 2 ;;
        --system) setup_args+=(--system); shift ;;
        -h|--help) sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown option: $1 (bash install.sh [--version v0.2.0] [--system])" >&2; exit 2 ;;
    esac
done

[ "$(uname -s)" = Linux ] || { echo "phpxe-desktop runs on Linux for now." >&2; exit 1; }
case $(uname -m) in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) echo "There's no phpxe-desktop for $(uname -m) yet (x86_64 and aarch64 only)." >&2; exit 1 ;;
esac
asset=phpxe-desktop-linux-$arch

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fetch() { # file name: the public address first, then gh
    local name=$1 url
    if [ -n "$tag" ]; then url=https://github.com/$repo/releases/download/$tag/$name
    else url=https://github.com/$repo/releases/latest/download/$name; fi
    if curl -fsSL --retry 2 -o "$work/$name" "$url" 2>/dev/null; then return 0; fi
    if ! command -v gh >/dev/null; then
        echo "Can't download $name: the repository is private and gh (GitHub's command line) isn't installed." >&2
        echo "Install gh (sudo apt install gh), run gh auth login, then try again." >&2
        exit 1
    fi
    local args=(release download)
    [ -n "$tag" ] && args+=("$tag")
    if ! gh "${args[@]}" -R "$repo" -p "$name" -D "$work" --clobber; then
        echo "gh couldn't download $name. Is gh auth status signed in to an account that can see $repo?" >&2
        exit 1
    fi
}

echo "Downloading $asset (${tag:-the latest release})…"
fetch "$asset"
fetch "$asset.sha256"
(cd "$work" && sha256sum -c --quiet "$asset.sha256") || { echo "The download doesn't match its checksum: not installing it." >&2; exit 1; }
chmod +x "$work/$asset"
if "$work/$asset" setup --help >/dev/null 2>&1; then
    "$work/$asset" setup "${setup_args[@]}"
else
    # A release from before `setup` (v0.1.0): put it in place the same way by hand.
    if [ ${#setup_args[@]} -gt 0 ]; then bin=/usr/local/bin; else bin=$HOME/.local/bin; fi
    mkdir -p "$bin"
    install -m 0755 "$work/$asset" "$bin/phpxe-desktop.new"
    mv -f "$bin/phpxe-desktop.new" "$bin/phpxe-desktop"
    echo "$("$bin/phpxe-desktop" version) is installed: $bin/phpxe-desktop"
    case ":$PATH:" in *":$bin:"*) ;; *) echo "Add it to your PATH: export PATH=\"$bin:\$PATH\" (or sign in again)";; esac
fi
