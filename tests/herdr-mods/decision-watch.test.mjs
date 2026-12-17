import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createDecisionInbox } from '../../herdr/lib/decision-inbox.js';

const fixture = JSON.parse(readFileSync(new URL('../fixtures/decision-cards.json', import.meta.url)));
const store = '/test/.local/share/ade';
const inbox = '/test/.local/state/hj-team/inbox';
const notices = '/test/notices';

function setup() {
  const shared = new Map(), calls = [], tasks = [], timers = [], watchers = new Map();
  const cx = { spawn: fn => tasks.push(fn), timer: { after(ms, fn) { timers.push({ ms, fn }); } } };
  const db = { ade: [fixture.cards[0]], hc: [], pointers: [], mirrors: 0, adopts: 0, syncs: [] };
  const exec = async (bin, args) => {
    calls.push([bin, ...args]);
    if (args.includes('mirror')) { db.mirrors++; db.pointers[0].state = 'done'; return { code: 0, stdout: '{}' }; }
    const all = args.includes('all');
    const cards = (bin === 'ade' ? db.ade : db.hc).filter(c => all || ['open', 'answered'].includes(c.state));
    return { code: 0, stdout: JSON.stringify({ v: 1, cards, pointers: bin === 'ade' ? [] : db.pointers }) };
  };
  const watchFolder = dir => {
    assert.ok(!watchers.has(dir), `duplicate watcher: ${dir}`);
    let resolve;
    const promise = new Promise(r => { resolve = r; });
    const fire = paths => { watchers.delete(dir); resolve(paths); };
    watchers.set(dir, fire);
    promise.cancel = () => fire([]);
    return promise;
  };
  const flush = async () => {
    for (let n = 0; n < 30; n++) {
      for (const task of tasks.splice(0)) task(cx);
      await new Promise(r => setImmediate(r));
      if (!tasks.length) return;
    }
    assert.fail('runaway tasks');
  };
  const tick = async ms => {
    for (const t of timers.filter(t => t.ms === ms)) { timers.splice(timers.indexOf(t), 1); t.fn(cx); }
    await flush();
  };
  function window() {
    const service = () => ({ service: { noticeFolder: () => notices }, read: () => db.journal ?? db,
      adopt() { db.adopts++; }, stop() {}, sync(location) { db.syncs.push(location.store); } });
    return createDecisionInbox({ coordinated: true, history: false, home: () => '/test', exec, watchFolder,
      shared: key => shared.get(key), setShared: (key, value) => shared.set(key, value), terminals: () => [],
      locations: { ade: { store, cli: 'ade' }, 'hj-team': { store: 'hj-team', cli: 'hj-team' } },
      delivery: { ade: service(), 'hj-team': service() } });
  }
  return { window, cx, db, calls, watchers, shared, flush, tick, timers };
}

test('one watcher set per store, debounced updates and transfer on close; no answers in shared.json', async () => {
  const h = setup(), a = h.window(), b = h.window();
  a.start(h.cx); await h.flush();
  assert.equal(h.calls.length, 2);
  b.start(h.cx); await h.flush();
  assert.equal(h.watchers.size, 3);
  assert.equal(h.db.adopts, 2);
  const before = h.calls.length;
  for (const file of ['.tmp-1-abc', '.tmp123x', 'index.json.tmp-123-ab', 'a.lock']) {
    h.watchers.get(inbox)([inbox + '/' + file]); await h.flush();
  }
  await h.tick(100);
  assert.equal(h.calls.length, before);
  h.db.ade[0] = { ...h.db.ade[0], question: 'private updated text', rev: 'rev-next' };
  for (let n = 0; n < 5; n++) { h.watchers.get(store)([store + '/a/comments/' + n]); await h.flush(); }
  await h.tick(100);
  assert.equal(h.calls.length, before + 2);
  b.snapshot(h.cx); await h.flush();
  assert.equal(b.snapshot().cards[0].question, 'private updated text');
  assert.ok(!JSON.stringify([...h.shared]).includes('private updated text'));
  a.stop(); b.snapshot(h.cx); await h.flush();
  assert.equal(h.watchers.size, 3);
  b.stop(); await h.flush();
  assert.equal(h.watchers.size, 0);
});

test('ordinary refresh excludes completed history; history opt-in and a still-open pointer recover its receipt', async () => {
  const h = setup(), client = h.window();
  const done = { ...h.db.ade[0], state: 'dismissed', answer: { ...fixture.cards[1].answer, delivery_id: 'report.P1', delivery: null } };
  h.db.ade = [done];
  client.start(h.cx); await h.flush();
  assert.ok(h.calls.every(a => a.includes('active')));
  assert.deepEqual(client.snapshot().cards, []);
  client.setHistory(true, h.cx); await h.flush();
  assert.equal(client.snapshot().cards[0].state, 'dismissed');
  h.db.pointers = [{ id: 'abc123.H1', state: 'open', link: done.key }];
  client.setHistory(false, h.cx); await h.flush();
  assert.equal(h.db.mirrors, 1);
  assert.deepEqual(client.snapshot().cards, []);
  client.stop();
});

test('a hidden owner notices a changed delivery journal on its heartbeat without polling either CLI', async () => {
  const h = setup(), a = h.window();
  a.start(h.cx); await h.flush();
  h.db.journal = {};
  await h.tick(15000);
  assert.deepEqual(h.db.syncs, [store, 'hj-team']);
  await h.tick(15000);
  assert.equal(h.db.syncs.length, 2);
  assert.equal(h.calls.length, 2);
  a.stop();
});

test('a paused owner re-arms even if its replacement closed before the next render', async () => {
  const h = setup(), a = h.window();
  a.start(h.cx); await h.flush();
  const [key] = h.shared.keys();
  h.shared.set(key, { id: 'replacement', until: Date.now() + 30000 });
  h.watchers.get(store)([store + '/a/changed']); await h.flush();
  h.shared.set(key, null);
  a.snapshot(h.cx); await h.flush();
  assert.equal(h.watchers.size, 3);
  const before = h.calls.length;
  h.watchers.get(store)([store + '/a/changed']); await h.flush(); await h.tick(100);
  assert.equal(h.calls.length, before + 2);
  a.stop();
});

test('an abandoned watcher lease expires even without a render', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 123456 });
  const h = setup(), a = h.window(); a.start(h.cx); await h.flush();
  h.watchers.clear(); h.timers.length = 0; // host crash: no close callback
  const b = h.window(); b.start(h.cx); await h.flush();
  assert.equal(h.watchers.size, 0);
  t.mock.timers.tick(31000);
  for (const timer of h.timers.slice()) await h.tick(timer.ms);
  assert.equal(h.watchers.size, 3);
  b.stop();
});
