#!/bin/sh
# End-to-end test: drives dowserd's HTTP API against a live target process.
# Needs curl and jq. Binaries come from PATH or DOWSERD / TARGET env vars.
set -eu

DOWSERD=${DOWSERD:-dowserd}
TARGET=${TARGET:-target}
PW=e2e-secret-pass
BASE=http://127.0.0.1:8787
TMP=$(mktemp -d)
DPID=
TPID=

cleanup() {
    [ -n "$DPID" ] && kill "$DPID" 2>/dev/null || true
    [ -n "$TPID" ] && kill "$TPID" 2>/dev/null || true
    rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

pass() { printf 'PASS  %s\n' "$1"; }
fail() {
    printf 'FAIL  %s\n' "$1"
    [ -f "$TMP/body" ] && { printf '      last response: '; cat "$TMP/body"; echo; }
    [ -f "$TMP/dowserd.log" ] && { echo '--- dowserd log ---'; tail -n 20 "$TMP/dowserd.log"; }
    exit 1
}
# check <description> <expected> <actual>
check() {
    if [ "$2" = "$3" ]; then pass "$1"; else fail "$1 (expected '$2', got '$3')"; fi
}

# api <METHOD> <path> [json]: sets $CODE, body in $TMP/body
api() {
    if [ $# -ge 3 ]; then
        CODE=$(curl -s -o "$TMP/body" -w '%{http_code}' -X "$1" "$BASE$2" \
            -H "Authorization: Bearer $PW" -H 'Content-Type: application/json' -d "$3")
    else
        CODE=$(curl -s -o "$TMP/body" -w '%{http_code}' -X "$1" "$BASE$2" \
            -H "Authorization: Bearer $PW")
    fi
}
body() { jq -r "$1" "$TMP/body"; }

# scan <json>: start a scan and wait until it finishes
scan() {
    api POST /api/scan "$1"
    check "POST /api/scan $1 -> 202" 202 "$CODE"
    i=0
    while :; do
        api GET /api/status
        [ "$(body .job)" = null ] && break
        i=$((i + 1))
        [ $i -le 600 ] || fail "scan did not finish within 60s"
        sleep 0.1
    done
    err=$(body '.tabs[0].error // ""')
    [ -z "$err" ] || fail "scan reported error: $err"
}
count() { api GET /api/status; body .tabs[0].count; }

# Commands go to the target through a FIFO; replies are lines in its log.
tsend() { echo "$1" >&3; }
tprint() {
    n=$(wc -l <"$TMP/target.log")
    tsend print
    i=0
    while [ "$(wc -l <"$TMP/target.log")" -le "$n" ]; do
        i=$((i + 1))
        [ $i -le 50 ] || fail "target did not answer print"
        sleep 0.1
    done
    tail -n 1 "$TMP/target.log"
}
tfield() { tprint | tr ' ' '\n' | sed -n "s/^$1=//p"; }

# --- start target and daemon ---
mkfifo "$TMP/cmd"
"$TARGET" <"$TMP/cmd" >"$TMP/target.log" &
TPID=$!
exec 3>"$TMP/cmd"
i=0
until grep -q '^ready$' "$TMP/target.log"; do
    i=$((i + 1))
    [ $i -le 50 ] || fail "target did not start"
    sleep 0.1
done
TARGET_PID=$(sed -n 's/^pid=//p' "$TMP/target.log")
pass "target started (pid $TARGET_PID)"

DOWSER_PASSWORD=$PW "$DOWSERD" --listen 127.0.0.1:8787 --uid=-1 --web /nonexistent --data "$TMP/data" \
    >"$TMP/dowserd.log" 2>&1 &
DPID=$!
i=0
until curl -s -o /dev/null -H "Authorization: Bearer $PW" "$BASE/api/status"; do
    i=$((i + 1))
    [ $i -le 100 ] || fail "dowserd did not come up"
    kill -0 "$DPID" 2>/dev/null || fail "dowserd exited"
    sleep 0.1
done
pass "dowserd up"

# --- auth ---
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/status")
check "no password -> 401" 401 "$CODE"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer wrong' "$BASE/api/status")
check "wrong password -> 401" 401 "$CODE"

# --- processes and attach ---
api GET /api/processes
check "GET /api/processes -> 200" 200 "$CODE"
found=$(jq -r --argjson p "$TARGET_PID" '[.[] | select(.pid == $p)] | length' "$TMP/body")
check "target listed by pid" 1 "$found"
name=$(jq -r --argjson p "$TARGET_PID" '.[] | select(.pid == $p) | .name' "$TMP/body")
check "target short name" target "$name"

api POST /api/attach "{\"pid\":$TARGET_PID}"
check "attach -> 200" 200 "$CODE"

# --- int32: first scan, narrow to one match ---
expected=123456
scan '{"type":"int32","op":"eq","value":"123456","aligned":true}'
n=$(count)
[ "$n" -ge 1 ] || fail "first scan found no matches"
pass "first scan int32=123456 ($n matches)"

tries=0
while :; do
    expected=$((expected + 1))
    tsend inc
    sleep 0.1
    scan "{\"type\":\"int32\",\"op\":\"eq\",\"value\":\"$expected\",\"aligned\":true}"
    n=$(count)
    [ "$n" -eq 1 ] && break
    tries=$((tries + 1))
    [ $tries -lt 5 ] || fail "could not narrow int32 to one match (still $n)"
done
check "int32 narrowed to exactly 1 match" 1 "$n"

api GET '/api/results?offset=0&limit=100'
check "GET /api/results -> 200" 200 "$CODE"
check "results total" 1 "$(body .total)"
check "results current value" "$expected" "$(body '.items[0].value')"
INT_ADDR=$(body '.items[0].address')

api POST /api/write "{\"address\":\"$INT_ADDR\",\"type\":\"int32\",\"value\":\"999\"}"
check "write 999 -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
check "target counter=999" 999 "$(tfield counter)"

# --- float32 ---
api POST /api/reset
check "reset -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
scan '{"type":"float32","op":"eq","value":"87.5","aligned":true}'
n=$(count)
[ "$n" -ge 1 ] || fail "float scan found no matches"
pass "first scan float32=87.5 ($n matches)"

api GET '/api/results?offset=0&limit=1000'
if [ "$n" -eq 1 ]; then
    FLOAT_ADDR=$(body '.items[0].address')
else
    # The target cannot change its float, so probe each candidate instead.
    FLOAT_ADDR=
    for a in $(body '.items[].address'); do
        api POST /api/write "{\"address\":\"$a\",\"type\":\"float32\",\"value\":\"11.25\"}"
        if [ "$(tfield health)" = 11.25 ]; then FLOAT_ADDR=$a; break; fi
    done
    [ -n "$FLOAT_ADDR" ] || fail "no float candidate is the target's health"
fi
pass "float address found ($FLOAT_ADDR)"
api POST /api/write "{\"address\":\"$FLOAT_ADDR\",\"type\":\"float32\",\"value\":\"50.25\"}"
check "write 50.25 -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
check "target health=50.25" 50.25 "$(tfield health)"

# --- freeze ---
api POST /api/watch "{\"address\":\"$INT_ADDR\",\"type\":\"int32\",\"label\":\"counter\"}"
check "add watch -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
api GET /api/watch
WID=$(jq -r --arg a "$INT_ADDR" '[.[] | select((.address | ascii_downcase) == ($a | ascii_downcase))][0].id' "$TMP/body")
[ -n "$WID" ] && [ "$WID" != null ] || fail "watch entry not listed"
pass "watch entry $WID listed"

api PATCH "/api/watch/$WID" '{"frozen":true,"value":"4242"}'
check "freeze -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
for _ in 1 2 3; do
    tsend inc
    sleep 0.3
done
check "frozen counter=4242" 4242 "$(tfield counter)"

api PATCH "/api/watch/$WID" '{"frozen":false}'
check "unfreeze -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
sleep 0.3
tsend inc
sleep 0.2
check "counter moves after unfreeze" 4243 "$(tfield counter)"
api DELETE "/api/watch/$WID"
check "remove watch -> 2xx" 2 "$(echo "$CODE" | cut -c1)"

# --- pause while scanning (SIGSTOP/SIGCONT) ---
api POST /api/reset
scan '{"type":"int32","op":"eq","value":"4243","pause":true}'
[ "$(count)" -ge 1 ] || fail "paused scan found no matches"
pass "paused scan found the counter"
check "target running after paused scan" R_or_S "$(awk '{print ($3 == "T" ? "T" : "R_or_S")}' /proc/"$TARGET_PID"/stat)"
check "target answers after paused scan" 4243 "$(tfield counter)"
state() { awk '{print $3}' /proc/"$TARGET_PID"/stat; }
api POST /api/pause '{"paused":true}'
check "pause -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
check "target stopped while paused" T "$(state)"
api GET /api/status
check "status paused" true "$(body .paused)"
api POST /api/pause '{"paused":false}'
check "target running after resume" R_or_S "$(state | awk '{print ($1 == "T" ? "T" : "R_or_S")}')"

# --- module+offset and pointer paths ---
ROOT=$(sed -n 's/^root=//p' "$TMP/target.log")
api GET /api/modules
MSTART=$(body '[.[] | select(.name == "target")][0].start')
[ -n "$MSTART" ] && [ "$MSTART" != null ] || fail "target module not listed"
OFF=$(printf '0x%x' $((ROOT - MSTART)))
api POST /api/watch "{\"base\":\"target+$OFF\",\"offsets\":[\"0x0\"],\"type\":\"int32\",\"label\":\"via pointer\"}"
check "add pointer watch -> 201" 201 "$CODE"
api GET /api/watch
PID_W=$(body '.[] | select(.label == "via pointer") | .id')
check "pointer watch reads the counter" "$(tfield counter)" "$(body ".[] | select(.id == $PID_W) | .value")"
api PATCH "/api/watch/$PID_W" '{"frozen":true,"value":"5150"}'
tsend move
sleep 0.4
check "freeze follows the pointer after the object moves" 5150 "$(tfield counter)"
api PATCH "/api/watch/$PID_W" '{"frozen":false}'
api DELETE "/api/watch/$PID_W"
scan '{"type":"int32","op":"eq","value":"5150"}'
api GET /api/results
check "heap result has no static name" null "$(body '.items[0].static')"
api POST /api/reset
scan '{"type":"int64","op":"eq","value":"0xd05e4d0e"}'
api GET /api/results
STATIC=$(body '[.items[] | select(.static != null)][0].static')
check "static result named target+offset" "target+$(printf '0x%x' $((ROOT - 8 - MSTART)))" "$STATIC"
api POST /api/reset

# --- pointer scan: finds the static path to the heap counter ---
api POST /api/watch "{\"base\":\"target+$OFF\",\"offsets\":[\"0x0\"],\"type\":\"int32\",\"label\":\"find\"}"
api GET /api/watch
CADDR=$(body '.[] | select(.label == "find") | .address')
api POST /api/pointers "{\"address\":\"$CADDR\",\"maxDepth\":3}"
check "POST /api/pointers -> 202" 202 "$CODE"
i=0
while :; do
    api GET /api/status
    [ "$(body .job)" = null ] && break
    i=$((i + 1))
    [ $i -le 600 ] || fail "pointer scan did not finish within 60s"
    sleep 0.1
done
[ "$(body .pointers[0].error)" = null ] || fail "pointer scan error: $(body .pointers[0].error)"
pass "pointer scan: $(body .pointers[0].count) paths, $(body .pointers[0].entries) pointers in the map, $(body .pointers[0].durationMs) ms"
api GET "/api/pointers?limit=1000&type=int32"
FOUND=$(body "[.items[] | select(.base == \"target+$OFF\" and .offsets == [\"0x0\"])] | length")
check "pointer scan finds target+$OFF -> [0x0]" 1 "$FOUND"
check "the path reads the counter" "$(tfield counter)" "$(body "[.items[] | select(.base == \"target+$OFF\" and .offsets == [\"0x0\"])][0].value")"
# The object moves (as after a restart): a rescan by value keeps the static path.
BEFORE=$(body .total)
tsend move
sleep 0.2
api POST /api/pointers/rescan "{\"type\":\"int32\",\"value\":\"$(tfield counter)\"}"
check "POST /api/pointers/rescan -> 202" 202 "$CODE"
i=0
while :; do
    api GET /api/status
    [ "$(body .job)" = null ] && break
    i=$((i + 1))
    [ $i -le 300 ] || fail "pointer rescan did not finish within 30s"
    sleep 0.1
done
pass "rescan kept $(body .pointers[0].count) of $BEFORE paths"
api GET "/api/pointers?limit=1000&type=int32"
check "rescan keeps target+$OFF -> [0x0]" 1 "$(body "[.items[] | select(.base == \"target+$OFF\" and .offsets == [\"0x0\"])] | length")"
api POST /api/files/pointers '{"name":"counter"}'
check "save pointer list -> 204" 204 "$CODE"
F="$TMP/data/target/pointers/counter.txt"
check "saved list is private (0600)" 600 "$(stat -c %a "$F")"
grep -q "^target+$OFF 0x0$" "$F" || fail "saved list lacks target+$OFF 0x0"
pass "saved list holds the path"
api POST /api/pointer-tabs
TAB2=$(body .id)
api POST "/api/files/pointers/load?tab=$TAB2" '{"name":"counter"}'
check "load pointer list into a new tab -> 204" 204 "$CODE"
api GET "/api/pointers?tab=$TAB2&type=int32"
check "loaded path reads the counter" "$(tfield counter)" "$(body "[.items[] | select(.base == \"target+$OFF\")][0].value")"
api DELETE "/api/pointer-tabs/$TAB2"
api DELETE /api/pointers
check "clear pointer results -> 204" 204 "$CODE"

# --- unknown-value flow ---
api POST /api/reset
check "reset -> 2xx" 2 "$(echo "$CODE" | cut -c1)"
scan '{"type":"int32","op":"any","aligned":true}'
pass "any scan (snapshot)"
tsend inc
sleep 0.1
scan '{"type":"int32","op":"increased","aligned":true}'
n=$(count)
[ "$n" -ge 1 ] || fail "increased found no matches"
pass "increased ($n matches)"
scan '{"type":"int32","op":"unchanged","aligned":true}'
pass "unchanged ($(count) matches)"

echo
echo "ALL PASSED"
