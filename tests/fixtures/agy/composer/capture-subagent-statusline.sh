#!/usr/bin/env bash
# Model-free capture of agy screens with a custom statusline and an active background
# subagent, including parent-idle, draft, parent-busy, help overlay, parent permission
# prompt, subagent approval banner, and alt+j subagent approval picker (ht-ka7p).
#
# Usage: HT_AGY_BIN=/path/to/agy tests/fixtures/agy/composer/capture-subagent-statusline.sh [OUT_DIR]
set -u
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
OUT=${1:-$HERE}
: "${HT_AGY_BIN:?set HT_AGY_BIN to the genuine agy binary}"
[ -x "$HT_AGY_BIN" ] || { echo "HT_AGY_BIN is not executable: $HT_AGY_BIN" >&2; exit 1; }
mkdir -p "$OUT"
# shellcheck source=../../../../scripts/lib/isolated-herdr.sh
. "$REPO/scripts/lib/isolated-herdr.sh"
ih_trap_install
REAL_HOME=$(cd ~ && pwd)

ROOT=$(ih_root_new) || exit 1
ROOT=$(cd "$ROOT" && pwd -P)
ih_start "$ROOT" agy-subagent-statusline || exit 1
mkdir -p "$ROOT/tmp" "$ROOT/ctl" "$ROOT/ws"
hd() { ( IFS='
'; exec env $(ih_env_args "$ROOT") "$IH_HERDR" "$@" ); }

SANDBOX=
if [ -x /usr/bin/sandbox-exec ]; then
    sed -e "s|<REAL_HOME>|$REAL_HOME|g" -e "s|<ROOT>|$ROOT|g" \
        "$REPO/scripts/agy-sandbox/loopback.sb.in" > "$ROOT/loopback.sb"
    SANDBOX="/usr/bin/sandbox-exec -f $ROOT/loopback.sb"
fi

cat > "$ROOT/statusline.sh" <<'SH'
#!/bin/sh
cat >/dev/null
printf '%s\n' '████░░░░░░░░░░░░░░░░ 18%/1m | Fake Model (Medium) | wk:100%/100% | aisw:default | !sbx | art:2 | sub:1'
SH
chmod +x "$ROOT/statusline.sh"

mkdir -p "$ROOT/home/.gemini/antigravity-cli"
cat > "$ROOT/home/.gemini/antigravity-cli/settings.json" <<JSON
{
  "altScreenMode": "never",
  "modelProvider": "gemini",
  "permissions": {"allow": ["command(sleep)"]},
  "statusLine": {"type": "command", "command": "sh $ROOT/statusline.sh"},
  "trustedWorkspaces": ["$ROOT/ws"]
}
JSON

# Role-aware loopback fake Gemini server so parent and child requests do not race.
cat > "$ROOT/fake_server.py" <<'PY'
import http.server, json, os, sys, threading, time
CTL = sys.argv[1]
lock = threading.Lock()
def pop(name):
    q = os.path.join(CTL, name)
    try: items = json.load(open(q))
    except Exception: items = []
    if not items: return {"text": "DONE-default"}
    head = items.pop(0); json.dump(items, open(q, 'w')); return head
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def send(self, obj, stream):
        data = json.dumps(obj).encode()
        if stream: data = b"data: " + data + b"\r\n\r\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(data))); self.send_header("Connection", "close"); self.end_headers()
        self.wfile.write(data)
    def do_GET(self):
        self.send({"models":[{"name":"models/gemini-3.8-flash","supportedGenerationMethods":["generateContent"]}]}, False)
    def do_POST(self):
        n = int(self.headers.get('Content-Length','0')); raw = self.rfile.read(n)
        try: body = json.loads(raw)
        except Exception: body = {}
        path = self.path.split('?')[0]
        stream = 'streamGenerateContent' in path
        with lock:
            if ':countTokens' in path:
                self.send({"totalTokens": 32}, False); return
            if 'flash-lite' in path:
                item = {"text": "Probe title"}
            else:
                is_child = any(
                    isinstance(p.get("text"), str) and "CHILD-MARKER" in p["text"] and "spawn" not in p["text"]
                    for c in body.get("contents", []) for p in c.get("parts", [])
                )
                item = pop('child_queue.json' if is_child else 'parent_queue.json')
        if 'sleep' in item: time.sleep(item['sleep'])
        parts = [{"functionCall": {"name": item['call'], "args": item.get('args', {})}}] if 'call' in item else [{"text": item['text']}]
        self.send({"candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP","index":0}],
                   "usageMetadata":{"promptTokenCount":32,"candidatesTokenCount":2,"totalTokenCount":34},"modelVersion":"fake"}, stream)
s = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
open(os.path.join(CTL,'port'),'w').write(str(s.server_port))
s.serve_forever()
PY
python3 "$ROOT/fake_server.py" "$ROOT/ctl" >/dev/null 2>&1 &
FAKE_PID=$!
for _ in $(seq 50); do [ -s "$ROOT/ctl/port" ] && break; sleep 0.1; done
PORT=$(cat "$ROOT/ctl/port")

cat > "$ROOT/run-agy.sh" <<SH
#!/bin/sh
printf '\033[H\033[2J'
cd "$ROOT/ws"
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$ROOT/home" TMPDIR="$ROOT/tmp" \\
  XDG_CONFIG_HOME="$ROOT/home/.config" XDG_CACHE_HOME="$ROOT/home/.cache" \\
  XDG_DATA_HOME="$ROOT/home/.local/share" XDG_STATE_HOME="$ROOT/home/.local/state" \\
  GEMINI_API_KEY=dummy GOOGLE_GEMINI_BASE_URL="http://127.0.0.1:$PORT" \\
  TERM=xterm-256color LANG=en_US.UTF-8 \\
  $SANDBOX "$HT_AGY_BIN" "\$@"
sleep 600
SH
chmod +x "$ROOT/run-agy.sh"

set_queues() {
    python3 - "$ROOT" "$1" "$2" <<'PY'
import json, sys
root, p_expr, c_expr = sys.argv[1], sys.argv[2], sys.argv[3]
def text(t, sleep=None):
    d = {"text": t}
    if sleep: d["sleep"] = sleep
    return d
def call(name, args): return {"call": name, "args": args}
def spawn(prompt): return call("invoke_subagent", {"TypeName": "self", "Role": "Probe Child", "Prompt": prompt, "Model": "inherit"})
def sh(cmd): return call("run_command", {"CommandLine": cmd, "WaitMsBeforeAsync": 2000, "toolSummary": "Run " + cmd})
open(root + "/ctl/parent_queue.json", "w").write(json.dumps(eval(p_expr)))
open(root + "/ctl/child_queue.json", "w").write(json.dumps(eval(c_expr)))
PY
}
screen() { hd agent read "$PANE" --source detection 2>/dev/null; }
screen_has() { screen | grep -qF -- "$1"; }
wait_screen() {
    local i=0 limit=$((${2:-20} * 5))
    while [ $i -lt $limit ]; do screen_has "$1" && return 0; sleep 0.2; i=$((i + 1)); done
    echo "wait_screen: '$1' not seen" >&2; return 1
}
start_pane() {
    hd workspace create --cwd "$ROOT/ws" --label "$1" > "$ROOT/ws-$1.json"
    PANE=$(sed -n 's/.*"root_pane":{[^}]*"pane_id":"\([^"]*\)".*/\1/p' "$ROOT/ws-$1.json")
    hd pane run "$PANE" "PS1='% '; clear" >/dev/null; sleep 0.5
    hd pane run "$PANE" "exec $ROOT/run-agy.sh" >/dev/null
    local i=0
    while [ $i -lt 150 ]; do
        if screen_has "Choose your color scheme"; then hd pane send-keys "$PANE" enter >/dev/null
        elif screen_has "Terms of Service"; then hd pane send-keys "$PANE" down right >/dev/null; sleep 0.5; hd pane send-keys "$PANE" enter >/dev/null
        elif screen_has "Fake Model (Medium)"; then sleep 1; return 0; fi
        sleep 0.4; i=$((i + 1))
    done
    return 1
}
snap() {
    screen | sed "s|$ROOT|<root>|g" > "$OUT/$1.read-detection.txt"
    echo "captured $1 ($(wc -l < "$OUT/$1.read-detection.txt") lines)"
}
type_text() { hd pane send-text "$PANE" "$1" >/dev/null; sleep 0.8; }
key() { hd pane send-keys "$PANE" "$@" >/dev/null; sleep 0.8; }

start_pane sub-idle || exit 1
set_queues \
    '[spawn("CHILD-MARKER slow work"), text("parent standing by"), text("parent slow reply", sleep=40)]' \
    '[text("child done late", sleep=90)]'
type_text "spawn a background child"; key enter
wait_screen "parent standing by" 25 || exit 1
wait_screen "● Agent(" 15 || exit 1
sleep 2
snap statusline-subagent-idle
type_text "hello draft"
snap statusline-subagent-draft
key ctrl+u; key ctrl+u
type_text "?"
snap statusline-subagent-help-overlay
key esc
type_text "busy parent turn"; key enter
wait_screen "Generating" 15 || exit 1
snap statusline-subagent-parent-busy
hd pane close "$PANE" >/dev/null 2>&1; sleep 0.5

start_pane perm || exit 1
set_queues '[sh("echo parent-perm-test"), text("DONE")]' '[]'
type_text "run echo"; key enter
wait_screen "Run this command" 25 || exit 1
sleep 1
snap statusline-permission-prompt
hd pane close "$PANE" >/dev/null 2>&1; sleep 0.5

start_pane sub-approval || exit 1
set_queues \
    '[spawn("CHILD-MARKER run echo"), text("parent waiting on approval")]' \
    '[sh("echo subagent-needs-approval"), text("child finished echo")]'
type_text "spawn an approval child"; key enter
wait_screen "ctrl+k approve" 25 || exit 1
sleep 1
snap statusline-subagent-approval
key alt+j
sleep 1
snap statusline-subagent-approval-manage
key esc
hd pane close "$PANE" >/dev/null 2>&1
kill "$FAKE_PID" 2>/dev/null || true
echo "capture done"
