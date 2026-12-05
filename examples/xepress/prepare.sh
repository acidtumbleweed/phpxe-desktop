#!/usr/bin/env bash
# Makes app/: an xepress checkout with this folder's phpxe-desktop.json, ready to run or build.
#   examples/xepress/prepare.sh [xepress git ref]     then: phpxe-desktop run app | phpxe-desktop build app
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
ref=${1:-main}
if [ ! -d "$here/app/.git" ]; then
    git clone --branch "$ref" https://github.com/acidtumbleweed/xepress "$here/app"
fi
cp "$here/phpxe-desktop.json" "$here/app/"
cd "$here/app"
composer install --no-dev --optimize-autoloader
echo "Ready: phpxe-desktop run $here/app   (or build it: phpxe-desktop build $here/app)"
