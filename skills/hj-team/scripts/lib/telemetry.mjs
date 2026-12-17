// Local-only sidecar. No event-log writes, external calls, raw session identifiers or text in reports.
import { createHash, randomBytes } from 'node:crypto';
import { constants } from 'node:fs';
import { open, readdir, stat } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, join } from 'node:path';
import { extractCommandIdentity } from '../model-pool.mjs';

const sidecar = dir => join(dir, 'telemetry.jsonl');
const flags = constants.O_NOFOLLOW | constants.O_NONBLOCK;
const entries = dir => readdir(dir, { withFileTypes: true }).catch(() => []);

async function* records(path) {
  const file = await open(path, constants.O_RDONLY | flags).catch(() => null);
  if (!file) return;
  try {
    if (!(await file.stat()).isFile()) return;
    for await (const line of file.readLines()) {
      let row;
      try { row = JSON.parse(line); } catch { continue; }
      if (row && typeof row === 'object') yield row;
    }
  } catch { /* unreadable or rotated log */ }
  finally { await file.close().catch(() => {}); }
}

async function append(dir, row) {
  const file = await open(sidecar(dir), flags | constants.O_WRONLY | constants.O_APPEND | constants.O_CREAT, 0o600);
  try {
    const st = await file.stat();
    if (!st.isFile() || st.nlink !== 1) return;
    if ((st.mode & 0o777) !== 0o600) await file.chmod(0o600);
    await file.writeFile(JSON.stringify(row) + '\n');
  } finally { await file.close(); }
}

export async function recordLaunchTelemetry(runDir, { launchId, runId, role, generation, harness, model = null, effort = null, briefPath, ts = new Date().toISOString() }) {
  try {
    // The lifecycle already holds the role lock, including during fallback.
    if (generation == null) {
      generation = 1;
      for await (const e of records(sidecar(runDir))) {
        if (e.kind === 'launch' && e.role === role && Number.isInteger(e.generation)) generation = Math.max(generation, e.generation + 1);
      }
    }
    await append(runDir, { kind: 'launch', ts, runId, role, generation, launchId, harness, model, effort, briefPath });
  } catch { /* telemetry must never block a launch */ }
}

export async function prepareLaunchTelemetry(runDir, runId, plan) {
  const launchId = 'L-' + Date.now().toString(36) + '-' + randomBytes(8).toString('hex');
  plan.extraEnv = { ...plan.extraEnv, HJ_TEAM_LAUNCH_ID: launchId };
  await recordLaunchTelemetry(runDir, {
    ...extractCommandIdentity(plan.command), runId, launchId, role: plan.id, briefPath: plan.briefPath,
  });
}

export async function recordRoundLookupTelemetry(runDir, { runId, slice, round, from = null, found, ts = new Date().toISOString() }) {
  try {
    const id = process.env.HJ_TEAM_LAUNCH_ID;
    if (id && !from) {
      for await (const e of records(sidecar(runDir))) {
        if (e.kind === 'launch' && e.launchId === id && e.runId === runId) { from = e.role; break; }
      }
    }
    await append(runDir, { kind: 'round-lookup', ts, runId, slice, round, from, found });
  } catch { /* the board result does not depend on the sidecar */ }
}

async function* sessions(home, since) {
  // Copies may retain an old mtime. Skip only if both clocks are known and old.
  const recent = async path => {
    if (!Number.isFinite(since)) return true;
    const st = await stat(path).catch(() => null);
    return !st || !(Math.max(st.mtimeMs, st.ctimeMs) < since);
  };
  for (const [harness, folder] of [['pi', '.pi/agent/sessions'], ['claude', '.claude/projects'], ['agy', '.gemini/antigravity-cli/brain']]) {
    const root = join(home, folder);
    for (const dir of await entries(root)) {
      if (!dir.isDirectory()) continue;
      const base = join(root, dir.name);
      if (harness === 'agy') {
        const path = join(base, '.system_generated/logs/transcript.jsonl');
        if (await recent(path)) yield { harness, path };
      } else {
        for (const f of await entries(base)) {
          const path = join(base, f.name);
          if (f.isFile() && f.name.endsWith('.jsonl') && await recent(path)) yield { harness, path };
        }
      }
    }
  }
}

// Only session metadata and the first user input can establish ownership. Later quotes are not launches.
async function matchSession(path, byId, byBrief) {
  for await (const row of records(path)) {
    const id = row.launchId ?? row.env?.HJ_TEAM_LAUNCH_ID ?? row.metadata?.launchId;
    if (id) return byId.get(id);
    if (row.isSidechain) return;
    if (row.type !== 'USER_INPUT' && row.type !== 'user' && row.message?.role !== 'user') continue;
    const content = row.message?.content ?? row.content;
    const text = Array.isArray(content) ? content.map(c => c.text).join(' ') : String(content ?? '');
    const matches = new Set();
    for (const [key, launch] of [...byId, ...byBrief]) {
      const index = text.indexOf(key);
      if (index < 0 || (index && /[\w./-]/.test(text[index - 1]))) continue;
      if (!/^(?:[\w/-]|\.[\w.])/.test(text.slice(index + key.length))) matches.add(launch);
    }
    return matches.size === 1 ? [...matches][0] : null;
  }
}

function timestamp(row) {
  const value = row.timestamp ?? row.created_at ?? row.ts;
  return typeof value === 'number' ? value : Date.parse(value);
}

async function responseUsage({ path, harness }, now) {
  const requests = new Map(), replies = new Map();
  for await (const row of records(path)) {
    const at = timestamp(row);
    if (at > now) continue;
    const m = row.message;
    if (harness === 'agy') {
      if (row.type === 'PLANNER_RESPONSE' && row.status === 'DONE' && row.step_index != null) {
        replies.set(row.step_index, { input: row.input_tokens, output: row.output_tokens, cacheRead: row.cache_read_tokens });
      }
    } else if (harness === 'pi') {
      // Some Pi providers leave responseId empty. Failed, zero-usage calls are not responses.
      const id = m?.responseId || row.id, u = m?.usage ?? {};
      if (m?.role !== 'assistant' || !id || !(u.input || u.output || u.cacheRead || u.cacheWrite)) continue;
      replies.set(id, { input: u.input, output: u.output, cacheRead: u.cacheRead, cacheWrite: u.cacheWrite,
        thinking: u.reasoning, costUsd: u.cost?.total, latency: m.durationMs });
    } else if (row.type === 'api-request' && row.id) {
      requests.set(row.id, at);
    } else if (row.type === 'assistant' && row.requestRef) {
      const u = m?.usage ?? {};
      const latency = at - requests.get(row.requestRef);
      replies.set(row.requestRef, { input: u.input_tokens, output: u.output_tokens, cacheRead: u.cache_read_input_tokens,
        cacheWrite: u.cache_creation_input_tokens, thinking: u.output_tokens_details?.thinking_tokens,
        latency: latency >= 0 ? latency : null });
    }
  }
  return [...replies.values()];
}

function summarize({ role, harness, sessionHashes, replies }) {
  const total = key => replies.length && replies.every(r => Number.isFinite(r[key])) ? replies.reduce((n, r) => n + r[key], 0) : null;
  const latencies = replies.map(r => r.latency).filter(Number.isFinite).sort((a, b) => a - b);
  const n = latencies.length;
  const costUsd = total('costUsd');
  return {
    role, harness, sessionHashes: sessionHashes.sort(), responses: replies.length,
    input: total('input'), output: total('output'), cacheRead: total('cacheRead'), cacheWrite: total('cacheWrite'),
    thinking: total('thinking'), costUsd, costSource: costUsd == null ? null : 'pi-estimate',
    latencyP50Sec: n ? (latencies[Math.floor((n - 1) / 2)] + latencies[Math.floor(n / 2)]) / 2000 : null,
    latencyP90Sec: n ? latencies[Math.ceil(n * 0.9) - 1] / 1000 : null,
  };
}

export async function collectRunTelemetry(runDir, { home = homedir(), runId = basename(runDir), events = null, now = Date.now() } = {}) {
  const byId = new Map(), byBrief = new Map();
  let instrumented = false;
  const roundLookups = { total: 0, found: 0, missing: 0 };
  let since = Infinity;
  const addLaunch = (e, at = timestamp(e)) => {
    if (typeof e.role !== 'string' || !/^[\w.-]+$/.test(e.role)) return;
    since = Math.min(since, at); // One unknown start disables the cutoff for the run.
    if (e.launchId) byId.set(e.launchId, e);
    if (e.briefPath) byBrief.set(e.briefPath, e);
  };
  for await (const e of records(sidecar(runDir))) {
    if (e.runId !== runId || timestamp(e) > now) continue;
    if (e.kind === 'launch') {
      instrumented = true;
      addLaunch(e);
    }
    if (e.kind === 'round-lookup' && typeof e.found === 'boolean') {
      roundLookups.total++;
      roundLookups[e.found ? 'found' : 'missing']++;
    }
  }
  // Before launch telemetry, kickoff messages used a unique, per-generation brief path.
  for await (const e of events ?? records(join(runDir, 'events.jsonl'))) {
    if (e?.briefPath && !byBrief.has(e.briefPath)) addLaunch({ role: e.role ?? e.to, briefPath: e.briefPath, launchId: e.launchId }, timestamp(e));
  }
  for (const f of await entries(join(runDir, 'briefs'))) {
    const role = f.name.match(/^(.+)-[a-f0-9]{6}\.md$/)?.[1];
    const briefPath = join(runDir, 'briefs', f.name);
    if (role && f.isFile() && !byBrief.has(briefPath)) {
      const st = await stat(briefPath).catch(() => null);
      addLaunch({ role, briefPath }, st ? Math.min(st.mtimeMs, st.birthtimeMs) : NaN);
    }
  }
  const candidates = new Map();
  if (byId.size || byBrief.size) {
    for await (const session of sessions(home, since - 86_400_000)) {
      const launch = await matchSession(session.path, byId, byBrief);
      if (!launch || (launch.harness && launch.harness !== session.harness)) continue;
      // An ambiguous fork or duplicated transcript cannot establish unique ownership.
      candidates.set(launch, candidates.has(launch) ? null : session);
    }
  }
  const groups = new Map();
  for (const [{ role }, session] of candidates) {
    if (!session) continue;
    const { harness, path } = session, key = role + ':' + harness;
    if (!groups.has(key)) groups.set(key, { role, harness, replies: [], sessionHashes: [] });
    const g = groups.get(key);
    g.sessionHashes.push(createHash('sha256').update(path).digest('hex').slice(0, 8));
    g.replies.push(...await responseUsage(session, now));
  }
  return {
    roles: [...groups.values()].map(summarize).sort((a, b) => a.role.localeCompare(b.role)),
    roundLookups: instrumented ? roundLookups : null,
  };
}
