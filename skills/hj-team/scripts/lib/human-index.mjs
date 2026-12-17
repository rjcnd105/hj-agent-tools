import { realpathSync } from 'node:fs';
import { mkdir, readdir, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  CliError, atomicWrite, humanPath, messageOf, oneLine, pretty, readJson, runIdPattern, runsDir, sha256, withFileLock,
} from './core.mjs';
import { deliveryRecords, humanCard, updateAge } from './human-cards.mjs';

const INDEX_VERSION = 2; // Pointers now retain the original parent terminal stamp.
const inbox = humanPath('inbox');
const path = join(inbox, 'index.json');
const locks = join(inbox, '../inbox-locks');

async function fingerprint(file) {
  try {
    const { size, mtimeMs, ino } = await stat(file);
    return [size, mtimeMs, ino];
  } catch (err) {
    if (err.code !== 'ENOENT') throw err;
    return null;
  }
}

async function project(runId, cached) {
  const dir = humanPath(runId);
  const metaPath = join(dir, 'meta.json');
  const [log, meta] = await Promise.all([fingerprint(join(dir, 'events.jsonl')), fingerprint(metaPath)]);
  const stamp = JSON.stringify([log, meta]);
  if (cached?.stamp === stamp) return cached;
  // Warm reads need neither the event reducer nor the orchestration runtime.
  const { readAllEvents } = await import('./runtime.mjs');
  const { deriveHumanItems } = await import('./projections.mjs');
  const events = log ? await readAllEvents(runId) : [];
  const run = meta ? await readJson(metaPath) : null;
  const records = deliveryRecords(events);
  const cards = [], pointers = [];
  for (const item of deriveHumanItems(events)) {
    (item.link ? pointers : cards).push(humanCard(runId, run, item, records));
  }
  return { stamp, cards, pointers };
}

// Readers and writers use the same lock, never an events.lock here. A writer
// racing a scan will check its fingerprint again after the scan releases it.
export async function refreshHumanIndex(changedRun) {
  await mkdir(locks, { recursive: true });
  return withFileLock(join(locks, 'index.lock'), async () => {
    const index = await readJson(path, true).catch(() => null);
    const valid = index?.v === INDEX_VERSION && index.logs && index.sha === sha256(JSON.stringify(index.logs));
    const previous = valid ? index.logs : {};
    let logs;
    if (changedRun && valid) {
      logs = { ...previous, [changedRun]: await project(changedRun, previous[changedRun]) };
    } else {
      const dirs = await readdir(runsDir).catch(err => {
        if (err.code === 'ENOENT') return [];
        throw err;
      });
      const ids = ['inbox', ...dirs.filter(id => runIdPattern.test(id)).sort()];
      logs = Object.fromEntries(await Promise.all(ids.map(async id => [id, await project(id, previous[id])])));
    }
    if (!valid || Object.keys(logs).length !== Object.keys(previous).length ||
        Object.keys(logs).some(id => logs[id] !== previous[id])) {
      await atomicWrite(path, JSON.stringify({ v: INDEX_VERSION, logs, sha: sha256(JSON.stringify(logs)) }), { replace: true });
    }
    return logs;
  }, 'Human index busy', { waitMs: 5000 });
}

export async function listCards({ run, state = 'all' }) {
  if (!['all', 'active', 'open', 'answered', 'done', 'dismissed'].includes(state)) throw new CliError('Invalid --state');
  const logs = await refreshHumanIndex();
  const cards = [], pointers = [];
  const matches = item => state === 'active'
    ? item.state === 'open' || item.state === 'answered'
    : state === 'all' || item.state === state;
  for (const [id, log] of Object.entries(logs)) {
    if (run && run !== id) continue;
    cards.push(...log.cards.filter(matches));
    pointers.push(...(state === 'active' ? log.pointers : log.pointers.filter(matches)));
  }
  for (const card of cards) if (card.answer?.delivery) updateAge(card.answer.delivery);
  return { v: 1, cards, pointers };
}

// Older Node versions lack import.meta.main. argv[1] may be a symlink.
function isMain() {
  if (import.meta.main != null) return import.meta.main;
  try { return realpathSync(process.argv[1]) === fileURLToPath(import.meta.url); } catch { return false; }
}

if (isMain()) {
  try {
    process.stdout.write(pretty(await listCards({ state: process.argv[2] })));
  } catch (error) {
    process.exitCode = 1;
    process.stdout.write(pretty({ error: { message: oneLine(messageOf(error)), issues: error.issues ?? [] } }));
  }
}
