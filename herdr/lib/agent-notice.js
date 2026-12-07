// Passive notices are consumed by the terminal's hooks, not pasted into its prompt.
// The hook owns the same JSONL and drains it by rename without this lock.
// Serialize mod readers and appenders; use the same atomic rename to win a
// take-back against the hook. A private sidecar keeps the text until HC and the
// ADE receipt both succeed, including across app restart.
const NOTICE_QUEUE = String.raw`
import fcntl, json, os, sys
from pathlib import Path

op, directory, address, value = sys.argv[1:]
root = Path(directory)
if op == 'discard' and not root.exists():
    sys.exit(0)
root.mkdir(parents=True, exist_ok=True)
queue = root / (address + '.jsonl')
staged = root / ('.returning.' + address)

def append(raw):
    if not raw:
        return
    # A hook can rename after open but before write. Repeat on a new queue if
    # necessary so the write survives even when a hook already read the old one.
    while True:
        with queue.open('ab', buffering=0) as file:
            if file.write(raw) != len(raw):
                raise OSError('short notice write')
            try:
                if os.fstat(file.fileno()).st_ino == queue.stat().st_ino:
                    return
            except FileNotFoundError:
                pass

def text_for(raw):
    try:
        item = json.loads(raw)
        if item.get('comment_id') == value and isinstance(item.get('text'), str):
            return item['text']
    except (ValueError, UnicodeError, AttributeError):
        pass
    return None

def has_notice():
    try:
        return any(text_for(raw) is not None for raw in queue.read_bytes().splitlines())
    except FileNotFoundError:
        return False

def discard_staged():
    append(b''.join(raw for raw in staged.read_bytes().splitlines(keepends=True) if text_for(raw) is None))
    staged.unlink()

with (root / ('.handoff.' + address + '.lock')).open('ab') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    taken = root / ('.taken.' + address + '.' + value) if op != 'append' else None
    if op == 'discard':
        if staged.exists():
            discard_staged()
        if has_notice():
            try:
                queue.rename(staged)
            except FileNotFoundError:
                pass # The hook already owns the queue.
            else:
                discard_staged()
        taken.unlink(missing_ok=True)
        taken.with_suffix(taken.suffix + '.tmp').unlink(missing_ok=True)
        sys.exit(0)
    if staged.exists():
        # A killed take-back may have partly restored the queue. Duplicate
        # notices are cheaper than losing the remaining entries.
        append(staged.read_bytes())
        staged.unlink()
    if op == 'append':
        append(value.encode('utf-8') + b'\n')
        sys.exit(0)
    if op == 'finish':
        taken.unlink(missing_ok=True)
        sys.exit(0)
    if taken.exists():
        if op == 'take':
            sys.stdout.buffer.write(taken.read_bytes())
        else:
            print('pending')
        sys.exit(0)
    present = has_notice()
    if op == 'pending':
        print('pending' if present else 'drained')
    elif present:
        try:
            queue.rename(staged)
        except FileNotFoundError:
            sys.exit(2) # The hook won the rename; observe again later.
        selected, keep = None, []
        for raw in staged.read_bytes().splitlines(keepends=True):
            text = text_for(raw)
            if text is None:
                keep.append(raw)
            else:
                selected = text
        if selected is not None:
            tmp = taken.with_suffix(taken.suffix + '.tmp')
            tmp.write_bytes(selected.encode('utf-8'))
            tmp.replace(taken)
        append(b''.join(keep))
        staged.unlink()
        if selected is not None:
            sys.stdout.write(selected)
`;

export const supportsNoticeAddress = (address) => typeof address === "string"
  && /^[A-Za-z0-9._-]+$/.test(address) && !address.includes("..");

export function createAgentNotices({ home, readTextFile, exec }) {
  const folder = () => `${home()}/.local/state/herdr/agent-notices`;
  function queue(op, address, value) {
    if (!supportsNoticeAddress(address)) throw new Error("Unsupported local notice address");
    if (op !== "append" && !/^[\w-]+\.[\w-]+$/.test(value)) throw new Error("Invalid comment ID");
    return exec("python3", ["-c", NOTICE_QUEUE, op, folder(), address, value], { timeout: 3000 });
  }

  return {
    folder,
    async isHooked(address, createdMs = 0) {
      if (!supportsNoticeAddress(address)) return false;
      try {
        const raw = await readTextFile(`${folder()}/.hooked/${address}`);
        const marker = JSON.parse(raw);
        // HC addresses can be reused. Allow the original five-second clock tolerance.
        return Number.isFinite(marker?.at) && (!createdMs || marker.at >= createdMs - 5000);
      } catch {
        return false;
      }
    },
    append: async (address, notice) => queue("append", address, JSON.stringify(notice)),
    pending: async (address, commentId) => queue("pending", address, commentId),
    take: async (address, commentId) => queue("take", address, commentId),
    finish: async (address, commentId) => queue("finish", address, commentId),
    discard: async (address, commentId) => queue("discard", address, commentId),
  };
}
