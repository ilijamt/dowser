#!/bin/sh
# Step 11 of the Auto Assembler work: enables and disables a code-cave script in a live
# process on the Deck over and over, checking the code each time (e2e/README.md).
#
#   e2e/deck-scripts.sh <pid|name> <code address> [cycles]
#
# Runs on the Mac against `make deck-dev` (no password, port 8788). The address is as the
# memory viewer takes it (`0x...`, `module+offset`): `bump=` from /tmp/winelike, or an
# instruction found with find what writes. Every REATTACH_EVERY-th cycle detaches while
# the script is enabled instead of disabling it, and checks that releasing the process
# put the code back. Stops at the first failure; on exit the script is disabled and the
# process detached, so nothing stays patched.
#
# Environment: DECK (host or user@host, default steamdeck.local), PORT (8788), BASE (the
# whole URL, overrides both), PASSWORD (when the daemon wants one), REATTACH_EVERY (5),
# NAME (the script's name, deck11). Needs curl and jq.
set -eu

[ $# -ge 2 ] || { echo "usage: $0 <pid|name> <code address> [cycles]" >&2; exit 2; }
WHO=$1
ADDR=$2
CYCLES=${3:-20}
HOST=${DECK:-steamdeck.local}
HOST=${HOST#*@}
BASE=${BASE:-http://$HOST:${PORT:-8788}}
EVERY=${REATTACH_EVERY:-5}
NAME=${NAME:-deck11}
for tool in curl jq; do
    command -v $tool >/dev/null || { echo "$tool is needed" >&2; exit 2; }
done

TMP=$(mktemp -d)
ATTACHED=
ENABLED=
PID=

# api <METHOD> <path> [json body]: the status in $CODE, the body in $TMP/body.
api() {
    m=$1 p=$2
    shift 2
    set -- -s -o "$TMP/body" -w '%{http_code}' -X "$m" "$BASE$p" ${PASSWORD:+-H "Authorization: Bearer $PASSWORD"} "$@"
    CODE=$(curl "$@") || CODE=000
}
json() { api "$1" "$2" -H 'Content-Type: application/json' -d "$3"; }
body() { cat "$TMP/body"; }

# To stderr: it often runs inside $(...), whose exit status then stops the script.
fail() {
    {
        printf 'FAIL  %s\n' "$1"
        printf '      last response (%s): ' "${CODE:-}"
        body 2>/dev/null | head -c 600 || true
        echo
    } >&2
    exit 1
}
# expect <status> <what>
expect() { [ "$CODE" = "$1" ] || fail "$2: HTTP $CODE, expected $1"; }

cleanup() {
    status=$?
    if [ -n "$ENABLED" ]; then
        api POST "/api/scripts/$NAME/disable"
        [ "$CODE" = 204 ] && echo "cleanup: script disabled" || echo "cleanup: disable answered HTTP $CODE"
    fi
    if [ -n "$ATTACHED" ]; then
        # Releasing the process also restores the code of anything still enabled.
        api POST /api/detach
        echo "cleanup: detached (HTTP $CODE)"
    fi
    rm -rf "$TMP"
    exit $status
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# The process's PID from a number or a name (exactly one match).
case $WHO in
*[!0-9]*)
    api GET /api/processes
    expect 200 "list processes"
    PID=$(body | jq -r --arg n "$WHO" '[.[] | select((.name | ascii_downcase) == ($n | ascii_downcase))] | if length == 1 then .[0].pid else empty end')
    [ -n "$PID" ] || fail "no single process named '$WHO'"
    ;;
*) PID=$WHO ;;
esac

attach() {
    json POST /api/attach "{\"pid\": $PID}"
    expect 200 "attach to $PID"
    ATTACHED=1
}

# The bytes at the address as hex, `??` where unreadable.
bytes() {
    api GET "/api/memory?length=16" -G --data-urlencode "address=$ADDR"
    expect 200 "read the code at $ADDR"
    body | jq -r .data
}

put_script() {
    api PUT "/api/scripts/$NAME" -H 'Content-Type: text/plain' --data-binary "@$TMP/script"
    expect 204 "store the script"
}

# script_state: "enabled error" of the script, as the list has it.
script_state() {
    api GET /api/scripts
    expect 200 "list scripts"
    body | jq -r --arg n "$NAME" '.[] | select(.name == $n) | "\(.enabled) \(.error // "")"'
}

alive() {
    api GET /api/status
    expect 200 "status"
    a=$(body | jq -r 'if .process == null then "detached" else .process.alive end')
    [ "$a" = true ] || fail "process $PID not alive after $1 (status process.alive: $a)"
}

echo "dowserd at $BASE, process $PID, code at $ADDR, $CYCLES cycles"
attach

api GET /api/scripts/template -G --data-urlencode "address=$ADDR"
expect 200 "template at $ADDR"
body | jq -r .script >"$TMP/script"
echo "--- template ---"
cat "$TMP/script"
echo "----------------"
put_script
api POST "/api/scripts/$NAME/check"
expect 200 "check the script"

ORIG=$(bytes)
case $ORIG in
e9*) fail "the code at $ADDR already starts with a jump ($ORIG): disable what patched it first" ;;
*'??'*) fail "the code at $ADDR is not readable ($ORIG)" ;;
esac
echo "original bytes: $ORIG"

i=1
while [ "$i" -le "$CYCLES" ]; do
    api POST "/api/scripts/$NAME/enable"
    expect 204 "cycle $i: enable"
    ENABLED=1
    st=$(script_state)
    [ "$st" = "true " ] || fail "cycle $i: after enable the script reads '$st' (enabled error)"
    now=$(bytes)
    case $now in
    e9*) ;;
    *) fail "cycle $i: no jump at $ADDR after enable ($now)" ;;
    esac
    alive "enable"

    if [ $((i % EVERY)) -eq 0 ]; then
        api POST /api/detach
        expect 204 "cycle $i: detach while enabled"
        ATTACHED='' ENABLED=''
        attach
        now=$(bytes)
        [ "$now" = "$ORIG" ] || fail "cycle $i: after detach the code is $now, expected $ORIG"
        alive "detach"
        # Detach drops the scripts with the address list.
        put_script
        how="detach restored"
    else
        api POST "/api/scripts/$NAME/disable"
        expect 204 "cycle $i: disable"
        ENABLED=
        now=$(bytes)
        [ "$now" = "$ORIG" ] || fail "cycle $i: after disable the code is $now, expected $ORIG"
        st=$(script_state)
        [ "$st" = "false " ] || fail "cycle $i: after disable the script reads '$st' (enabled error)"
        alive "disable"
        how="disable restored"
    fi
    printf 'PASS  cycle %d/%d: enabled (jump), %s %s\n' "$i" "$CYCLES" "$how" "$now"
    i=$((i + 1))
done

echo "PASS  $CYCLES cycles, process $PID alive, code at $ADDR as it was"
