import { createHash, randomBytes } from 'node:crypto';
import { appendFile, mkdir, readFile, readdir } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { CliError, assertRunId, expandHome, getRoot, readJson, runPath, runsDir } from './core.mjs';
import { withFileLock } from './runtime.mjs';

const SIM_LEDGER_VERDICTS = new Set(['keep', 'revert', 'pending']);

const SIM_LEDGER_FINAL_VERDICTS = new Set(['keep', 'revert']);

export function getSimLedgerDir({ stateDir = null } = {}) {
  return join(stateDir ? resolve(expandHome(stateDir)) : dirname(runsDir), 'sim-ledger');
}

function projectLedgerSlug(projectRoot) {
  const norm = resolve(expandHome(projectRoot.trim()));
  const base = basename(norm).toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32) || 'repo';
  const hash = createHash('sha256').update(norm).digest('hex').slice(0, 8);
  return `${base}-${hash}`;
}

export function getSimLedgerPath({ projectRoot = null, stateDir = null } = {}) {
  const configured = typeof process.env.HJ_TEAM_LEDGER_PATH === 'string' ? process.env.HJ_TEAM_LEDGER_PATH.trim() : '';
  if (configured) return resolve(expandHome(configured));
  const dir = getSimLedgerDir({ stateDir });
  if (projectRoot && typeof projectRoot === 'string' && projectRoot.trim()) {
    return join(dir, `${projectLedgerSlug(projectRoot)}.jsonl`);
  }
  return join(dir, 'global.jsonl');
}

function foldSimLedgerRows(rawText) {
  const byId = new Map();
  const order = [];
  for (const line of String(rawText ?? '').trim().split('\n')) {
    if (!line.trim()) continue;
    try {
      const row = JSON.parse(line);
      if (!row?.id) continue;
      if (!byId.has(row.id)) order.push(row.id);
      byId.set(row.id, { ...(byId.get(row.id) ?? {}), ...row });
    } catch { /* skip malformed line */ }
  }
  return order.map(id => byId.get(id));
}

export async function appendSimLedgerEntry(entry, { ledgerPath = null, projectRoot = null, stateDir = null } = {}) {
  const normProject = projectRoot && typeof projectRoot === 'string' && projectRoot.trim()
    ? resolve(expandHome(projectRoot.trim()))
    : null;
  const targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot: normProject, stateDir });
  const rootCause = String(entry?.rootCause ?? '').trim();
  if (!rootCause) throw new CliError('SIM ledger entry requires a non-empty rootCause');
  const target = String(entry?.target ?? '').trim();
  const edit = String(entry?.edit ?? '').trim();
  const verdict = String(entry?.verdict ?? 'pending').trim().toLowerCase();
  if (!SIM_LEDGER_VERDICTS.has(verdict)) {
    throw new CliError(`Invalid --verdict: ${verdict}; expected keep, revert, or pending`);
  }
  const observedBefore = entry?.observedBefore ? String(entry.observedBefore).trim() : null;
  const observedAfter = entry?.observedAfter ? String(entry.observedAfter).trim() : null;
  if (SIM_LEDGER_FINAL_VERDICTS.has(verdict) && (!observedBefore || !observedAfter)) {
    throw new CliError(`SIM ledger ${verdict} verdict requires both --before and --after measurements (use --verdict pending before measuring)`);
  }
  const record = {
    id: `SIM-${Date.now().toString(36)}-${randomBytes(2).toString('hex')}`,
    ts: new Date().toISOString(),
    runId: entry?.runId ? String(entry.runId).trim() : null,
    ...(normProject ? { projectRoot: normProject } : {}),
    rootCause,
    target: target || null,
    edit: edit || null,
    predictedDelta: entry?.predictedDelta ? String(entry.predictedDelta).trim() : null,
    observedBefore,
    observedAfter,
    modelRoute: entry?.modelRoute ? String(entry.modelRoute).trim() : null,
    verdict,
  };
  await mkdir(dirname(targetPath), { recursive: true });
  await withFileLock(join(dirname(targetPath), 'sim-ledger.lock'), async () => {
    await appendFile(targetPath, `${JSON.stringify(record)}\n`, { mode: 0o600 });
  }, 'SIM ledger is busy', { waitMs: 5000 });
  return { path: targetPath, entry: record };
}

export async function resolveSimLedgerEntry(entryId, patch = {}, { ledgerPath = null, projectRoot = null, stateDir = null } = {}) {
  const targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot, stateDir });
  const id = String(entryId ?? '').trim();
  if (!id) throw new CliError('SIM ledger resolve requires <entryId>');
  const verdict = String(patch?.verdict ?? '').trim().toLowerCase();
  if (!SIM_LEDGER_FINAL_VERDICTS.has(verdict)) {
    throw new CliError(`Invalid --verdict for resolve: ${verdict || '(empty)'}; expected keep or revert`);
  }
  let updated = null;
  await mkdir(dirname(targetPath), { recursive: true });
  await withFileLock(join(dirname(targetPath), 'sim-ledger.lock'), async () => {
    const raw = await readFile(targetPath, 'utf8').catch(() => '');
    const folded = foldSimLedgerRows(raw);
    const existing = folded.find(e => e.id === id);
    if (!existing) throw new CliError(`Unknown SIM ledger entry: ${id} (${targetPath})`);
    const nextBefore = patch.observedBefore !== undefined && patch.observedBefore !== null && String(patch.observedBefore).trim()
      ? String(patch.observedBefore).trim()
      : existing.observedBefore;
    const nextAfter = patch.observedAfter !== undefined && patch.observedAfter !== null && String(patch.observedAfter).trim()
      ? String(patch.observedAfter).trim()
      : existing.observedAfter;
    if (!nextBefore || !nextAfter) {
      throw new CliError(`SIM ledger resolve (${verdict}) requires both observedBefore (--before) and observedAfter (--after)`);
    }
    updated = {
      ...existing,
      verdict,
      observedBefore: nextBefore,
      observedAfter: nextAfter,
      ...(patch.edit !== undefined && patch.edit !== null && String(patch.edit).trim()
        ? { edit: String(patch.edit).trim() }
        : {}),
      updatedAt: new Date().toISOString(),
    };
    await appendFile(targetPath, `${JSON.stringify(updated)}\n`, { mode: 0o600 });
  }, 'SIM ledger is busy', { waitMs: 5000 });
  return { path: targetPath, entry: updated };
}

export async function readSimLedger({ ledgerPath = null, projectRoot = null, stateDir = null, runId = null, verdict = null, limit = 50 } = {}) {
  const configured = typeof process.env.HJ_TEAM_LEDGER_PATH === 'string' ? process.env.HJ_TEAM_LEDGER_PATH.trim() : '';
  let targetPath;
  let raw = '';
  if (ledgerPath || configured || (projectRoot && typeof projectRoot === 'string' && projectRoot.trim())) {
    targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot, stateDir });
    raw = await readFile(targetPath, 'utf8').catch(() => '');
  } else {
    const dir = getSimLedgerDir({ stateDir });
    targetPath = dir;
    const files = (await readdir(dir).catch(() => []))
      .filter(f => f.endsWith('.jsonl'))
      .sort()
      .map(f => join(dir, f));
    const legacy = join(dirname(dir), 'sim-ledger.jsonl');
    const chunks = await Promise.all([legacy, ...files].map(f => readFile(f, 'utf8').catch(() => '')));
    raw = chunks.filter(Boolean).join('\n');
  }
  let entries = foldSimLedgerRows(raw).sort((a, b) => String(a.ts ?? '').localeCompare(String(b.ts ?? '')));
  if (runId) entries = entries.filter(e => e.runId === runId);
  if (verdict) entries = entries.filter(e => e.verdict === verdict);
  const unlimited = limit === 0 || limit === Infinity;
  const maxItems = unlimited ? entries.length : (Number.isInteger(limit) && limit > 0 ? limit : 50);
  return { path: targetPath, total: entries.length, entries: maxItems ? entries.slice(-maxItems) : [] };
}

async function resolveLedgerProjectRoot(options) {
  if (options.cwd) return getRoot(options.cwd).catch(() => resolve(expandHome(options.cwd)));
  if (options.run) {
    const meta = await readJson(join(runPath(options.run), 'meta.json'), true).catch(() => null);
    if (meta?.projectRoot) return meta.projectRoot;
  }
  return getRoot().catch(() => null);
}

export async function metaLedgerCommand(sub, id, options) {
  if (options.run !== undefined) assertRunId(options.run);
  const projectRoot = await resolveLedgerProjectRoot(options);
  if (sub === 'add') {
    return appendSimLedgerEntry({
      runId: options.run ?? null,
      rootCause: id,
      target: options.target ?? null,
      edit: options.edit ?? null,
      predictedDelta: options.predicted ?? null,
      observedBefore: options.before ?? null,
      observedAfter: options.after ?? null,
      modelRoute: options['model-route'] ?? null,
      verdict: options.verdict ?? 'pending',
    }, { projectRoot });
  }
  if (sub === 'resolve') {
    return resolveSimLedgerEntry(id, {
      verdict: options.verdict,
      observedBefore: options['observed-before'] ?? options.before ?? null,
      observedAfter: options['observed-after'] ?? options.after ?? null,
      edit: options.edit ?? null,
    }, { projectRoot });
  }
  if (sub === 'list') {
    const limit = options.limit !== undefined ? Number.parseInt(String(options.limit), 10) : 50;
    if (options.verdict !== undefined && !SIM_LEDGER_VERDICTS.has(String(options.verdict).trim().toLowerCase())) {
      throw new CliError(`Invalid --verdict: ${options.verdict}; expected keep, revert, or pending`);
    }
    return readSimLedger({
      projectRoot: options.all ? null : projectRoot,
      runId: options.run ?? null,
      verdict: options.verdict ? String(options.verdict).trim().toLowerCase() : null,
      limit: Number.isFinite(limit) && limit > 0 ? limit : 50,
    });
  }
  throw new CliError(`Unknown meta-ledger action: ${sub}`);
}
