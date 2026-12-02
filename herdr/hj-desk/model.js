// The Snapshot is the app's published read model, not a second source of work or agent state.
const versions = new Set([4, 5, 6]);
const statusOrder = new Map([["blocked", 0], ["done", 1]]);
const records = (value) => list(value).filter(isRecord);
const list = (value) => Array.isArray(value) ? value : [];
const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value) => typeof value === "string" ? value.trim() : "";
const seconds = (value) => Number.isSafeInteger(value) && Math.abs(value) <= 8_640_000_000_000 ? value : null;
const id = (value) => Number.isSafeInteger(value) && value > 0 ? value : null;

// store::save writes .json.tmp first. Only the final name is a published Snapshot.
export const isSnapshotFile = (file) => /^(?:[a-z0-9-]{1,40}|[a-z0-9-]{0,40}~[a-f0-9]{16})\.json$/.test(file);

function projectWork(items) {
  const byRepo = new Map(), attention = new Map();
  for (const item of records(items)) {
    const repo = text(item.repo), branch = text(item.branch);
    if (!repo || !branch) continue;
    const agents = records(item.agents).flatMap((agent) => {
      const address = text(agent.address), status = text(agent.status);
      return address && status ? [{ address, status, name: text(agent.name) || text(agent.agent) || address }] : [];
    });
    const work = {
      branch, tickets: list(item.tickets).map(text).filter(Boolean),
      worktree: text(item.worktree?.path),
      servers: records(item.servers).filter(server => text(server.address)).length,
      prs: records(item.prs).flatMap((pr) => id(pr.id) ? [{ id: pr.id, state: text(pr.state) }] : []),
      agents,
    };
    if (!byRepo.has(repo)) byRepo.set(repo, { repo, items: [] });
    byRepo.get(repo).items.push(work);
    for (const agent of agents) {
      const rank = statusOrder.get(agent.status);
      const previous = attention.get(agent.address);
      if (rank !== undefined && (!previous || rank < statusOrder.get(previous.status))) {
        attention.set(agent.address, { ...agent, repo, branch, ticket: work.tickets[0] ?? "" });
      }
    }
  }
  return {
    groups: [...byRepo.values()],
    needsYou: [...attention.values()].sort((a, b) => statusOrder.get(a.status) - statusOrder.get(b.status)),
  };
}

function feedTarget(target) {
  if (target?.kind === "ticket") return text(target.key);
  if (target?.kind === "pull-request" && id(target.pr_id)) return [text(target.repo), `PR #${target.pr_id}`].filter(Boolean).join(" · ");
  return "";
}

function projectFeed(feed) {
  return records(feed).flatMap((item) => {
    const at = seconds(item.at), target = feedTarget(item.target);
    const title = text(item.title), excerpt = text(item.excerpt);
    return at !== null && (title || excerpt || target) ? [{ at, target, title, excerpt, author: text(item.author) }] : [];
  }).sort((a, b) => b.at - a.at);
}

function projectTickets(data) {
  const tickets = new Map();
  function add(tracker, ticket) {
    const key = text(ticket?.key);
    if (!key) return;
    const identity = JSON.stringify([tracker, key]);
    const row = { key, title: text(ticket.title), status: text(ticket.status?.name), updated: seconds(ticket.updated) };
    const current = tickets.get(identity);
    if (!current || (row.updated ?? -Infinity) > (current.updated ?? -Infinity)) tickets.set(identity, row);
  }
  for (const view of records(isRecord(data.ticket_views) ? Object.values(data.ticket_views) : [])) {
    for (const ticket of records(view.tickets)) add(text(view.tracker_id), ticket);
  }
  for (const entry of records(data.ticket_details)) {
    add(text(entry.connection?.source?.id), entry.detail?.ticket);
  }
  return [...tickets.values()].sort((a, b) => (b.updated ?? 0) - (a.updated ?? 0) || a.key.localeCompare(b.key));
}

// Match Rust's desk_cache_name: FNV-1a over the name's UTF-8 bytes. A
// shared Forge feed entry can carry a different Desk's name.
function matchesDeskHash(name, expected) {
  if (!text(name)) return false;
  let bytes;
  try { bytes = encodeURIComponent(name).replace(/%([a-f0-9]{2})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16))); }
  catch { return false; }
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes) hash = BigInt.asUintN(64, (hash ^ BigInt(byte.charCodeAt(0))) * 0x100000001b3n);
  return hash.toString(16).padStart(16, "0") === expected;
}

function deskName(fileId, data) {
  const [slug, hash] = fileId.split("~");
  if (!hash) return slug;
  const names = new Set([
    ...records(data.ticket_details).map(entry => entry.connection?.source?.desk),
    ...records(data.feed).map(item => item.desk),
  ]);
  const exact = [...names].find(name => matchesDeskHash(name, hash));
  return exact || (slug ? slug.replace(/(^|-)([a-z])/g, (_, prefix, first) => (prefix ? " " : "") + first.toUpperCase()) : `Desk ${hash.slice(0, 6)}`);
}

export function parseSnapshot(file, raw) {
  if (!isSnapshotFile(file) || typeof raw !== "string") return null;
  let stored;
  try { stored = JSON.parse(raw); } catch { return null; }
  if (!versions.has(stored?.version) || !isRecord(stored.data)) return null;
  const fileId = file.slice(0, -5);
  const { data } = stored;
  return {
    id: fileId, name: deskName(fileId, data), writtenAt: seconds(stored.written_at),
    ...projectWork(data.items), feed: projectFeed(data.feed), tickets: projectTickets(data),
  };
}

export function orderedDesks(desks) {
  return desks.filter(Boolean).sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
}

export function activeDesk(desks, selected) {
  return desks.find(desk => desk.id === selected) ?? desks[0] ?? null;
}
