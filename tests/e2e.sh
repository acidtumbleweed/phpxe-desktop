#!/usr/bin/env bash
# End to end, under a virtual display: build the e2e app into one file, run it (every bridge and control call),
# install and uninstall it, then the same app with a bundled PHP packed from this computer's.
#   tests/e2e.sh [path/to/phpxe-desktop]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
bin=${1:-$root/launcher/target/debug/phpxe-desktop}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME=$work/home
unset XDG_DATA_HOME XDG_CACHE_HOME XDG_CONFIG_HOME XDG_RUNTIME_DIR PHPXE_RUNTIMES
mkdir -p "$HOME"
data=$HOME/.local/share/dev.phpxe.e2e
fail=0
# File dialogs and notifications are checked when there's someone to answer them (xdotool) and a notification service.
if command -v xdotool >/dev/null && command -v dunst >/dev/null; then export E2E_DESKTOP=1; else export E2E_DESKTOP=0; echo "(no xdotool/dunst: file dialogs and notifications aren't checked)"; fi

run_app() { # file, args…
    rm -f "$data/report.json"
    timeout 60 xvfb-run -a -s "-screen 0 1024x768x24" dbus-launch --exit-with-session "$root/tests/e2e/session.sh" "$@" >"$work/app.log" 2>&1 || true
    if ! php "$root/tests/e2e/check.php" "$data/report.json"; then
        fail=1
        grep -v -i "egl\|a11y\|mesa\|dri" "$work/app.log" | tail -20 || true
    fi
}

echo "== build (system PHP)"
"$bin" build "$root/tests/e2e/app" -o "$work/e2e"
"$bin" inspect "$work/e2e"
echo "== run"
run_app "$work/e2e"

echo "== a profile (--profile=p1): the same app as a separate instance, with its own storage and WM class"
E2E_PROFILE=p1 run_app "$work/e2e" --profile=p1
if [ -d "$data/profiles/p1/webview" ]; then echo "ok   the profile's web storage is in its own folder"; else echo "FAIL no profiles/p1/webview"; fail=1; fi
if [ ! -e "$HOME/.cache/dev.phpxe.e2e/webview" ] || [ -z "$(ls -A "$HOME/.cache/dev.phpxe.e2e/webview" 2>/dev/null)" ]; then echo "ok   nothing of it in the app's own web storage"; else echo "(note: the app's own webview folder exists too: $(ls "$HOME/.cache/dev.phpxe.e2e/webview" | head -3 | tr '\n' ' '))"; fi

echo "== hand-over: an app file runs through a newer installed command"
# A stand-in for a newer installed phpxe-desktop: answers the probe as $1, notes how it was run, then is the real one.
# shellcheck disable=SC2016 # the script is written with literal $1, $*, $@
fake() {
    mkdir -p "$HOME/.local/bin"
    printf '#!/usr/bin/env bash\nif [ "$1" = --phpxe-launcher ]; then echo '"'"'{"version":"%s","gui":true,"handover":1}'"'"'; exit; fi\necho "$*" >>"%s"\nexec "%s" "$@"\n' "$1" "$work/handover.log" "$bin" >"$HOME/.local/bin/phpxe-desktop"
    chmod 755 "$HOME/.local/bin/phpxe-desktop"
    rm -f "$work/handover.log"
}
# shellcheck disable=SC2016 # PHP code
own=$("$bin" --phpxe-launcher | php -r 'echo json_decode(stream_get_contents(STDIN))->version;')
# shellcheck disable=SC2016
newer=$(php -r '$v = explode(".", $argv[1]); $v[2]++; echo implode(".", $v);' "$own")
fake "$newer"
out=$("$work/e2e" --phpxe-version 2>&1)
if grep -qx -- "--phpxe-run-file $work/e2e --phpxe-version" "$work/handover.log" 2>/dev/null && grep -q "phpxe-desktop $newer" <<<"$out" && grep -q "e2e" <<<"$out"; then echo "ok   a newer installed command runs the app"; else echo "FAIL hand-over to a newer command: $out"; fail=1; fi
fake "$newer"; run_app "$work/e2e"
if grep -q -- "^--phpxe-run-file $work/e2e" "$work/handover.log" 2>/dev/null; then echo "ok   the whole app (windows, bridge, server) runs through the hand-over"; else echo "FAIL the app didn't run through the hand-over"; fail=1; fi
rm -f "$work/handover.log"; PHPXE_NO_HANDOVER=1 "$work/e2e" --phpxe-version >/dev/null 2>&1
if [ ! -e "$work/handover.log" ]; then echo "ok   PHPXE_NO_HANDOVER=1 keeps the file's own launcher"; else echo "FAIL PHPXE_NO_HANDOVER"; fail=1; fi
fake "$own"; "$work/e2e" --phpxe-version >/dev/null 2>&1
if [ ! -e "$work/handover.log" ]; then echo "ok   the same version: no hand-over"; else echo "FAIL the same version handed over"; fail=1; fi
# shellcheck disable=SC2016
fake "$(php -r '$v = explode(".", $argv[1]); $v[1]++; $v[2] = 0; echo implode(".", $v);' "$own")"; "$work/e2e" --phpxe-version >/dev/null 2>&1
if [ ! -e "$work/handover.log" ]; then echo "ok   another minor (0.x): no hand-over"; else echo "FAIL another minor handed over"; fail=1; fi
fake "$newer"; chmod 775 "$HOME/.local/bin/phpxe-desktop"; "$work/e2e" --phpxe-version >/dev/null 2>&1
if [ ! -e "$work/handover.log" ]; then echo "ok   a command others can write: no hand-over"; else echo "FAIL a group-writable command was run"; fail=1; fi
rm -f "$HOME/.local/bin/phpxe-desktop"

echo "== a page to open (--phpxe-page): the first start, then a second start moving the running window"
"$bin" build "$root/tests/e2e/page" -o "$work/e2e-page" >/dev/null
pages=$HOME/.local/share/dev.phpxe.e2epage/pages.txt
timeout 40 xvfb-run -a -s "-screen 0 1024x768x24" dbus-launch --exit-with-session bash -c '
    printf "%s" "<?php if (\$_SERVER[\"REQUEST_URI\"] === \"/shown\") { file_put_contents(getenv(\"E2E_AWAY\"), \"away shown\\n\", FILE_APPEND); exit; } ?><img src=/shown>" >"$3/away.php"
    E2E_AWAY="$2" php -S 127.0.0.1:18731 "$3/away.php" >/dev/null 2>&1 & away=$!
    "$1" --phpxe-page="/#/watch/5" & app=$!
    for _ in $(seq 50); do grep -q "#/watch/5" "$2" 2>/dev/null && break; sleep 0.2; done
    "$1" --phpxe-page="/#/watch/7"
    for _ in $(seq 50); do grep -q "#/watch/7" "$2" 2>/dev/null && break; sleep 0.2; done
    "$1" --phpxe-page="/go"
    sleep 2
    "$1" --phpxe-page="/#/after"
    for _ in $(seq 50); do grep -q "#/after" "$2" 2>/dev/null && break; sleep 0.2; done
    "$1" --phpxe-page="/forget"
    for _ in $(seq 50); do grep -q "^/?back" "$2" 2>/dev/null && break; sleep 0.2; done
    kill $app $away' _ "$work/e2e-page" "$pages" "$work" >"$work/page.log" 2>&1 || true
if [ "$(head -1 "$pages" 2>/dev/null)" = "/#/watch/5" ]; then echo "ok   the first start opens the page"; else echo "FAIL the first start's page: $(head -1 "$pages" 2>/dev/null)"; fail=1; fi
if grep -qx "/#/watch/7" "$pages" 2>/dev/null; then echo "ok   a second start sends the running window there"; else echo "FAIL a second start's page"; cat "$pages" 2>/dev/null; fail=1; fi

if grep -qx "/?back=\?" "$pages" 2>/dev/null; then echo "ok   a window that lost its token cookie comes back through the token"; else echo "FAIL a window without its cookie"; cat "$pages" 2>/dev/null; fail=1; fi
if grep -qx "/#/after" "$pages" 2>/dev/null && ! grep -q "away shown" "$pages"; then echo "ok   a redirect off the app is never shown, the window stays on the app"; else echo "FAIL a redirect off the app"; cat "$pages" 2>/dev/null; fail=1; fi

if [ "$E2E_DESKTOP" = 1 ]; then
    echo "== PHP stops: the app says so in a message box, and ends when it's answered"
    rm -f "$pages" "$work/ended"
    # shellcheck disable=SC2016 # run by the inner bash
    timeout 40 xvfb-run -a -s "-screen 0 1024x768x24" dbus-launch --exit-with-session bash -c '
        "$1" & app=$!
        for _ in $(seq 50); do [ -s "$2" ] && break; sleep 0.2; done
        pkill -KILL -P $app
        for _ in $(seq 40); do
            for w in $(xdotool search --name "^phpxe-desktop e2e page\$" 2>/dev/null); do xdotool windowfocus "$w" key Return 2>/dev/null; done
            sleep 0.25
            kill -0 $app 2>/dev/null || { echo yes >"$3/ended"; break; }
        done
        kill -KILL $app 2>/dev/null' _ "$work/e2e-page" "$pages" "$work" >"$work/stop.log" 2>&1 || true
    if [ -e "$work/ended" ]; then echo "ok   the message box is shown, answered, and the app ends"; else echo "FAIL the app hung when PHP stopped"; tail -5 "$work/stop.log"; fail=1; fi
fi

echo "== install"
"$work/e2e" --install
for f in "$HOME/.local/bin/phpxe-desktop-e2e" "$HOME/.local/share/applications/dev.phpxe.e2e.desktop" \
         "$HOME/.local/share/mime/packages/dev.phpxe.e2e.xml" "$data/hook-after-install"; do
    if [ -e "$f" ]; then echo "ok   $f"; else echo "FAIL missing $f"; fail=1; fi
done
grep -q '^MimeType=application/x-phpxe-e2e;$' "$HOME/.local/share/applications/dev.phpxe.e2e.desktop" && echo "ok   MimeType" || { echo "FAIL MimeType"; fail=1; }
php -r '$r = json_decode(file_get_contents($argv[1]), true); exit(($r["offers"]["dev.phpxe.other"]["widgets"][0]["name"] ?? "") === "clock" ? 0 : 1);' "$HOME/.local/share/phpxe-desktop/apps/dev.phpxe.e2e/installed.json" \
    && echo "ok   installed.json keeps offers" || { echo "FAIL installed.json offers"; fail=1; }
"$work/e2e" --where | grep -q "installed:" && echo "ok   --where knows" || { echo "FAIL --where"; fail=1; }
"$bin" info --json | grep -q '"id": "dev.phpxe.e2e"' && echo "ok   info --json lists it" || { echo "FAIL info --json apps"; fail=1; }
echo "== uninstall"
"$work/e2e" --uninstall
for f in "$HOME/.local/bin/phpxe-desktop-e2e" "$HOME/.local/share/applications/dev.phpxe.e2e.desktop" "$HOME/.local/share/phpxe-desktop/apps/dev.phpxe.e2e"; do
    if [ -e "$f" ]; then echo "FAIL still there: $f"; fail=1; else echo "ok   removed $f"; fi
done
[ -e "$data/hook-before-uninstall" ] && echo "ok   before-uninstall hook" || { echo "FAIL before-uninstall hook"; fail=1; }
[ -e "$HOME/.cache/dev.phpxe.e2e/versions" ] && { echo "FAIL the unpacked copy stayed after uninstall"; fail=1; } || echo "ok   uninstall removes the unpacked copy"
[ -d "$data" ] && echo "ok   uninstall keeps its data" || { echo "FAIL uninstall removed its data"; fail=1; }
"$work/e2e" --uninstall --purge >/dev/null
[ -e "$data" ] && { echo "FAIL --purge left $data"; fail=1; } || echo "ok   --purge"

echo "== background: tray, autostart, local API"
"$bin" build "$root/tests/e2e/background" -o "$work/e2e-bg" >/dev/null
"$work/e2e-bg" --install >/dev/null
auto=$HOME/.config/autostart/dev.phpxe.e2e-bg.desktop
grep -q -- "--phpxe-background" "$auto" 2>/dev/null && ok_auto=1 || ok_auto=0
[ $ok_auto = 1 ] && echo "ok   autostart entry" || { echo "FAIL no autostart entry"; fail=1; }
if command -v python3.12 >/dev/null && python3.12 -c "from gi.repository import Gio" 2>/dev/null; then
    E2E_BIN=$bin timeout 120 xvfb-run -a -s "-screen 0 1024x768x24" dbus-launch --exit-with-session \
        "$root/tests/e2e/background-session.sh" "$HOME/.local/share/phpxe-desktop/apps/dev.phpxe.e2e-bg/phpxe-desktop-e2e-background" "$work" || fail=1
else
    echo "(no python3.12 with PyGObject: the tray isn't checked)"
fi
grep -q "^Hidden=true" "$auto" 2>/dev/null && echo "ok   autostart switched off stays as Hidden=true" || echo "(autostart off not checked)"
"$work/e2e-bg" --uninstall >/dev/null
[ -e "$auto" ] && { echo "FAIL the autostart entry stayed"; fail=1; } || echo "ok   uninstall removes the autostart entry"

echo "== bundled PHP (packed from $(command -v php))"
"$bin" runtime pack "$(command -v php)" --name e2e-php
"$bin" build "$root/tests/e2e/app" --mode bundled --runtime e2e-php -o "$work/e2e-bundled"
"$bin" inspect "$work/e2e-bundled" | grep PHP
# No PHP on the PATH at all: it must still run.
PATH=/usr/sbin:/sbin:/bin:/usr/bin.none run_app env PATH=/usr/bin "$work/e2e-bundled" || true

echo "== fetched PHP (no PHP inside: the newest here that fits, else the pinned one, downloaded once)"
# A runtimes index of our own (file://) with the packed runtime as its only entry.
store=$HOME/.local/share/phpxe-desktop/runtimes
shared=$HOME/.cache/phpxe-desktop/runtimes
mkdir -p "$work/index"
tar -czf "$work/index/e2e-php.tar.gz" -C "$store" e2e-php
# shellcheck disable=SC2016 # PHP code in single quotes
fetch_index() { # sha256
    php -r '$v = json_decode(file_get_contents($argv[1]), true); echo json_encode(["format" => 1, "runtimes" => [[
        "name" => "e2e-php-b1", "php" => $v["version"], "build" => 1, "kind" => $v["kind"], "target" => $v["target"],
        "extensions" => $v["extensions"], "url" => "file://" . $argv[2], "sha256" => $argv[3], "size" => filesize($argv[2])]]]);' \
        "$store/e2e-php/runtime.json" "$work/index/e2e-php.tar.gz" "$1" >"$work/index/index.json"
}
export PHPXE_RUNTIMES_INDEX=$work/index/index.json
fetch_index 0000000000000000000000000000000000000000000000000000000000000000
"$bin" build "$root/tests/e2e/app" --mode fetched -o "$work/e2e-fetched" >/dev/null 2>&1 \
    && { echo "FAIL a runtime whose sha256 doesn't match was used"; fail=1; } || echo "ok   a runtime whose sha256 doesn't match is refused"
fetch_index "$(sha256sum "$work/index/e2e-php.tar.gz" | cut -d' ' -f1)"
"$bin" build "$root/tests/e2e/app" --mode fetched -o "$work/e2e-fetched"
"$bin" inspect "$work/e2e-fetched" | grep "PHP:.*fetched" && echo "ok   pinned, not carried" || { echo "FAIL inspect"; fail=1; }
{ unzip -l "$work/e2e-fetched" 2>/dev/null || true; } | grep -q " runtime/" && { echo "FAIL it carries PHP"; fail=1; } || echo "ok   no PHP inside"
# Nothing here fits: the first start downloads the pinned one (into the shared folder, kept while the app uses it).
mv "$store/e2e-php" "$work/e2e-php.away"
rm -rf "$shared"
"$work/e2e-fetched" --prefetch | grep -q "$shared/" && echo "ok   downloaded when nothing fits" || { echo "FAIL prefetch"; fail=1; }
ls "$HOME"/.cache/dev.phpxe.e2e/versions/*/.runtime >/dev/null 2>&1 && echo "ok   the version folder names it" || { echo "FAIL no .runtime"; fail=1; }
PATH=/usr/sbin:/sbin:/bin:/usr/bin.none run_app env PATH=/usr/bin "$work/e2e-fetched" || true
# A runtime of this computer that fits is used instead (no download: the index is gone).
mv "$work/e2e-php.away" "$store/e2e-php"
rm -rf "$shared"
export PHPXE_RUNTIMES_INDEX=$work/none.json
"$work/e2e-fetched" --prefetch | grep -q "$store/e2e-php" && echo "ok   a local PHP that fits wins" || { echo "FAIL local runtime"; fail=1; }
unset PHPXE_RUNTIMES_INDEX

echo "== built for another system (--target: a release launcher for it, a runtime made for it)"
# The launcher comes from phpxe-desktop's release of this version: here a stand-in file of that name in PHPXE_LAUNCHERS.
mkdir -p "$work/launchers" "$work/winrt/bin"
printf 'MZ stand-in for the Windows window launcher' >"$work/launchers/phpxe-desktop-windows-x86_64.exe"
printf 'not a php.exe' >"$work/winrt/bin/php.exe"
echo '{"version":"8.4.1","extensions":["json","sqlite3"],"kind":"static","target":"x86_64-windows"}' >"$work/winrt/runtime.json"
"$bin" runtime import "$work/winrt" --name winrt | grep -q "for x86_64-windows" && echo "ok   another system's runtime is stored without running it" || { echo "FAIL import for another system"; fail=1; }
"$bin" build "$root/tests/e2e/app" --mode bundled --runtime e2e-php --target x86_64-windows -o "$work/e2e-win.exe" >/dev/null 2>&1 \
    && { echo "FAIL a runtime of this computer went into a Windows build"; fail=1; } || echo "ok   a runtime of this computer is refused for another system"
export PHPXE_LAUNCHERS=$work/launchers
"$bin" build "$root/tests/e2e/app" --mode bundled --target x86_64-windows -o "$work/e2e-win.exe" | grep -q "for x86_64-windows" && echo "ok   built for x86_64-windows" || { echo "FAIL build --target"; fail=1; }
head -c 43 "$work/e2e-win.exe" | grep -q "stand-in for the Windows window launcher" && echo "ok   that system's release launcher in front" || { echo "FAIL launcher"; fail=1; }
"$bin" inspect "$work/e2e-win.exe" | grep -q "8.4.1 static (x86_64-windows)" && echo "ok   the runtime made for it inside" || { echo "FAIL inspect"; fail=1; }
rm -rf "$work/winapp" && cp -r "$root/tests/e2e/app" "$work/winapp"
"$bin" build "$work/winapp" --mode bundled --target x86_64-windows >/dev/null && [ -f "$work/winapp/dist/phpxe-desktop-e2e.exe" ] && echo "ok   dist/<command>.exe" || { echo "FAIL dist name: $(ls "$work/winapp/dist" 2>/dev/null)"; fail=1; }
# Fetched for another system: pinned from the index, never downloaded here (the entry's file doesn't exist).
# shellcheck disable=SC2016 # PHP code in single quotes
php -r 'echo json_encode(["format" => 1, "runtimes" => [["name" => "win-php-b1", "php" => "8.4.1", "build" => 1, "kind" => "static", "target" => "x86_64-windows",
    "extensions" => ["json", "sqlite3"], "url" => "file:///nowhere/win.tar.gz", "sha256" => str_repeat("0", 64), "size" => 1]]]);' >"$work/index/win.json"
export PHPXE_RUNTIMES_INDEX=$work/index/win.json
"$bin" build "$root/tests/e2e/app" --mode fetched --target x86_64-windows -o "$work/e2e-win-fetched.exe" >/dev/null \
    && "$bin" inspect "$work/e2e-win-fetched.exe" | grep -q "fetched.*win-php-b1" && echo "ok   fetched for another system: pinned, not downloaded" || { echo "FAIL fetched --target"; fail=1; }
unset PHPXE_RUNTIMES_INDEX PHPXE_LAUNCHERS
"$bin" build "$root/tests/e2e/app" --target nope -o "$work/nope" >/dev/null 2>&1 && { echo "FAIL --target nope"; fail=1; } || echo "ok   an unknown target is refused"
"$bin" runtime remove winrt >/dev/null

echo "== packed (protect pack) and signed"
"$bin" key new "$work/sign.key" >/dev/null
"$bin" build "$root/tests/e2e/app" --protect pack --sign "$work/sign.key" -o "$work/e2e-packed"
"$bin" verify "$work/e2e-packed" --public "$(cat "$work/sign.pub")" && echo "ok   signature" || { echo "FAIL signature"; fail=1; }
{ unzip -l "$work/e2e-packed" 2>/dev/null || true; } | grep -q "app/app.phar" && echo "ok   app.phar" || { echo "FAIL no app.phar"; fail=1; }
run_app "$work/e2e-packed"

if [ "$fail" = 0 ]; then echo "All passed."; else echo "Something failed."; exit 1; fi
