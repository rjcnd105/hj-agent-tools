import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { runInNewContext } from "node:vm";
import * as model from "../../herdr/hj-desk/model.js";
import declaration from "../../herdr/hj-desk/settings.js";
import { createModConfig } from "../../herdr/lib/mod-config.js";
import { shownIn } from "../../herdr/lib/shown.js";

const shop = "shop~716a5f24e3fe97e9.json", pay = "pay~8dd38519f42fc289.json";
const deskButton = file => `desk-${file.slice(0, -5)}`;
const agent = (address, status) => ({ address, status, agent: "pi", state: "live" });
const item = (repo, branch, fields = {}) => ({ repo, branch, ...fields });
const ticket = (key, title, updated = 7) => ({ key, title, status: { name: "In Progress" }, updated });
const view = (tickets, tracker_id = "tracker") => ({ tracker_id, tickets });
const stored = (version, data = {}, written_at = 1_790_000_000) => JSON.stringify({ version, written_at, data });
const fixture = {
  items: [
    item("shop", "feature/ABC-1-receipt", { tickets: ["ABC-1"], agents: [agent("t1", "done")],
      prs: [{ id: 42, state: "open" }], worktree: { path: "/work/shop-receipt" }, servers: [{ address: "t3" }] }),
    item("catalog", "feature/ABC-2-search", { tickets: ["ABC-2"], agents: [agent("remote/t2", "blocked"), agent("t4", "working")] }),
  ],
  feed: [
    { id: "older", at: 2, desk: "Shop", title: "Build passed", author: "CI", target: { kind: "pull-request", repo: "shop", pr_id: 42 } },
    { id: "newer", at: 3, desk: "Shop", title: "Receipt", author: "Example", excerpt: "Ready for review", target: { kind: "ticket", key: "ABC-1" } },
  ],
  ticket_views: { mine: view([ticket("ABC-1", "Receipt")]), all: view([ticket("ABC-1", "Old title", 3), ticket("ABC-2", "Search", 5)]) },
};

test("projects published v4, v5 and v6 snapshot envelopes without deriving ownership from raw terminals", () => {
  const v5 = model.parseSnapshot(shop, stored(5, fixture));
  const v6 = model.parseSnapshot(shop, stored(6, { ...fixture, unknown: true, repos: [{ id: "shop", drafts: { "/work/shop-receipt": { files: 2 } } }] }));
  assert.deepEqual(v6, v5, "optional v6 Draft metadata does not change the view contract");
  assert.equal(v5.name, "Shop");
  assert.deepEqual(v5.groups.map(group => group.repo), ["shop", "catalog"]);
  assert.deepEqual(v5.groups[0].items[0], {
    branch: "feature/ABC-1-receipt", tickets: ["ABC-1"], worktree: "/work/shop-receipt", servers: 1,
    prs: [{ id: 42, state: "open" }], agents: [{ address: "t1", status: "done", name: "pi" }],
  });
  assert.deepEqual(v5.needsYou.map(({ status, address }) => [status, address]), [["blocked", "remote/t2"], ["done", "t1"]]);
  assert.deepEqual(v5.feed.map(({ target, author, excerpt }) => [target, author, excerpt]), [
    ["ABC-1", "Example", "Ready for review"], ["shop · PR #42", "CI", ""],
  ]);
  assert.deepEqual(v5.tickets.map(({ key, title }) => [key, title]), [["ABC-1", "Receipt"], ["ABC-2", "Search"]]);
  const v4 = model.parseSnapshot(shop, stored(4, { items: fixture.items, ticket_views: fixture.ticket_views, terminals: [agent("t99", "blocked")] }));
  assert.equal(v4.name, "Shop");
  assert.equal(v4.needsYou.some(agent => agent.address === "t99"), false, "a terminal not linked to a Work Item is not shown");
  assert.deepEqual(v4.feed, []);
  assert.equal(v4.writtenAt, 1_790_000_000);
});

test("ignores malformed optional records, temp files and incompatible schemas; selects a Desk by stable file identity", () => {
  for (const raw of [null, "{", "null", stored(3), stored(7), stored(6, [])]) assert.equal(model.parseSnapshot(pay, raw), null);
  for (const file of [`${shop}.tmp`, `../${shop}`, "other.bin"]) assert.equal(model.parseSnapshot(file, stored(6)), null);
  const a = model.parseSnapshot(shop, stored(6, fixture));
  const b = model.parseSnapshot(pay, stored(6, { items: [null, {}, item("pay", "main", { tickets: [2, null], agents: [42, { address: "t9" }] })],
    feed: [false, { at: {}, title: "bad" }], ticket_views: { invalid: null, other: { tickets: false } } }));
  assert.equal(b.name, "Pay");
  assert.deepEqual(b.feed, []);
  assert.deepEqual(b.tickets, []);
  assert.deepEqual(b.needsYou, []);
  assert.deepEqual(b.groups[0].items[0].tickets, []);
  const desks = model.orderedDesks([a, null, b]);
  assert.deepEqual(desks.map(desk => desk.name), ["Pay", "Shop"]);
  assert.equal(model.activeDesk(desks, a.id), a);
  assert.equal(model.activeDesk(desks, "removed"), b);
  assert.equal(model.activeDesk([], a.id), null);
});

test("a shared Forge feed does not identify the Desk that owns its Snapshot", () => {
  const shared = { feed: [fixture.feed[0]] };
  assert.equal(model.parseSnapshot(shop, stored(6, shared)).name, "Shop");
  assert.equal(model.parseSnapshot(pay, stored(6, {
    ...shared, ticket_details: [{ connection: { source: { desk: "Pay", id: "tracker" } }, detail: { ticket: ticket("ABC-3", "Billing") } }],
  })).name, "Pay");
  assert.equal(model.parseSnapshot(pay, stored(6, shared)).name, "Pay", "missing owner evidence falls back to the filename");
  assert.equal(model.parseSnapshot("shop~65f7c71fb473dca5.json", stored(6, {
    feed: [fixture.feed[0], { ...fixture.feed[1], desk: "Shop 배송" }],
  })).name, "Shop 배송", "the filename hashes UTF-8 bytes, not JavaScript string units");
});

const source = await readFile(new URL("../../herdr/hj-desk/main.js", import.meta.url), "utf8");
function element(kind, id) {
  const node = { kind, $id: id, kids: [] };
  const self = new Proxy(node, { get(target, prop) {
    if (prop in target) return target[prop];
    if (prop === "child") return value => { target.kids.push(value); return self; };
    if (prop === "children") return values => { target.kids.push(...values); return self; };
    if (prop === "when") return (cond, fn) => (cond && fn(self), self);
    return value => { target[`$${prop}`] = value; return self; };
  } });
  return self;
}
function flatten(tree) {
  return [tree, ...(typeof tree === "string" ? [] : tree.kids.flatMap(flatten))];
}
function signal() {
  let wake;
  const promise = new Promise(resolve => { wake = resolve; });
  return { promise, wake };
}

async function panel(t, { missing = false, missingParents = false, denyExactWatch = false, checking = false, useDefault = false } = {}) {
  const sandbox = await mkdtemp(join(tmpdir(), "hj-desk-mod-"));
  t.after(() => rm(sandbox, { recursive: true, force: true }));
  const ancestor = join(sandbox, "custom");
  const root = useDefault ? join(sandbox, ".local/state/hj-desk") : join(ancestor, "state", "hj-desk state");
  const directory = join(root, "snapshot");
  await mkdir(missingParents ? ancestor : missing ? root : directory, { recursive: true });
  const reads = [], listings = [], watches = [], watchAttempts = [], dispatched = [], commands = [], tasks = [];
  const noTimers = () => assert.fail("hj-desk must not schedule a timer");
  let notified = signal(), subscribed = signal(), heldRead, redraws = 0;
  const cx = {
    spawn(fn) { tasks.push(Promise.resolve(fn(this))); },
    notify() { redraws++; notified.wake(); notified = signal(); },
    get timer() { noTimers(); },
  };
  const watchFolder = dir => {
    watchAttempts.push(dir);
    assert.ok(dir.startsWith(`${sandbox}/`));
    const snap = { dir, ...signal(), cancelled: false };
    watches.push(snap);
    if (!existsSync(dir) || (denyExactWatch && dir === directory)) {
      const absent = Promise.reject(new Error("Cannot watch this folder"));
      absent.cancel = () => { snap.cancelled = true; };
      return absent;
    }
    subscribed.wake(snap);
    subscribed = signal();
    return Object.assign(snap.promise, { cancel: () => { snap.cancelled = true; snap.wake([]); } });
  };
  const View = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\nHjDesk", {
    ...model, declaration, createModConfig, shownIn, View: class {},
    div: () => element("div"), h_flex: () => element("row"), v_flex: () => element("column"),
    Button: { new: id => element("button", id) }, Scrollbar: { vertical: id => element("scrollbar", id) },
    checking: () => checking, home: () => sandbox, layout: () => null,
    window: () => ({ platform: "macos", visible: true }), theme: () => ({}),
    terminals: () => [agent("t1", "done"), agent("remote/t2", "blocked")],
    run: (name, args) => dispatched.push([name, args.terminal]), watchFolder,
    setTimeout: noTimers, setInterval: noTimers,
    async exec(command, args) {
      commands.push([command, ...args]);
      if (command.endsWith("printenv")) return args[0] === "HJ_DESK_STATE" && !useDefault ? { code: 0, stdout: root } : { code: 1 };
      if (command === "/usr/bin/open") return { code: 0 };
      assert.equal(command, "ls");
      assert.deepEqual(Array.from(args), ["-1", "--", directory]);
      listings.push(directory);
      try { return { code: 0, stdout: (await readdir(directory)).join("\n") }; }
      catch (error) { assert.equal(error.code, "ENOENT"); return { code: 1 }; }
    },
    async readTextFile(path) {
      assert.ok(path.startsWith(`${sandbox}/`));
      reads.push(path);
      let raw;
      try { raw = await readFile(path, "utf8"); }
      catch (error) { assert.equal(error.code, "ENOENT"); return null; }
      if (heldRead?.path === path) {
        const { started, released } = heldRead;
        heldRead = null;
        started.wake();
        await released.promise;
      }
      return raw;
    },
  });
  const view = new View();
  view.init(null, cx);
  t.after(() => view.close());
  return { view, cx, directory, root, ancestor, reads, listings, watches, watchAttempts, commands, dispatched, tasks,
    frame: () => flatten(view.render(cx)), notified: () => notified.promise, subscribed: () => subscribed.promise, redraws: () => redraws,
    // The first task is the open-ended watch; readers spawned from it are finite.
    drainReads: () => Promise.all(tasks.slice(1)),
    holdRead(path) {
      const started = signal(), released = signal();
      heldRead = { path, started, released };
      t.after(() => released.wake());
      return { started: started.promise, release: () => released.wake() };
    },
  };
}
const includes = (frame, value) => frame.some(node => node === value);
const click = (frame, id, cx) => frame.find(node => node.$id === id).$on_click(null, cx);

test("watcher reloads on atomic publish, ignores temp writes and dispatches one focused agent command", async (t) => {
  const h = await panel(t);
  await writeFile(join(h.directory, shop), stored(5, fixture));
  await writeFile(join(h.directory, pay), stored(6, { items: [item("pay", "feature/ABC-3-billing")] }));
  let ready = h.notified();
  h.frame();
  await ready;
  assert.deepEqual(h.watches.map(w => w.dir), [h.directory]);
  assert.ok(includes(h.frame(), "feature/ABC-3-billing"));
  click(h.frame(), deskButton(shop), h.cx);
  let frame = h.frame();
  assert.equal(frame.find(node => node.$id === deskButton(shop)).$selected, true);
  assert.ok(includes(frame, "Needs You") && includes(frame, "Ready for review") && includes(frame, "Receipt"));
  assert.ok(frame.indexOf("feature/ABC-2-search") < frame.indexOf("feature/ABC-1-receipt"));
  click(frame, "attention-remote/t2", h.cx);
  assert.deepEqual(h.dispatched, [["agent.focus", "remote/t2"]]);
  const listed = h.listings.length, read = h.reads.length;
  h.frame(); h.frame();
  assert.deepEqual([h.listings.length, h.reads.length], [listed, read], "rerender does not perform IO");

  const pending = join(h.directory, `${shop}.tmp`);
  await writeFile(pending, stored(6, { items: [item("shop", "feature/ABC-4-status", { agents: [agent("t1", "working")] })] }));
  const nextWatch = h.subscribed();
  h.watches.at(-1).wake([pending]);
  await nextWatch;
  assert.deepEqual([h.listings.length, h.reads.length], [listed, read], "only the published file triggers a reload");
  const published = join(h.directory, shop);
  await rename(pending, published);
  ready = h.notified();
  h.watches.at(-1).wake([pending, published, published]);
  await ready;
  assert.deepEqual(h.reads.slice(read), [published], "one published path reads only that file, once");
  assert.equal(h.listings.length, listed, "a named event does not relist the folder");
  frame = h.frame();
  assert.ok(includes(frame, "feature/ABC-4-status"));
  assert.ok(includes(frame, "No blocked or done Agents"));
  assert.deepEqual(frame.filter(node => [deskButton(pay), deskButton(shop)].includes(node.$id)).map(node => [node.$id, node.$selected]),
    [[deskButton(pay), false], [deskButton(shop), true]], "replacement preserves Desk ordering and selection");
  const open = h.notified();
  click(frame, "open-hj-desk", h.cx);
  await open;
  assert.deepEqual(h.commands.at(-1), ["/usr/bin/open", "-b", "dev.hj.desk"]);

  await rm(published);
  ready = h.notified();
  h.watches.at(-1).wake([published]);
  await ready;
  assert.deepEqual(h.reads.slice(read), [published, published], "deletion does not reread the remaining Desk");
  assert.equal(h.listings.length, listed);
  frame = h.frame();
  assert.equal(frame.find(node => node.$id === deskButton(pay)).$selected, true, "deleting the selected Desk selects the first remaining Desk");
  assert.ok(!frame.some(node => node.$id === deskButton(shop)));

  await writeFile(published, stored(6, fixture));
  ready = h.notified();
  h.watches.at(-1).wake([published]);
  await ready;
  assert.deepEqual(h.reads.slice(read), [published, published, published], "adding a Desk reads only its own file");
  assert.equal(h.listings.length, listed);
  assert.deepEqual(h.frame().filter(node => [deskButton(pay), deskButton(shop)].includes(node.$id)).map(node => [node.$id, node.$selected]),
    [[deskButton(pay), true], [deskButton(shop), false]]);

  ready = h.notified();
  h.watches.at(-1).wake([h.directory]);
  await ready;
  assert.equal(h.listings.length, listed + 1, "a root-only event reconciles the whole directory");
  assert.deepEqual(h.reads.slice(read + 3).sort(), [join(h.directory, pay), published]);
  const pendingWatch = h.watches.at(-1);
  h.view.close();
  await Promise.all(h.tasks);
  assert.equal(pendingWatch.cancelled, true);
});

test("publishes during a slow snapshot read are coalesced without losing the latest file", async (t) => {
  const h = await panel(t);
  const shopPath = join(h.directory, shop), payPath = join(h.directory, pay), labPath = join(h.directory, "lab.json");
  const save = (path, repo, branch) => writeFile(path, stored(6, { items: [item(repo, branch)] }));
  await Promise.all([save(shopPath, "shop", "shop-original"), save(payPath, "pay", "pay-original"), save(labPath, "lab", "lab-original")]);
  let ready = h.notified();
  h.frame();
  await ready;
  const listed = h.listings.length, read = h.reads.length;
  const stale = h.holdRead(shopPath);
  await save(shopPath, "shop", "shop-first");
  h.watches.at(-1).wake([shopPath]);
  await stale.started;
  const tempPath = `${shopPath}.tmp`;
  await save(tempPath, "shop", "shop-latest");
  const tempWatch = h.watches.at(-1);
  tempWatch.wake([tempPath]);
  await save(payPath, "pay", "pay-latest");
  assert.notEqual(h.watches.at(-1), tempWatch, "a temporary-file event must rearm while the read is held");
  h.watches.at(-1).wake([payPath]);
  await rename(tempPath, shopPath);
  h.watches.at(-1).wake([shopPath, payPath]);
  ready = h.notified();
  stale.release();
  await ready;
  await h.notified();
  click(h.frame(), deskButton(pay), h.cx);
  assert.ok(includes(h.frame(), "pay-latest"));
  click(h.frame(), deskButton(shop), h.cx);
  assert.ok(includes(h.frame(), "shop-latest"), "the second Shop publish survives the first read");
  assert.deepEqual(h.reads.slice(read), [shopPath, payPath, shopPath], "only dirty files are read; duplicate Pay events coalesce");
  assert.equal(h.listings.length, listed);
});

test("closing cancels the rearmed watch and discards queued reads and late results", async (t) => {
  const h = await panel(t);
  const shopPath = join(h.directory, shop), payPath = join(h.directory, pay);
  await writeFile(shopPath, stored(6, fixture));
  const ready = h.notified();
  h.frame();
  await ready;
  const read = h.reads.length, redraws = h.redraws();
  const inflight = h.holdRead(shopPath);
  h.watches.at(-1).wake([shopPath]);
  await inflight.started;
  const rearmed = h.subscribed();
  h.watches.at(-1).wake([payPath]);
  const pendingWatch = await rearmed;
  h.view.close();
  assert.equal(pendingWatch.cancelled, true);
  inflight.release();
  await Promise.all(h.tasks);
  assert.deepEqual(h.reads.slice(read), [shopPath], "closing prevents a queued Pay read");
  assert.equal(h.redraws(), redraws, "closing prevents late rendering from the Shop result");
});

test("a missing snapshot folder shows an empty state and recovers on its first publication", async (t) => {
  const h = await panel(t, { missing: true, useDefault: true });
  const parentWatch = h.subscribed();
  h.frame();
  assert.equal((await parentWatch).dir, h.root);
  await h.drainReads();
  assert.ok(includes(h.frame(), "No hj-desk snapshot yet"));
  await mkdir(h.directory);
  await writeFile(join(h.directory, pay), stored(6, { items: [item("pay", "main")] }));
  const next = h.subscribed();
  h.watches.at(-1).wake([h.directory]);
  assert.equal((await next).dir, h.directory, "stops watching the parent once the Snapshot folder exists");
  await h.drainReads();
  assert.ok(includes(h.frame(), "main"));
  h.view.close();
  await Promise.all(h.tasks);
});

test("recovers after multiple missing ancestors are created", async (t) => {
  const h = await panel(t, { missingParents: true });
  const parentWatch = h.subscribed();
  h.frame();
  assert.equal((await parentWatch).dir, h.ancestor);
  await mkdir(h.directory, { recursive: true });
  await writeFile(join(h.directory, pay), stored(6, { items: [item("pay", "main")] }));
  const next = h.subscribed();
  h.watches.at(-1).wake([join(h.ancestor, "state")]);
  assert.equal((await next).dir, h.directory);
  await h.drainReads();
  assert.ok(includes(h.frame(), "main"));
  h.view.close();
  await Promise.all(h.tasks);
});

test("a readable directory watched through its parent still processes named events incrementally", async (t) => {
  const h = await panel(t, { denyExactWatch: true });
  await writeFile(join(h.directory, shop), stored(6, fixture));
  await writeFile(join(h.directory, pay), stored(6, { items: [item("pay", "main")] }));
  const parentWatch = h.subscribed();
  h.frame();
  assert.equal((await parentWatch).dir, h.root);
  await h.drainReads();
  const listed = h.listings.length, read = h.reads.length;
  const published = join(h.directory, pay);
  await writeFile(published, stored(6, { items: [item("pay", "feature/ABC-3-payment")] }));
  const ready = h.notified();
  h.watches.at(-1).wake([published]);
  await ready;
  assert.deepEqual(h.watchAttempts, [h.directory, h.root, h.root]);
  assert.equal(h.listings.length, listed);
  assert.deepEqual(h.reads.slice(read), [published]);
  assert.ok(includes(h.frame(), "feature/ABC-3-payment"));
  h.view.close();
  await Promise.all(h.tasks);
});

test("a fresh home does not get a recursive watch; explicit retry connects after setup", async (t) => {
  const h = await panel(t, { missingParents: true, useDefault: true });
  h.frame();
  await Promise.all(h.tasks);
  const frame = h.frame();
  assert.ok(includes(frame, "No hj-desk snapshot yet"));
  assert.deepEqual(h.watchAttempts, [h.directory, h.root, join(h.root, ".."), join(h.root, "../..")],
    "the watch never escapes the state path into HOME");
  const watches = h.watchAttempts.length;
  h.frame();
  assert.equal(h.watchAttempts.length, watches, "watch rejection does not cause retries on render");
  await mkdir(h.directory, { recursive: true });
  await writeFile(join(h.directory, pay), stored(6, { items: [item("pay", "main")] }));
  const next = h.subscribed();
  click(frame, "retry-snapshot-watch", h.cx);
  assert.equal((await next).dir, h.directory);
  await h.notified();
  assert.ok(includes(h.frame(), "main"));
  h.view.close();
  await Promise.all(h.tasks);
});

test("herdr-app check renders without looking up settings, reading snapshots, or opening a watch", async (t) => {
  const h = await panel(t, { checking: true });
  assert.ok(includes(h.frame(), "No hj-desk snapshot yet"));
  assert.deepEqual([h.commands.length, h.reads.length, h.watches.length, h.tasks.length], [0, 0, 0, 0]);
});
