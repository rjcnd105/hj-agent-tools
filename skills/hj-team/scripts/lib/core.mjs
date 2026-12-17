import { execFile } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { link, lstat, mkdir, open, readFile, rename, stat, unlink } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

export const exec = promisify(execFile);

export const presetId = '^[a-z0-9][a-z0-9-]{0,31}$';

export const roleId = '^(?!parent$)[a-z0-9][a-z0-9_-]{0,23}$';

export const serverId = '^[a-z0-9][a-z0-9_-]{0,15}$';

export const runIdPattern = /^[a-z0-9]{6}$/;

export const string = { type: 'string', minLength: 1 };

export const strings = { type: 'array', items: string, default: [] };

export const command = { type: 'array', items: string, minItems: 1 };

export const expandHome = value => (value === '~' ? homedir() : value.startsWith('~/') ? join(homedir(), value.slice(2)) : value);

export function getPresetsDir() {
  const configured = [process.env.HERDR_MOD_HJ_TEAM_DIR, process.env.HJ_TEAM_PRESETS_DIR]
    .map(value => (typeof value === 'string' ? value.trim() : ''))
    .find(Boolean);
  return resolve(configured ? expandHome(configured) : join(homedir(), '.herdr', 'hj-team'));
}

export function getMachineConfigPath() {
  const configured = typeof process.env.HJ_TEAM_MACHINE_CONFIG === 'string' ? process.env.HJ_TEAM_MACHINE_CONFIG.trim() : '';
  return resolve(configured ? expandHome(configured) : join(homedir(), '.config', 'hj-team', 'machine.json'));
}

export const runsDir = join(homedir(), '.local/state/hj-team/runs');

// Materialized into a NEW run's meta.json by launch(). Runs created earlier (no key in meta.json)
// keep the read-side fallbacks 'all' / 'direct' / inherit, so their behaviour never changes.
export const NEW_RUN_DEFAULTS = Object.freeze({ poNotify: 'digest', peerDelivery: 'mailbox', hindsightWorkers: 'off' });

const qaSkills = new Set(['ego-browser', 'ego-recorder', 'input-replay']);

export const kinds = new Set(['handoff', 'result', 'review', 'blocked', 'ask', 'ready']);

export const sliceIdPattern = /^S[1-9]\d*$/;

export const humanIdPattern = /^H[1-9]\d*$/;

export const decisionIdPattern = /^D[1-9]\d*$/;

export const DECISION_LOG_MIN_IMPORTANCE = 3;

export const humanCategories = new Set(['auth', 'secret', 'permission', 'decision', 'verify', 'other']);

export const verdictValues = new Set(['pass', 'fail']);

export const EMPTY_GIT_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';

export const runLabel = 'hc.team.run';

export const roleLabel = 'hc.team.role';

export const serverLabel = 'hc.team.server';

export const presetLabel = 'hc.team.preset';

export const parentLabel = 'hc.team.parent';

export const cwdLabel = 'hc.team.cwd';

export const lastLabel = 'hc.team.last';

export const taskLabel = 'hc.team.task';

export const isObject = value => value !== null && typeof value === 'object' && !Array.isArray(value);

export const isId = (value, pattern) => typeof value === 'string' && new RegExp(pattern).test(value);

export const pointer = (path, key) => `${path}/${String(key).replaceAll('~', '~0').replaceAll('/', '~1')}`;

export class CliError extends Error {
  constructor(message, issues = []) {
    super(message);
    this.issues = issues;
  }
}

export const pretty = value => `${JSON.stringify(value, null, 2)}\n`;

export const oneLine = value => String(value).replace(/[\r\n\u2028\u2029]+/g, ' ');

export const messageOf = error => error instanceof Error ? error.message : String(error);

export function parseJson(text, source) {
  try { return JSON.parse(text); } catch { throw new CliError(`Invalid JSON in ${source}`); }
}

export async function readBytes(path, optional = false) {
  try { return await readFile(path); } catch (error) {
    if (optional && error.code === 'ENOENT' && !await statFile(path)) return undefined;
    if (error.code === 'ENOENT') throw new CliError(`File not found: ${path}`);
    throw error;
  }
}

export async function readJson(path, optional = false) {
  const bytes = await readBytes(path, optional);
  return bytes === undefined ? undefined : parseJson(bytes, path);
}

export const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

export async function atomicWrite(path, data, { replace = false, expectedSha, mode = 0o600 } = {}) {
  const dir = dirname(path);
  await mkdir(dir, { recursive: true });
  const temp = join(dir, `.tmp-${process.pid}-${randomBytes(6).toString('hex')}`);
  const file = await open(temp, 'wx', mode);
  try {
    try { await file.writeFile(data); } finally { await file.close(); }
    if (expectedSha !== undefined) {
      const current = await readFile(path).catch(error => { if (error.code !== 'ENOENT') throw error; });
      if (current === undefined || sha256(current) !== expectedSha) {
        throw new CliError(`Conflict: ${basename(path)} changed or no longer exists; reload before saving`);
      }
    }
    if (replace) await rename(temp, path);
    else await link(temp, path);
    return true;
  } catch (error) {
    if (!replace && error.code === 'EEXIST') return false;
    throw error;
  } finally {
    await unlink(temp).catch(() => {});
  }
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err?.code === 'EPERM';
  }
}

export async function withFileLock(lockPath, fn, busyMessage = 'Operation is already in progress', { waitMs = 0, staleMs = 15000 } = {}) {
  let lock;
  let ownedIno = null;
  const deadline = waitMs > 0 ? Date.now() + waitMs : 0;
  const token = `${process.pid}:${Date.now()}:${randomBytes(6).toString('hex')}`;
  try {
    while (true) {
      try {
        lock = await open(lockPath, 'wx', 0o600);
        await lock.writeFile(`${process.pid}\n${Date.now()}\n${token}\n`, 'utf8').catch(() => {});
        ownedIno = (await lock.stat().catch(() => null))?.ino ?? null;
        break;
      } catch (error) {
        if (error.code !== 'EEXIST') throw error;
        // Stale-PID recovery serialized via reclaim side-lock + inode re-check so two waiters NEVER unlink a freshly acquired lock!
        const st = await stat(lockPath).catch(() => null);
        if (st && (Date.now() - st.mtimeMs) > staleMs) {
          const reclaimPath = `${lockPath}.reclaim`;
          const reclaimHandle = await open(reclaimPath, 'wx', 0o600).catch(() => null);
          if (reclaimHandle) {
            try {
              const st2 = await stat(lockPath).catch(() => null);
              if (st2 && st2.ino === st.ino && (Date.now() - st2.mtimeMs) > staleMs) {
                const raw = await readFile(lockPath, 'utf8').catch(() => '');
                const holderPid = Number.parseInt(raw.split('\n')[0] ?? '', 10);
                if (!Number.isInteger(holderPid) || !isPidAlive(holderPid)) {
                  await unlink(lockPath).catch(() => {});
                }
              }
            } finally {
              await reclaimHandle.close().catch(() => {});
              await unlink(reclaimPath).catch(() => {});
            }
            continue;
          }
          // Clean up abandoned reclaim side-lock if older than staleMs
          const rst = await stat(reclaimPath).catch(() => null);
          if (rst && (Date.now() - rst.mtimeMs) > staleMs) {
            await unlink(reclaimPath).catch(() => {});
          }
        }
        if (!deadline || Date.now() >= deadline) throw new CliError(busyMessage);
        await delay(25);
      }
    }
    return await fn();
  } finally {
    if (lock) {
      try { await lock.close(); } finally {
        const curStat = await stat(lockPath).catch(() => null);
        if (curStat && (ownedIno == null || curStat.ino === ownedIno)) {
          await unlink(lockPath).catch(error => { if (error.code !== 'ENOENT') throw error; });
        }
      }
    }
  }
}

export async function statFile(path) {
  return lstat(path).catch(error => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
}

export function assertPresetId(id) {
  if (!isId(id, presetId)) throw new CliError(`Invalid preset ID: ${id}`);
}

export function assertRunId(id) {
  if (!runIdPattern.test(id)) throw new CliError(`Invalid run ID: ${id}`);
}

export async function getRoot(cwd = process.cwd()) {
  const path = resolve(cwd);
  try {
    return (await exec('git', ['rev-parse', '--show-toplevel'], { cwd: path })).stdout.replace(/\r?\n$/, '');
  } catch {
    if (!(await stat(path).catch(error => { if (error.code !== 'ENOENT') throw error; }))?.isDirectory()) {
      throw new CliError(`Not a directory: ${path}`);
    }
    return path;
  }
}

export const overlayPath = (root, id) => join(root, 'docs/agent-presets', id);

export const presetPath = id => join(getPresetsDir(), `${id}.json`);

export const runPath = id => join(runsDir, id);
export const humanPath = id => id === 'inbox' ? join(runsDir, '../inbox') : runPath(id);

export const worktreePath = (runId, instanceId) => join(runPath(runId), 'worktrees', instanceId);

export const routesPath = () => join(getPresetsDir(), '_routes.json');

export const modelsPath = () => join(getPresetsDir(), '_models.md');

export const toolsPath = () => join(getPresetsDir(), '_tools.md');

export const QUOTA_LIMIT_RE = /you(?:['’]ve| have) reached your (?:monthly|daily) Google AI (?:Ultra|Pro) allowance\b|you(?:'ve| have) hit your (?:\d+[-\s]?hour|daily|weekly|usage|session) limit|\b(?:5-hour|weekly) limit\b|out of usage credits|credit balance is too low|insufficient_quota|quota[ _-]exceeded|rate_limit_error|usage[ _-]limit[ _-](?:reached|exceeded)|too many requests.*(?:try again|later)|limit reached.*resets \d/i;

export const MAX_ROLE_INSTANCES = 8;

export const MAX_TOTAL_ROLES = 12;

export const ROUND_CAP = 3;

export const MAX_ARTIFACT_BYTES = 5 * 1024 * 1024;

export function findAfterCycle(roles = []) {
  const nonVerify = new Map();
  for (const role of roles) {
    if (!role || typeof role.id !== 'string' || role.verify) continue;
    nonVerify.set(role.id, Array.isArray(role.after) ? role.after : []);
  }
  const state = new Map(); // 0=unvisited, 1=visiting, 2=done
  const stack = [];
  function dfs(id) {
    state.set(id, 1);
    stack.push(id);
    for (const dep of nonVerify.get(id) ?? []) {
      if (!nonVerify.has(dep)) continue;
      if (state.get(dep) === 1) {
        const start = stack.indexOf(dep);
        return [...stack.slice(start), dep];
      }
      if (!state.get(dep)) {
        const hit = dfs(dep);
        if (hit) return hit;
      }
    }
    stack.pop();
    state.set(id, 2);
    return null;
  }
  for (const id of nonVerify.keys()) {
    if (!state.get(id)) {
      const hit = dfs(id);
      if (hit) return hit;
    }
  }
  return null;
}

export function effAfter(role, presetIds) {
  return (role?.after ?? []).filter(id => presetIds.has(id));
}

// A report role is the run's sink: once a slice leaves the pipeline it gets a report slice, so it
// never takes over, reviews, or appears as a slice target for the PO's own work.
export function isReportRole(spec) {
  return Boolean(spec) && !spec.verify && (spec.route === 'report' || spec.id === 'reporter');
}

// A looper role continuously scans run telemetry and codebase checks for bottlenecks, lands hands-on
// fixes with permanent guardrails, and logs measured keep/revert verdicts without hijacking intake
// or auto-triggering unrelated QA verifiers.
export function isLooperRole(spec) {
  return Boolean(spec) && !spec.verify && (spec.route === 'looper' || spec.id === 'looper');
}

export function isQaRole(role) {
  return Boolean(role && (role.id.includes('qa') || (role.skills ?? []).some(skill => qaSkills.has(skill))));
}

export function effectivePoNotify(meta, preset) {
  return meta?.poNotify ?? preset?.poNotify ?? 'all';
}

export function effectivePeerDelivery(meta, preset) {
  return meta?.peerDelivery ?? preset?.peerDelivery ?? 'direct';
}

export async function resolveTextInput(positionalText, options, label = 'Summary') {
  const fromFile = options.file !== undefined ? await readFile(resolve(options.file), 'utf8') : null;
  const fromStdin = options.stdin ? await readOptionalStdinText() : null;
  const sources = [positionalText !== undefined, fromFile !== null, Boolean(options.stdin)].filter(Boolean).length;
  if (sources > 1) throw new CliError(`Provide only one of positional ${label}, --file, or --stdin`);
  const raw = fromFile ?? fromStdin ?? positionalText ?? '';
  if (!String(raw).trim()) throw new CliError(`${label} must not be empty`);
  return String(raw).trim();
}

export async function readOptionalStdinText() {
  if (process.stdin.isTTY) return '';
  let text = '';
  process.stdin.setEncoding('utf8');
  for await (const chunk of process.stdin) text += chunk;
  return text;
}
