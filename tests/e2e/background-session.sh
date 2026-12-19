#!/usr/bin/env bash
# Inside a virtual display and a D-Bus session (from tests/e2e.sh): the background app with and without a tray.
#   background-session.sh <installed app file> <work dir>
set -uo pipefail
app=$1
work=$2
here=$(cd "$(dirname "$0")" && pwd)
advert="${XDG_RUNTIME_DIR:-/tmp/phpxe-desktop-$(id -u)}"
[ -n "${XDG_RUNTIME_DIR:-}" ] && advert="$advert/phpxe-desktop/services/dev.phpxe.e2e-bg.json"
[ -z "${XDG_RUNTIME_DIR:-}" ] && advert="/tmp/phpxe-desktop-$(id -u)/services/dev.phpxe.e2e-bg.json"
fails=0
ok() { echo "ok   $1"; }
no() { echo "FAIL $1"; fails=1; }
wait_for() { # seconds, test…
    local n=$(( $1 * 10 )); shift
    for _ in $(seq "$n"); do "$@" && return 0; sleep 0.1; done
    return 1
}
api() { # path [extra curl args]
    local url secret
    url=$(php -r 'echo json_decode(file_get_contents($argv[1]), true)["url"];' "$advert")
    secret=$(php -r 'echo json_decode(file_get_contents($argv[1]), true)["secret"];' "$advert")
    curl -s -H "X-Phpxe-Secret: $secret" "${@:2}" "$url$1"
}
field() { php -r '$j = json_decode(stream_get_contents(STDIN), true); echo json_encode($j[$argv[1]] ?? null);' "$1"; }

echo "-- with a tray"
"$here/tray-host.py" "$work" &
host=$!
sleep 1
"$app" --background &
pid=$!
wait_for 15 test -f "$advert" && ok "advertised the local API" || no "no advert at $advert"
[ "$(stat -c %a "$advert" 2>/dev/null)" = 600 ] && ok "the advert is private (0600)" || no "advert mode $(stat -c %a "$advert")"
wait_for 10 test -f "$work/host.json" && ok "the tray host got the icon" || no "no icon in the tray"
php -r '$h = json_decode(file_get_contents($argv[1]), true); exit($h["menu"] === ["Open phpxe-desktop e2e background", "-", "Quit phpxe-desktop e2e background"] && $h["pixmaps"][0] == [64, 64, 16384] && $h["id"] === "dev.phpxe.e2e-bg" ? 0 : 1);' "$work/host.json" \
    && ok "tray: menu, icon, id" || { no "tray contents"; cat "$work/host.json"; echo; }
[ "$(api /api/state | field windows)" = "[]" ] && ok "started in the background: no window" || no "a window opened: $(api /api/state)"
api /api/widget >/dev/null
wait_for 10 sh -c "curl -s -H 'X-Phpxe-Secret: $(php -r 'echo json_decode(file_get_contents($argv[1]), true)["secret"];' "$advert")' $(php -r 'echo json_decode(file_get_contents($argv[1]), true)["url"];' "$advert")/api/state | grep -q '\"widgetServed\":true'" \
    && ok "a desktop window opened at login (no other window yet) reaches the app" || no "the desktop window got no page: $(api /api/state)"
api /api/close >/dev/null
[ "$(api /api/state | field tray)" = "true" ] && ok "app.info: tray" || no "app.info tray"
[ "$(api /api/state | field secretSeen)" = "false" ] && ok "the secret never reaches PHP" || no "the secret reached PHP"
url=$(php -r 'echo json_decode(file_get_contents($argv[1]), true)["url"];' "$advert")
code=$(curl -s -o /dev/null -w '%{http_code}' "$url/api/state")
[ "$code" = 403 ] && ok "no secret: 403" || no "no secret: $code"
code=$(curl -s -o /dev/null -w '%{http_code}' -H "X-Phpxe-Secret: wrong" "$url/api/state")
[ "$code" = 403 ] && ok "wrong secret: 403" || no "wrong secret: $code"
code=$(api /api/state -o /dev/null -w '%{http_code}' -H "Origin: http://evil.example")
[ "$code" = 403 ] && ok "a browser page (Origin): 403" || no "with an Origin: $code"
code=$(api / -o /dev/null -w '%{http_code}')
[ "$code" = 403 ] && ok "the secret opens only the local API paths" || no "the secret opened /: $code"
lib="$here/../../php/src"
php -r 'require $argv[1] . "/DesktopException.php"; require $argv[1] . "/LocalApi.php"; use Phpxe\Desktop\LocalApi;
    $a = LocalApi::Find("dev.phpxe.e2e-bg"); $s = $a?->Get("/api/state");
    $ids = array_map(fn($x) => $x->id, LocalApi::Running());
    try { $a->Get("/"); $refused = false; } catch (Phpxe\Desktop\DesktopException) { $refused = true; }
    exit($s !== null && $s["local"] === true && in_array("dev.phpxe.e2e-bg", $ids, true) && $refused && LocalApi::Find("no.such.app") === null ? 0 : 1);' "$lib" \
    && ok "the PHP client (LocalApi)" || no "the PHP client (LocalApi)"

touch "$work/click-open"
wait_for 10 sh -c "curl -s -H 'X-Phpxe-Secret: $(php -r 'echo json_decode(file_get_contents($argv[1]), true)["secret"];' "$advert")' $url/api/state | grep -q '\"main\"'" \
    && ok "tray Open: the window opens" || no "tray Open: $(api /api/state)"
api /api/close >/dev/null
sleep 1
kill -0 $pid 2>/dev/null && [ "$(api /api/state | field windows)" = "[]" ] && ok "no windows: still running in the tray" || no "it stopped with its window"
# The panel's watcher goes away (GNOME's lock screen unloads the AppIndicator extension, a shell restart): the app
# stays, and the icon registers again when a watcher is back.
rm -f "$work/host.json"
kill $host 2>/dev/null; wait $host 2>/dev/null
sleep 2
kill -0 $pid 2>/dev/null && ok "the tray host gone: still running" || no "it stopped when the tray host went away"
[ "$(api /api/state | field tray)" = "false" ] && ok "app.info: no tray while the host is gone" || no "app.info tray with no host: $(api /api/state)"
"$here/tray-host.py" "$work" &
host=$!
wait_for 10 test -f "$work/host.json" && ok "the tray host back: the icon registers again" || no "no icon after the host came back"
"$app" &
wait_for 10 sh -c "curl -s -H 'X-Phpxe-Secret: $(php -r 'echo json_decode(file_get_contents($argv[1]), true)["secret"];' "$advert")' $url/api/state | grep -q '\"main\"'" \
    && ok "a second start shows the window" || no "a second start: $(api /api/state)"
[ "$(api /api/keep-off | field keepsRunning)" = "false" ] && ok "app.keepRunning(false): the app's own choice" || no "app.keepRunning off"
api /api/close >/dev/null
wait_for 10 sh -c "! kill -0 $pid 2>/dev/null" && ok "kept running off: closing the window ends it, tray or not" || { no "still running after keepRunning(false)"; kill $pid; }
wait_for 5 sh -c "! test -f '$advert'" && ok "the advert is gone" || no "the advert stayed"
kill $host 2>/dev/null; wait $host 2>/dev/null

echo "-- the tray comes up after the app (at login)"
rm -f "$work/host.json"
"$app" --background &
pid=$!
wait_for 15 test -f "$advert" || no "no advert"
sleep 2
"$here/tray-host.py" "$work" &
host=$!
wait_for 10 test -f "$work/host.json" && ok "a late tray still gets the icon" || no "a late tray: no icon"
[ "$(api /api/state | field windows)" = "[]" ] && ok "a late tray: no window opened" || no "a late tray: $(api /api/state)"
touch "$work/click-quit"
wait_for 10 sh -c "! kill -0 $pid 2>/dev/null" && ok "tray Quit: it ends" || { no "still running after Quit"; kill $pid; }
wait_for 5 sh -c "! test -f '$advert'"
kill $host 2>/dev/null; wait $host 2>/dev/null

echo "-- stopped from outside (phpxe-desktop stop: xe-control's Stop)"
bin=${E2E_BIN:-phpxe-desktop}
"$app" --background &
pid=$!
wait_for 15 test -f "$advert" || no "no advert"
sleep 1
out=$("$bin" stop dev.phpxe.e2e-bg --json 2>&1)
if grep -q "\"asked\":\[$pid\]" <<<"$out" && grep -q '"running":false' <<<"$out"; then ok "stop: asked through its socket, gone"; else no "stop: $out"; fi
wait_for 5 sh -c "! kill -0 $pid 2>/dev/null" && ok "stop: the process ended" || { no "still running after stop"; kill $pid; }
out=$("$bin" stop dev.phpxe.e2e-bg 2>&1)
grep -q "isn't running" <<<"$out" && ok "stop: nothing to stop says so" || no "stop again: $out"

echo "-- without a tray"
export PHPXE_TRAY_WAIT=2
"$app" --background &
pid=$!
wait_for 15 test -f "$advert" || no "no advert"
# The window opens once the tray wait (2 s) is over, on the loop's next tick (up to 500 ms later): wait for it
# rather than a fixed time (each api call here takes a few hundred ms itself).
for _ in $(seq 30); do [ "$(api /api/state | field windows)" = '["main"]' ] && break; sleep 0.1; done
[ "$(api /api/state | field windows)" = '["main"]' ] && ok "no tray: the window opens (minimised)" || no "no tray: $(api /api/state)"
[ "$(api /api/state | field keepsRunning)" = "false" ] && ok "no tray: closing isn't hiding" || no "keepsRunning without a tray"
[ "$(api /api/autostart-off | field autostart)" = "false" ] && ok "app.autostart off" || no "app.autostart off"
api /api/close >/dev/null
wait_for 10 sh -c "! kill -0 $pid 2>/dev/null" && ok "no tray, no windows: it ends" || { no "still running"; kill $pid; }
exit $fails
