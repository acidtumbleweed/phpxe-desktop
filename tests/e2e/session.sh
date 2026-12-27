#!/usr/bin/env bash
# Runs inside the e2e's virtual display and D-Bus session: a notification service, and someone at the keyboard who
# answers the app's message boxes (yes, close it, OK) and file dialogs (cancel, pick $HOME/pick-me.txt, cancel the
# save) by their titles. Then the app.
#   tests/e2e/session.sh <app> [args…]
if [ "${E2E_DESKTOP:-0}" = 1 ]; then
    dunst >/dev/null 2>&1 &
    echo picked >"$HOME/pick-me.txt"
    (
        answer() { # title, keys…
            local title=$1 w
            shift
            for _ in $(seq 120); do
                w=$(xdotool search --name "^$title\$" 2>/dev/null | head -1)
                if [ -n "$w" ]; then
                    sleep 0.5
                    xdotool windowfocus --sync "$w" 2>/dev/null
                    "$@"
                    return
                fi
                sleep 0.25
            done
        }
        answer "e2e yes" xdotool key alt+y
        answer "e2e no" xdotool key Escape
        answer "e2e ask" xdotool key alt+o
        answer "e2e cancel" xdotool key Escape
        answer "e2e pick" bash -c 'xdotool key ctrl+l; sleep 0.3; xdotool type "$HOME/pick-me.txt"; sleep 0.3; xdotool key Return'
        answer "e2e save" xdotool key Escape
    ) &
fi
exec "$@"
