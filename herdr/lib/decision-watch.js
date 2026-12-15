// Herdr persists shared() to disk. Publish ownership and invalidation only, never
// a second copy of the questions, credentials, answers or delivery tokens.
const LEASE_MS = 30000;

export function createDecisionWatch({ scope, shared, setShared, lead, yieldWatch, invalidate, syncJournals }) {
  const key = `hj-inbox.watch:${scope}`;
  const id = `${Date.now()}:${Math.random()}`;
  let running = false, owner = false, timer, seen;

  function follow(cx) {
    if (!running) return;
    const other = shared(key);
    const now = Date.now();
    const valid = other?.until > now && other.until <= now + LEASE_MS;
    // A paused view can miss both the takeover and its successor's close.
    // Its previous watch promises may already have settled without rearming.
    if (owner && other?.id !== id) {
      owner = false;
      timer = null;
      yieldWatch();
    }
    if (other?.id === id || !valid) {
      if (!owner || !valid || other.until <= now + LEASE_MS / 2) {
        setShared(key, { id, until: now + LEASE_MS, revision: seen });
      }
      if (!owner) {
        owner = true;
        timer = null;
        lead(cx);
      }
      syncJournals(cx);
    } else if (seen !== other.revision) {
      seen = other.revision;
      invalidate(cx);
    }
    if (timer) return;
    const ticket = timer = {};
    cx.timer.after(owner ? LEASE_MS / 2 : Math.max(1, other.until - now + 1), cx => {
      if (timer !== ticket) return;
      timer = null;
      follow(cx);
    });
  }

  return {
    start(cx) {
      running = true;
      seen = shared(key)?.revision;
      follow(cx);
    },
    follow,
    owns: () => owner && shared(key)?.id === id,
    publish() {
      const lease = shared(key);
      if (!owner || lease?.id !== id) return;
      seen = `${id}/${Math.random()}`;
      setShared(key, { ...lease, revision: seen });
    },
    stop() {
      running = owner = false;
      timer = null;
      if (shared(key)?.id === id) setShared(key, null);
    },
  };
}
