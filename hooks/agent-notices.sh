#!/bin/sh
# Zero-turn passive notice helper for Herdr agent terminals (Claude Code hooks).
# - register: records that this terminal's session has passive notice hooks active.
# - drain <EventName>: atomically drains ~/.local/state/herdr/agent-notices/$HC_TERMINAL_ID.jsonl
#   and prints Claude Code hookSpecificOutput JSON with compact additionalContext.
set -eu

addr="${HC_TERMINAL_ID:-}"
[ -n "$addr" ] || exit 0
case "$addr" in
  */*|*..*|*[!A-Za-z0-9._-]*) exit 0 ;;
esac

dir="$HOME/.local/state/herdr/agent-notices"
mode="${1:-drain}"

if [ "$mode" = "register" ]; then
  mkdir -p "$dir/.hooked"
  now_ms="$(python3 -c 'import time; print(int(time.time()*1000))' 2>/dev/null || echo "$(date +%s)000")"
  tmp="$dir/.hooked/.tmp.$$"
  printf '{"at":%s}\n' "$now_ms" > "$tmp"
  mv -f "$tmp" "$dir/.hooked/$addr"
  exit 0
fi

file="$dir/$addr.jsonl"
[ -s "$file" ] || exit 0

event="${2:-UserPromptSubmit}"
tmp="$dir/.draining.$addr.$$"
mv "$file" "$tmp" 2>/dev/null || exit 0

python3 - "$tmp" "$event" <<'PY' 2>/dev/null || true
import json, os, sys

path, event = sys.argv[1], sys.argv[2]
lines = []
try:
    with open(path, "r", encoding="utf-8") as fh:
        for raw in fh:
            raw = raw.strip()
            if not raw:
                continue
            try:
                item = json.loads(raw)
                text = item.get("text")
                if isinstance(text, str) and text.strip():
                    lines.append(text.strip())
            except Exception:
                lines.append(raw)
finally:
    try:
        os.unlink(path)
    except OSError:
        pass

if lines:
    print(json.dumps({
        "hookSpecificOutput": {
            "hookEventName": event,
            "additionalContext": "\n".join(lines),
        }
    }, ensure_ascii=False))
PY
