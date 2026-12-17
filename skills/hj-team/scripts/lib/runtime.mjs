import { spawn } from 'node:child_process';
import { randomBytes, randomInt } from 'node:crypto';
import { existsSync } from 'node:fs';
import {
  appendFile,
  copyFile,
  mkdir,
  open,
  readFile,
  readdir,
  realpath,
  rm,
  stat,
  statfs,
  unlink,
  utimes,
} from 'node:fs/promises';
import { createConnection, createServer as createNetServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import {
  DEFAULT_DIFF_EXCLUDES,
  blackboardViews,
  extractChangedFilesFromNumstat,
  isExcludedDiffPath,
  loadBlackboard,
  poInboxNeedsWakeup,
} from '../blackboard.mjs';
import { normalizeHarness } from '../model-pool.mjs';
import { inFolder, scanServers } from '../servers.mjs';
import {
  CliError,
  EMPTY_GIT_TREE,
  QUOTA_LIMIT_RE,
  assertRunId,
  atomicWrite,
  effectivePoNotify,
  exec,
  humanPath,
  messageOf,
  oneLine,
  parentLabel,
  parseJson,
  pretty,
  readJson,
  roleLabel,
  runIdPattern,
  runLabel,
  runPath,
  runsDir,
  serverLabel,
  statFile,
  withFileLock,
  worktreePath,
} from './core.mjs';
export { withFileLock };
import {
  loadMachineConfigSync,
  readSnapshot,
  resolveExecutable,
  resolveUserShell,
} from './presets.mjs';
import { parseDiffNumstat, parseGitPatchStat } from './projections.mjs';

// As in Herdr's agent-delivery.js, only a documented hc send exit code
// paired with its JSON error kind proves that no input was submitted.
const sendRefusals = new Map([[3, 'not_found'], [9, 'blocked'], [10, 'status_mismatch'], [11, 'finished']]);

export function hc(args, { timeout = 65000 } = {}) {
  const child = exec(resolveExecutable('hc', process.cwd(), { skipShellProbe: true }), args, { timeout, maxBuffer: 8 * 1024 * 1024 });
  child.child.stdin?.on('error', () => {});
  child.child.stdin?.end();
  return child.then(({ stdout }) => stdout, error => {
    const detail = error.stderr?.trim() || error.stdout?.trim() || (error.killed ? 'timed out' : error.code);
    const failure = new CliError(`hc ${args[0]}: ${detail || 'failed'}`);
    if (args[0] === 'send' && sendRefusals.has(error.code)) {
      try { failure.refusedBeforeSend = JSON.parse(error.stderr)?.error?.kind === sendRefusals.get(error.code); }
      catch { /* An unrecognized response leaves submission uncertain. */ }
    }
    try { failure.response = JSON.parse(error.stdout); } catch { /* Not a JSON response. */ }
    throw failure;
  });
}

async function hcJson(args, options) {
  return parseJson(await hc(args, options), `hc ${args[0]} response`);
}

function connect(method, params) {
  const maxFrame = 64 * 1024 * 1024;
  const id = 1;
  return new Promise((resolve, reject) => {
    const child = spawn(resolveExecutable('hc', process.cwd(), { skipShellProbe: true }), ['connect'], { stdio: ['pipe', 'pipe', 'ignore'] });
    const timer = setTimeout(() => finish(new CliError('hc connect: timed out')), 3000);
    let done = false, chunks = [], size = 0;
    function finish(error, response) {
      if (done) return;
      done = true;
      clearTimeout(timer);
      child.stdout.destroy();
      if (child.exitCode === null && child.signalCode === null) child.kill();
      if (error) reject(error);
      else resolve(response);
    }
    child.once('error', error => finish(new CliError(`hc connect: ${error.code ?? 'could not start'}`)));
    child.stdout.on('error', () => finish(new CliError('hc connect: could not read response')));
    child.stdout.on('data', chunk => {
      for (let start = 0; start < chunk.length;) {
        const newline = chunk.indexOf(10, start);
        const frame = chunk.subarray(start, newline === -1 ? undefined : newline);
        size += frame.length;
        if (size > maxFrame) return finish(new CliError('hc connect: response frame exceeds 64 MiB'));
        chunks.push(frame);
        if (newline === -1) return;
        const line = Buffer.concat(chunks, size).toString('utf8');
        chunks = [];
        size = 0;
        if (line.trim()) {
          let response;
          try { response = parseJson(line, 'hc connect response'); } catch (error) { return finish(error); }
          if (response?.id === id) return finish(null, response);
        }
        start = newline + 1;
      }
    });
    child.once('close', () => finish(new CliError('hc connect: closed before a complete response')));
    child.stdin.on('error', () => {});
    child.stdin.end(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
  });
}

export const isLocal = address => typeof address === 'string' && address.length > 0 && !address.includes('/');

export const isAgent = terminal => Boolean(terminal?.status || terminal?.reported);

function brokerSocketPath() {
  return process.env.HJ_TEAM_BROKER_SOCKET || join(homedir(), '.local/state/hj-team/broker.sock');
}

function brokerRpcEnvelope(op, params = {}, timeoutMs = 250) {
  if (process.env.HJ_TEAM_NO_BROKER === '1') return Promise.resolve(null);
  const sockPath = brokerSocketPath();
  if (!existsSync(sockPath)) return Promise.resolve(null);
  return new Promise(resolveRpc => {
    let settled = false;
    const done = val => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      try { sock.destroy(); } catch {}
      resolveRpc(val);
    };
    const sock = createConnection(sockPath);
    const timer = setTimeout(() => done(null), timeoutMs);
    let buf = Buffer.alloc(0);
    sock.once('connect', () => {
      const payload = Buffer.from(JSON.stringify({ id: 1, op, params }), 'utf8');
      const frame = Buffer.allocUnsafe(4 + payload.length);
      frame.writeUInt32BE(payload.length, 0);
      payload.copy(frame, 4);
      sock.write(frame);
    });
    sock.on('data', chunk => {
      buf = buf.length ? Buffer.concat([buf, chunk]) : chunk;
      if (buf.length < 4) return;
      const len = buf.readUInt32BE(0);
      if (len > 32 * 1024 * 1024) return done(null);
      if (buf.length < 4 + len) return;
      try {
        const msg = JSON.parse(buf.subarray(4, 4 + len).toString('utf8'));
        done(msg);
      } catch {
        done(null);
      }
    });
    sock.once('error', () => done(null));
    sock.once('close', () => done(null));
  });
}

export async function brokerRpcFast(op, params = {}, timeoutMs = 250) {
  const env = await brokerRpcEnvelope(op, params, timeoutMs);
  return env?.ok ? env.data : null;
}

// Capability probe: only the Rust hj-teamd implements the idle-boundary flush ops (the Node broker rejects them).
export async function hasQueueFlusher() {
  const env = await brokerRpcEnvelope('po.schedule_flush', { runId: '' }, 250);
  return env?.ok === true;
}

export async function brokerRpcOrThrow(op, params = {}, timeoutMs = 1500) {
  const env = await brokerRpcEnvelope(op, params, timeoutMs);
  if (!env) throw new CliError('Local UDS broker is not running (start `hj-teamd` or `hj-team broker`)');
  if (!env.ok) throw new CliError(env.error || `Broker RPC ${op} failed`);
  return env.data;
}

export async function listTerminals(runId, { includeFinished = false, preferBroker = true } = {}) {
  if (!includeFinished && preferBroker) {
    const fast = await brokerRpcFast('terminals.list', runId ? { runId } : {}, 250);
    if (fast?.source === 'hc-events-ram' && Array.isArray(fast.terminals) && (!runId || fast.terminals.length > 0)) {
      return fast.terminals.filter(t => isLocal(t.address)
        && t.state === 'live'
        && (!runId || t.labels?.[runLabel] === runId));
    }
  }
  const params = { ...(includeFinished ? { all: true } : {}), ...(runId ? { labels: { [runLabel]: runId } } : {}) };
  const response = await connect('terminal.list', params);
  const terminals = response?.result?.terminals;
  if (!Array.isArray(terminals)) throw new CliError(response?.error?.message ?? 'hc terminal.list returned no terminals array');
  return terminals.filter(t => isLocal(t.address)
    && (t.state === 'live' || (includeFinished && t.state === 'finished'))
    && (!runId || t.labels?.[runLabel] === runId));
}

export async function allocateFreePorts(count) {
  if (count <= 0) return [];
  // Stay below macOS/IANA ephemeral port cutoff (49152) so servers.mjs discovers these listeners.
  const sockets = [];
  const used = new Set();
  try {
    const ports = [];
    for (let i = 0; i < count; i++) {
      let bound = null;
      for (let attempt = 0; attempt < 60; attempt++) {
        const port = randomInt(20000, 49000);
        if (used.has(port)) continue;
        const server = createNetServer();
        const ok = await new Promise(resolveListen => {
          server.once('error', () => resolveListen(false));
          server.listen(port, '127.0.0.1', () => resolveListen(true));
        });
        if (ok) {
          sockets.push(server);
          used.add(port);
          bound = port;
          break;
        }
      }
      if (bound === null) throw new CliError('Could not allocate a free non-ephemeral port');
      ports.push(bound);
    }
    return ports;
  } finally {
    await Promise.all(sockets.map(s => new Promise(res => s.close(() => res()))));
  }
}

export async function projectHasCargo(projectRoot) {
  if (!projectRoot) return false;
  if (await statFile(join(projectRoot, 'Cargo.toml'))) return true;
  const cratesDir = join(projectRoot, 'crates');
  const entries = await readdir(cratesDir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    if (!entry.isDirectory()) {
      if (!entry.isSymbolicLink()) continue;
      const targetStat = await stat(join(cratesDir, entry.name)).catch(() => null);
      if (!targetStat?.isDirectory()) continue;
    }
    if (await statFile(join(cratesDir, entry.name, 'Cargo.toml'))) return true;
  }
  return false;
}

export function worktreeCargoEnv(runDir, roleId, hasCargo, existingEnv = null) {
  if (!hasCargo || existingEnv?.CARGO_TARGET_DIR) return {};
  return {
    CARGO_TARGET_DIR: join(runDir, 'cargo-target', roleId),
    ...(existingEnv?.CARGO_INCREMENTAL !== undefined ? {} : { CARGO_INCREMENTAL: '0' }),
  };
}

export async function gcFinishedCargoTargets(liveTerminals, excludeRunId = null) {
  const liveRunIds = new Set(
    (liveTerminals ?? [])
      .filter(t => t.state === 'live')
      .map(t => t.labels?.[runLabel])
      .filter(Boolean),
  );
  const runEntries = await readdir(runsDir).catch(() => []);
  for (const rid of runEntries) {
    if (!runIdPattern.test(rid) || rid === excludeRunId || liveRunIds.has(rid)) continue;
    const targetDir = join(runsDir, rid, 'cargo-target');
    if (await statFile(targetDir)) {
      await rm(targetDir, { recursive: true, force: true }).catch(() => {});
    }
  }
}

export async function assertWorktreeCargoDiskSpace(dir, cargoWorktreeCount, { minGbPerRole = null, statfsFn = statfs } = {}) {
  if (!cargoWorktreeCount || cargoWorktreeCount <= 0) return;
  if (process.env.HJ_TEAM_SKIP_DISK_CHECK === '1') return;
  const perRoleGb = minGbPerRole ?? (Number(process.env.HJ_TEAM_MIN_WORKTREE_GB) || 15);
  if (!(perRoleGb > 0)) return;
  const fsInfo = await statfsFn(dir).catch(() => null);
  if (!fsInfo) return;
  const availBytes = Number(fsInfo.bavail) * Number(fsInfo.bsize);
  const requiredBytes = cargoWorktreeCount * perRoleGb * 1024 * 1024 * 1024;
  if (Number.isFinite(availBytes) && availBytes < requiredBytes) {
    const availGb = (availBytes / (1024 ** 3)).toFixed(1);
    const reqGb = (requiredBytes / (1024 ** 3)).toFixed(0);
    throw new CliError(`Insufficient free disk space for ${cargoWorktreeCount} Cargo worktree role(s): ${availGb} GiB available < ${reqGb} GiB required (${perRoleGb} GiB/role). Clean unused target/ directories or pass HJ_TEAM_SKIP_DISK_CHECK=1 to override.`);
  }
}

async function isWorktreeClean(wtPath) {
  if (await statFile(join(wtPath, '.jj'))) {
    const out = await exec('jj', ['--no-pager', 'diff', '--summary'], { cwd: wtPath, timeout: 10000 })
      .then(r => r.stdout.trim())
      .catch(() => null);
    if (out === null) return false;
    return out.length === 0;
  }
  if (await statFile(join(wtPath, '.git'))) {
    const out = await exec('git', ['status', '--porcelain'], { cwd: wtPath, timeout: 10000 })
      .then(r => r.stdout.trim())
      .catch(() => null);
    if (out === null) return false;
    return out.length === 0;
  }
  return false;
}

export async function cleanupRunWorktrees(runId, projectRoot) {
  const worktreesDir = join(runPath(runId), 'worktrees');
  const entries = await readdir(worktreesDir).catch(() => []);
  const cleaned = [];
  const leftover = [];
  for (const roleId of entries) {
    const wtPath = join(worktreesDir, roleId);
    const st = await statFile(wtPath);
    if (!st || !st.isDirectory() || st.isSymbolicLink()) continue;
    const clean = await isWorktreeClean(wtPath);
    if (!clean) {
      leftover.push({ roleId, path: wtPath, reason: 'uncommitted changes or unreadable VCS state' });
      continue;
    }
    if (projectRoot && await statFile(join(projectRoot, '.jj'))) {
      const wsName = `hc-${runId}-${roleId}`.slice(0, 48);
      await exec('jj', ['workspace', 'forget', wsName], { cwd: projectRoot, timeout: 15000 }).catch(() => {});
    } else if (projectRoot && await statFile(join(projectRoot, '.git'))) {
      await exec('git', ['worktree', 'remove', '--force', wtPath], { cwd: projectRoot, timeout: 15000 }).catch(() => {});
    }
    await rm(wtPath, { recursive: true, force: true }).catch(() => {});
    cleaned.push(roleId);
  }
  return { cleaned, leftover };
}

export async function ensureWorktree(projectRoot, runId, instanceId) {
  const target = worktreePath(runId, instanceId);
  const existing = await statFile(target);
  if (existing) {
    if (existing.isSymbolicLink() || !existing.isDirectory()) {
      throw new CliError(`Refusing non-directory or symlink worktree path for ${instanceId}: ${target}`);
    }
    const hasVcs = Boolean(await statFile(join(target, '.jj')) || await statFile(join(target, '.git')));
    if (!hasVcs || await realpath(target) === await realpath(projectRoot)) {
      throw new CliError(`Refusing unisolated worktree directory for ${instanceId}: ${target}`);
    }
    return target;
  }
  await mkdir(dirname(target), { recursive: true });
  if (await statFile(join(projectRoot, '.jj'))) {
    const wsName = `hc-${runId}-${instanceId}`.slice(0, 48);
    try {
      await exec('jj', ['workspace', 'add', '--name', wsName, '-r', '@', target], { cwd: projectRoot, timeout: 30000 });
      return target;
    } catch (error) {
      throw new CliError(`Failed to create jj workspace for ${instanceId}: ${oneLine(error.stderr || messageOf(error))}`);
    }
  }
  const branch = `hj-team/${runId}/${instanceId}`;
  try {
    await exec('git', ['worktree', 'add', '-b', branch, target, 'HEAD'], { cwd: projectRoot, timeout: 30000 });
    return target;
  } catch (firstError) {
    try {
      await exec('git', ['worktree', 'add', target, branch], { cwd: projectRoot, timeout: 30000 });
      return target;
    } catch {
      throw new CliError(`Failed to create git worktree for ${instanceId}: ${oneLine(firstError.stderr || messageOf(firstError))}`);
    }
  }
}

export function parseContextUsage(screen) {
  if (typeof screen !== 'string' || !screen.trim()) return null;
  const tail = screen.split(/\r?\n/).slice(-14).join('\n');
  // Pi footer: "76.2%/272k (auto)"
  const piMatch = tail.match(/\b(\d{1,3}(?:\.\d+)?)%\s*\/\s*\d+(?:\.\d+)?[kKmM]\b/);
  if (piMatch) {
    const pct = Math.round(Number(piMatch[1]));
    if (Number.isFinite(pct) && pct >= 0 && pct <= 100) return pct;
  }
  // Codex footer: "32% context left" -> 68% used
  const leftMatch = tail.match(/\b(\d{1,3}(?:\.\d+)?)%\s*context\s+left\b/i);
  if (leftMatch) {
    const pct = Math.round(100 - Number(leftMatch[1]));
    if (Number.isFinite(pct) && pct >= 0 && pct <= 100) return pct;
  }
  // Claude / generic status lines: "context: 74%", "ctx 74%", "74% context"
  const usedMatch = tail.match(/\b(?:context|ctx)\s*[:=]?\s*(\d{1,3}(?:\.\d+)?)%|\b(\d{1,3}(?:\.\d+)?)%\s*(?:context|ctx)\b/i);
  if (usedMatch) {
    const pct = Math.round(Number(usedMatch[1] ?? usedMatch[2]));
    if (Number.isFinite(pct) && pct >= 0 && pct <= 100) return pct;
  }
  return null;
}

// Prefer the host error: a Pi footer can push the actual quota message off the last three lines.
export function quotaDetail(status, screen = '') {
  const msg = oneLine(status?.msg ?? '');
  if (msg) return QUOTA_LIMIT_RE.test(msg) ? msg.slice(0, 240) : '';
  const tail = summarizeScreenTail(screen);
  if (QUOTA_LIMIT_RE.test(tail)) return tail;
  const lastError = screen.split(/\r?\n/).slice(-20).join('\n').split(/(?:^|\n)\s*Error:\s*/i);
  const error = lastError.length > 1 ? oneLine(lastError.at(-1)).slice(0, 240) : '';
  return QUOTA_LIMIT_RE.test(error) ? error : '';
}

export function summarizeScreenTail(screen) {
  if (typeof screen !== 'string' || !screen.trim()) return '';
  const meaningful = screen.split(/\r?\n/)
    .map(line => line.trim().replace(/\s{2,}/g, ' '))
    .filter(line => line && !/^[─━═\-_=│┃┌┐└┘├┤┬┴┼\s]+$/.test(line))
    .slice(-12)
    .slice(-3);
  const joined = oneLine(meaningful.join(' | '));
  return joined.length > 240 ? `...${joined.slice(-237)}` : joined;
}

export async function readTerminalScreen(address) {
  try {
    return await hc(['read', address], { timeout: 2000 });
  } catch { return ''; }
}

export async function readTerminalTail(address) {
  const screen = await readTerminalScreen(address);
  return quotaDetail(null, screen) || summarizeScreenTail(screen);
}

export async function spawnTerminal(plan, parent) {
  if (plan.reason) throw new CliError(plan.reason);
  const machine = loadMachineConfigSync();
  const mergedEnv = { ...(machine.env ?? {}), ...(plan.extraEnv ?? {}) };
  const envEntries = Object.entries(mergedEnv)
    .filter(([key]) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(key))
    .map(([key, value]) => `${key}=${value}`);
  const inner = envEntries.length > 0 ? ['/usr/bin/env', ...envEntries, ...plan.command] : plan.command;
  let argv;
  if (process.env.HJ_TEAM_NO_LOGIN_SHELL !== '1' && process.platform !== 'win32') {
    const shell = resolveUserShell(machine);
    argv = basename(shell) === 'fish'
      ? [shell, '-l', '-i', '-c', 'exec $argv', '--', ...inner]
      : [shell, '-ilc', 'exec "$@"', 'hj-team', ...inner];
  } else {
    // hc treats a single argument with spaces or shell syntax as a shell line.
    argv = inner.length === 1 && /[^a-zA-Z0-9_./-]/.test(inner[0]) ? ['/usr/bin/env', inner[0]] : inner;
  }
  const { address, reason, state } = await hcJson([
    'run', '--bg', '--json', '--no-notify', '--name', plan.name, '--cwd', plan.cwd,
    ...(parent === null ? ['--no-parent'] : ['--parent', parent]),
    ...Object.entries(plan.labels).flatMap(([key, value]) => ['--label', `${key}=${value}`]),
    '--', ...argv,
  ], { timeout: 15000 });
  if (!isLocal(address)) throw new CliError(reason ?? 'hc did not return a local terminal address');
  plan.address = address;
  if (state === 'finished') {
    const tail = await readTerminalTail(address);
    const base = reason ?? 'Terminal exited during launch';
    throw new CliError(tail ? `${base} (${tail})` : base);
  }
}

function looksUnsubmitted(screen, text) {
  if (!screen || !screen.trim()) return false;
  const tail = screen.split(/\r?\n/).slice(-18);
  const joined = tail.join('\n');
  if (/esc to interrupt/i.test(joined)) return false;
  if (/\[Pasted text #\d+/i.test(joined)) return true;
  const needle = oneLine(text).trim().slice(0, 24);
  if (!needle) return false;
  return tail.some(line => /^\s*[❯›>]\s/.test(line) && line.includes(needle));
}

export async function deliver(address, text, { idleOnly = false } = {}) {
  const condition = idleOnly ? ['--if', 'idle'] : [];
  const options = idleOnly ? { timeout: 5000 } : undefined;
  const result = await hcJson(['send', '--json', ...condition, '--', address, text], options).catch(error => {
    if (error.response?.started === false) return error.response;
    throw error;
  });
  if (result.started === false) {
    // A submitted prompt is not a refusal. Never send an unconditional key
    // after a conditional paste: the terminal may already be busy.
    if (idleOnly) return { sent: true, started: false, reason: 'submitted; did not enter working state' };
    // Some interactive TUIs (notably Claude Code) occasionally swallow Enter after bracketed paste.
    // Check the terminal screen before retrying Enter so we never double-submit an accepted prompt.
    const screen = await hc(['read', address], { timeout: 2000 }).catch(() => '');
    if (looksUnsubmitted(screen, text)) {
      await hc(['keys', address, 'Enter'], { timeout: 3000 }).catch(() => {});
      await delay(600);
      const after = await hc(['read', address], { timeout: 2000 }).catch(() => '');
      if (!looksUnsubmitted(after, text)) {
        return { sent: true, started: true, reason: null };
      }
    }
    return { sent: true, started: false, reason: 'submitted; did not enter working state' };
  }
  return { sent: true, ...(result.started === true ? { started: true } : {}), reason: null };
}

export function isTransientAgySplash(executable, tail) {
  if (normalizeHarness(executable) !== 'agy' || QUOTA_LIMIT_RE.test(tail)) return false;
  // Only logo art may precede the empty prompt; a question is not a splash.
  return /^(?:[▀-▟\s]+\|\s*)?>\s*\|\s*\? for shortcuts(?:\s+(?:Gemini|Claude|GPT)[\w .·()+-]*)?$/i.test(tail);
}

export async function waitForRole(address, executable) {
  const deadline = Date.now() + 45000;
  let transientBlockedUntil = 0;
  for (let remaining = deadline - Date.now(); remaining > 0; remaining = deadline - Date.now()) {
    const state = await hcJson(['wait', '--json', '--timeout', String(Math.ceil(remaining / 1000)), address], { timeout: remaining + 5000 });
    if (state.reason === 'message') continue;
    if (state.reason === 'status' && ['idle', 'done'].includes(state.status)) return;
    const detail = (state.reason === 'status' ? state.status : state.reason) ?? 'unknown';
    const tail = await readTerminalTail(address);
    // Antigravity briefly reports blocked between the splash and its first idle event.
    // Only retry its empty prompt; never submit to a blocked terminal.
    const agySplash = isTransientAgySplash(executable, tail);
    if (detail === 'blocked' && !QUOTA_LIMIT_RE.test(tail) && (agySplash || /signing in|authenticating|connecting/i.test(tail))) {
      if (!transientBlockedUntil) transientBlockedUntil = Math.min(deadline, Date.now() + 12000);
      if (Date.now() < transientBlockedUntil) {
        await delay(1000);
        continue;
      }
    }
    throw new CliError(tail ? `Terminal not ready: ${detail} (${tail})` : `Terminal not ready: ${detail}`);
  }
  const tail = await readTerminalTail(address);
  throw new CliError(tail ? `Terminal not ready: timeout (${tail})` : 'Terminal not ready: timeout');
}

export async function resolveSkillPath(skillName, projectRoot) {
  if (typeof skillName !== 'string' || !skillName || /[\\/]|^\.\.?$/.test(skillName)) return null;
  const home = homedir();
  const roots = [
    join(projectRoot, 'skills'),
    join(home, '.agents/skills'),
    join(home, '.claude/skills'),
    join(home, '.gemini/skills'),
    join(home, '.gemini/antigravity-cli/skills'),
    join(home, '.codex/skills'),
    join(home, '.pi/agent/skills'),
  ];
  for (const dir of roots) {
    const candidate = join(dir, skillName, 'SKILL.md');
    if (await statFile(candidate)) return candidate;
  }
  return null;
}

export async function listOverlayTools(overlayDir) {
  const dir = join(overlayDir, 'tools');
  const names = await readdir(dir).catch(() => []);
  return names
    .filter(name => name !== 'README.md' && !name.startsWith('.'))
    .sort()
    .map(name => join(dir, name));
}

export async function readAllEvents(runId) {
  const path = join(humanPath(runId), 'events.jsonl');
  const text = await readFile(path, 'utf8').catch(error => {
    if (error.code === 'ENOENT') return '';
    throw error;
  });
  return text.split('\n').filter(Boolean).flatMap(row => {
    try { return [JSON.parse(row)]; } catch { return []; }
  });
}

export async function readRunBlackboard(runId, { hasParent = true, persist = true } = {}) {
  return loadBlackboard(runPath(runId), { runId, hasParent, persist });
}

export async function appendRunEvents(runId, records, { hasParent = true } = {}) {
  const list = Array.isArray(records) ? records : [records];
  if (!list.length) return;
  const runDir = humanPath(runId);
  await appendFile(join(runDir, 'events.jsonl'), list.map(r => `${JSON.stringify(r)}\n`).join(''), { mode: 0o600 });
  if (list.some(r => r.kind?.startsWith('human-'))) {
    // The append is durable. Cache failures must not invite a duplicate mutation.
    const { refreshHumanIndex } = await import('./human-index.mjs');
    await refreshHumanIndex(runId).catch(err => process.stderr.write(`Warning: human index: ${messageOf(err)}\n`));
  }
  if (runId === 'inbox') return;
  const loaded = await loadBlackboard(runDir, { runId, hasParent, persist: true }).catch(() => null);
  const poTrigger = list.some(r => r.kind === 'po-inbox')
    || (list.some(r => ['tune', 'close', 'result'].includes(r.kind)) && (loaded?.state?.poInbox?.length ?? 0) > 0);
  if (poTrigger) {
    const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
    const preset = meta?.poNotify == null ? await readSnapshot(join(runDir, 'preset.json')).catch(() => null) : null;
    const views = loaded ? blackboardViews(loaded.state) : null;
    const needsFlush = views
      ? poInboxNeedsWakeup(views.poInbox, views.slices, { poNotify: effectivePoNotify(meta, preset) })
      : true;
    if (needsFlush) {
      await brokerRpcFast('po.schedule_flush', { runId }, 250);
    }
  }
  const mailboxRoles = [...new Set(list.filter(r => r.kind === 'mailbox-put' && r.to).map(r => r.to))];
  for (const role of mailboxRoles) {
    await brokerRpcFast('mailbox.schedule_flush', { runId, role }, 250);
  }
}

export async function isGitCheckout(cwd) {
  try {
    await exec('git', ['rev-parse', '--git-dir'], { cwd, timeout: 5000 });
    return true;
  } catch {
    return false;
  }
}

// Seed the throwaway index from the checkout's real one. With its stat cache `git add -A` re-hashes only
// changed files (an empty index re-reads and re-filters every tracked file) and keeps tracked-but-ignored
// files in the tree, matching `git status`. The real index is only read.
async function seedSnapshotIndex(cwd, tmpIndex) {
  try {
    const { stdout } = await exec('git', ['rev-parse', '--path-format=absolute', '--git-path', 'index'], { cwd, timeout: 5000 });
    const realIndex = stdout.trim();
    const st = await stat(realIndex);
    await copyFile(realIndex, tmpIndex);
    // Keep the source mtime: git's racy-clean check compares each cached entry against the index file's mtime.
    await utimes(tmpIndex, st.atime, st.mtime);
  } catch {
    await unlink(tmpIndex).catch(() => {}); // no index yet or unreadable: start empty, as before
  }
}

// Handoff baselines are best-effort (the diff falls back to HEAD), but the fallback must be visible.
export async function captureBaseTreeOrWarn(cwd) {
  const startedAt = Date.now();
  try {
    return await captureTreeSnapshot(cwd);
  } catch (error) {
    process.stderr.write(`Warning: tree snapshot failed in ${cwd} after ${Date.now() - startedAt}ms (${oneLine(messageOf(error)).slice(0, 160)}); the round-1 diff falls back to HEAD\n`);
    return null;
  }
}

export async function captureTreeSnapshot(cwd) {
  if (await isGitCheckout(cwd)) {
    const tmpIndex = join(tmpdir(), `hj-team-idx-${process.pid}-${randomBytes(6).toString('hex')}`);
    const env = { ...process.env, GIT_INDEX_FILE: tmpIndex };
    try {
      await seedSnapshotIndex(cwd, tmpIndex);
      await exec('git', ['add', '-A'], { cwd, env, timeout: 15000, maxBuffer: 8 * 1024 * 1024 });
      const { stdout } = await exec('git', ['write-tree'], { cwd, env, timeout: 10000 });
      const tree = stdout.trim();
      return tree ? `git:${tree}` : null;
    } finally {
      await unlink(tmpIndex).catch(() => {});
    }
  }
  if (await statFile(join(cwd, '.jj'))) {
    try {
      const { stdout } = await exec('jj', ['--no-pager', 'log', '-r', '@', '--no-graph', '-T', 'commit_id'], { cwd, timeout: 10000 });
      const id = stdout.trim();
      return id ? `jj:${id}` : null;
    } catch {
      return null;
    }
  }
  return null;
}

export async function computeTreeDiff(cwd, baseTree, headTree, pathspecs = [], { includeVendor = false, extraExcludes = [] } = {}) {
  const cleanSpecs = pathspecs.filter(Boolean);
  const excludes = includeVendor || cleanSpecs.length ? [] : [...DEFAULT_DIFF_EXCLUDES, ...(extraExcludes ?? [])];
  if (headTree?.startsWith('git:')) {
    const headRef = headTree.slice(4);
    let baseRef = baseTree?.startsWith('git:') ? baseTree.slice(4) : null;
    if (!baseRef && baseTree?.startsWith('jj:')) {
      // Colocated jj+git: a jj commit id is also a git commit, so an older `jj:` baseline stays usable.
      baseRef = await exec('git', ['rev-parse', '--verify', '--quiet', `${baseTree.slice(3)}^{tree}`], { cwd, timeout: 5000 })
        .then(r => r.stdout.trim() || null)
        .catch(() => null);
    }
    if (!baseRef) {
      baseRef = await exec('git', ['rev-parse', '--verify', 'HEAD'], { cwd, timeout: 5000 })
        .then(r => r.stdout.trim())
        .catch(() => EMPTY_GIT_TREE);
    }
    const tail = cleanSpecs.length
      ? ['--', ...cleanSpecs]
      : excludes.length
        ? ['--', '.', ...excludes.map(glob => `:(exclude,glob)${glob}`)]
        : [];
    const [diffRes, statRes, nameStatusRes] = await Promise.all([
      exec('git', ['diff', '--binary', baseRef, headRef, ...tail], { cwd, timeout: 15000, maxBuffer: 16 * 1024 * 1024 }),
      exec('git', ['diff', '--numstat', baseRef, headRef, ...tail], { cwd, timeout: 15000, maxBuffer: 4 * 1024 * 1024 }),
      exec('git', ['diff', '--name-status', '-z', '-M', baseRef, headRef, ...tail], { cwd, timeout: 15000, maxBuffer: 4 * 1024 * 1024 }).catch(() => ({ stdout: '' })),
    ]);
    const changedSet = new Set(extractChangedFilesFromNumstat(statRes.stdout));
    if (nameStatusRes?.stdout) {
      // NUL-delimited `--name-status -z -M`: preserves BOTH old and new paths on renames/copies!
      const tokens = nameStatusRes.stdout.split('\0');
      for (let i = 0; i < tokens.length; i++) {
        const statusTok = tokens[i];
        if (!statusTok) continue;
        if (statusTok.startsWith('R') || statusTok.startsWith('C')) {
          if (tokens[i + 1]) changedSet.add(tokens[i + 1]);
          if (tokens[i + 2]) changedSet.add(tokens[i + 2]);
          i += 2;
        } else {
          if (tokens[i + 1]) changedSet.add(tokens[i + 1]);
          i += 1;
        }
      }
    }
    return {
      diffText: diffRes.stdout,
      stat: parseDiffNumstat(statRes.stdout),
      changedFiles: [...changedSet],
    };
  }
  if (headTree?.startsWith('jj:')) {
    const headRef = headTree.slice(3);
    const baseRef = baseTree?.startsWith('jj:') ? baseTree.slice(3) : '@-';
    const { stdout } = await exec('jj', ['--no-pager', 'diff', '--git', '--from', baseRef, '--to', headRef, ...cleanSpecs], {
      cwd, timeout: 15000, maxBuffer: 16 * 1024 * 1024,
    });
    let diffText = stdout;
    if (excludes.length && stdout.trim()) {
      const sections = stdout.split(/(?=^diff --git )/m).filter(sec => {
        const m = /^diff --git a\/(.+?) b\/(.+)$/m.exec(sec);
        if (!m) return true;
        return !isExcludedDiffPath(m[2], excludes);
      });
      diffText = sections.join('');
    }
    const changedFiles = [];
    const seen = new Set();
    for (const line of diffText.split(/\r?\n/)) {
      const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      if (m && !seen.has(m[2])) { seen.add(m[2]); changedFiles.push(m[2]); }
    }
    return { diffText, stat: parseGitPatchStat(diffText), changedFiles };
  }
  return { diffText: '', stat: { files: 0, insertions: 0, deletions: 0, summary: '0 files, +0/-0', large: false }, changedFiles: [] };
}

export async function resolvePreviewUrl({ urlOption, noPreview, preset, runId, from, ownerCwd, projectRoot, terminals }) {
  if (noPreview) return null;
  if (urlOption !== undefined) {
    if (!/^https?:\/\/[^\s]+$/.test(urlOption)) throw new CliError(`Invalid --url value: ${urlOption}`);
    return urlOption;
  }
  if (preset.preview?.url) return preset.preview.url;
  if (preset.preview?.required === false) return null;
  const scanned = await scanServers(terminals, { runId, projectRoot });
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const byAddr = scanned.byTerminal ?? {};
  const uniq = urls => [...new Set(urls.filter(Boolean))];
  const ownUrls = uniq(inRun
    .filter(t => {
      const srv = t.labels?.[serverLabel];
      return srv && (srv.endsWith(`-${from}`) || (ownerCwd && ownerCwd !== projectRoot && t.cwd && inFolder(t.cwd, ownerCwd)));
    })
    .flatMap(t => (byAddr[t.address] ?? []).map(r => r.url)));
  const sharedRunUrls = uniq(inRun
    .filter(t => t.labels?.[serverLabel])
    .flatMap(t => (byAddr[t.address] ?? []).map(r => r.url)));
  const projectUrls = uniq([
    ...Object.values(byAddr).flat().map(r => r.url),
    ...(scanned.detached ?? []).map(r => r.url),
  ]);
  for (const tier of [ownUrls, sharedRunUrls, projectUrls]) {
    if (tier.length === 1) return tier[0];
    if (tier.length > 1) {
      throw new CliError(`Multiple preview URLs found (${tier.join(', ')}); pass --url <url> or --no-preview`);
    }
  }
  throw new CliError(`No preview URL found for run ${runId} (checked overlay preview.url, run servers, and listeners under ${projectRoot}); start a dev server, pass --url <url>, or pass --no-preview for non-UI slices`);
}

export function formatIdentityLabel(idn) {
  if (!idn) return 'unknown';
  return [idn.model || idn.harness, idn.effort].filter(Boolean).join(' ') || idn.harness || 'unknown';
}

export function updateSnapshotRoleCommand(preset, targetRoleId, command) {
  // Only update an exact role ID match in preset.json; scaled instances (e.g. dev-2) record their
  // per-instance command in meta.instanceCommands so sibling instances (dev) keep their own model.
  return {
    ...preset,
    roles: (preset.roles ?? []).map(r => (r.id === targetRoleId ? { ...r, command: [...command] } : r)),
  };
}

export async function updateRunStateUnderLock(runDir, locksDir, mutator) {
  const snapshot = join(runDir, 'preset.json');
  const metaPath = join(runDir, 'meta.json');
  let outPreset = null, outMeta = null;
  await withFileLock(join(locksDir, 'snapshot.lock'), async () => {
    const latestPreset = await readSnapshot(snapshot).catch(() => null);
    const latestMeta = await readJson(metaPath, true).catch(() => null);
    const res = await mutator(latestPreset, latestMeta);
    outPreset = res?.preset ?? latestPreset;
    outMeta = res?.meta ?? latestMeta;
    if (res?.writePreset && outPreset) await atomicWrite(snapshot, pretty(outPreset), { replace: true });
    if (res?.writeMeta && outMeta) await atomicWrite(metaPath, pretty(outMeta), { replace: true });
  }, 'Run snapshot is busy', { waitMs: 5000 });
  return { preset: outPreset, meta: outMeta };
}

export function mergeExhaustedPool(existingPool, { allowHarnesses, allowModels, exhaustedHarnesses = [], exhaustedModels = [] } = {}) {
  const base = existingPool ?? { allowHarnesses: null, allowModels: null, exhaustedHarnesses: [], exhaustedModels: [] };
  const mergedH = [...new Set([...(base.exhaustedHarnesses ?? []), ...exhaustedHarnesses].map(normalizeHarness).filter(Boolean))];
  const mergedM = [...new Set([...(base.exhaustedModels ?? []), ...exhaustedModels].filter(Boolean))];
  return {
    allowHarnesses: allowHarnesses !== undefined ? allowHarnesses : (base.allowHarnesses ?? null),
    allowModels: allowModels !== undefined ? allowModels : (base.allowModels ?? null),
    exhaustedHarnesses: mergedH,
    exhaustedModels: mergedM,
  };
}

export function parentLiveRuns(terminals, address) {
  if (!address) return [];
  const seen = new Set();
  const runIds = [];
  for (const t of terminals) {
    const rid = t.labels?.[runLabel];
    if (rid && runIdPattern.test(rid) && t.labels?.[parentLabel] === address && !seen.has(rid)) {
      seen.add(rid);
      runIds.push(rid);
    }
  }
  return runIds;
}

async function tailEvents(runId, count = 20) {
  const path = join(runPath(runId), 'events.jsonl');
  let file;
  try { file = await open(path); } catch (error) {
    if (error.code === 'ENOENT') return [];
    throw error;
  }
  try {
    const chunks = [];
    let lines = 0;
    let offset = (await file.stat()).size;
    while (offset > 0 && lines <= count) {
      const length = Math.min(offset, 8192);
      offset -= length;
      const buffer = Buffer.alloc(length);
      const { bytesRead } = await file.read(buffer, 0, length, offset);
      const chunk = buffer.subarray(0, bytesRead);
      chunks.unshift(chunk);
      for (const byte of chunk) if (byte === 10) lines++;
    }
    const rows = Buffer.concat(chunks).toString('utf8').split('\n').filter(Boolean).slice(-count);
    return rows.flatMap(row => {
      try { return [JSON.parse(row)]; } catch { return []; }
    });
  } finally {
    await file.close();
  }
}

// Authorize writes against live hc labels, never broker snapshots or a previous MCP call.
export async function eventTerminals({ allowOffline = false } = {}) {
  const caller = process.env.HC_TERMINAL_ID;
  const terminals = await listTerminals(undefined, { preferBroker: !caller }).catch(error => {
    if (caller || !allowOffline) throw error;
    return [];
  });
  const matches = caller ? terminals.filter(t => t.address === caller) : [];
  if (caller && matches.length !== 1) throw new CliError('Cannot identify the calling terminal: ' + caller);
  return { terminals, self: matches[0] };
}

export function checkEventAuthor(self, runId, runParent, from) {
  const role = self?.labels?.[roleLabel];
  if (!role) {
    // A replacement keeps its run label before (or after a failed) role promotion.
    if (self?.labels?.[runLabel] && self.address !== runParent) {
      throw new CliError(`Terminal ${self.address} has no active role in run ${self.labels[runLabel]}`);
    }
    return;
  }
  if (self.labels[runLabel] !== runId) {
    if (self.address === runParent) return;
    throw new CliError('Role belongs to a different run');
  }
  if (from !== undefined && role !== from) throw new CliError(`Role ${role} cannot act as ${from} in run ${runId}`);
}

export async function resolveRunContextForEvent(options, { allowHumanFrom = false, allowInbox = false } = {}) {
  const { terminals, self } = await eventTerminals({ allowOffline: true });
  let runId = options.run ?? self?.labels?.[runLabel];
  if (!runId && self) {
    const ownedRuns = parentLiveRuns(terminals, self.address);
    if (ownedRuns.length === 1) runId = ownedRuns[0];
    else if (ownedRuns.length > 1) throw new CliError(`Multiple live runs for parent (${ownedRuns.join(', ')}); pass --run <runId>`);
  }
  if (allowInbox && (runId === 'inbox' || !runId)) {
    return { runId: 'inbox', runDir: humanPath('inbox'), meta: null, terminals, self, runParent: null,
      from: self?.name || self?.address || 'agent' };
  }
  if (!runId) throw new CliError('Cannot infer run; pass --run <runId>');
  assertRunId(runId);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  if (!meta) throw new CliError(`Run not found: ${runId}`);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const runParent = meta.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  if (!allowInbox) checkEventAuthor(self, runId, runParent, options.from);
  const selfIsRole = Boolean(self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]);
  const selfIsParent = Boolean(self && runParent && self.address === runParent);
  const from = options.from ?? (selfIsRole ? self.labels[roleLabel] : selfIsParent ? 'parent' : (allowHumanFrom ? 'human' : 'parent'));
  return { runId, runDir, meta, terminals, inRun, runParent, self, selfIsRole, selfIsParent, from };
}

export async function resolveBoardRunId(runIdArg, options) {
  const candidate = runIdArg ?? options.run;
  if (candidate !== undefined) {
    assertRunId(candidate);
    return candidate;
  }
  const terminals = await listTerminals().catch(() => []);
  const caller = process.env.HC_TERMINAL_ID;
  const self = terminals.find(t => t.address === caller);
  const direct = self?.labels?.[runLabel];
  if (direct && runIdPattern.test(direct)) return direct;
  const owned = caller ? parentLiveRuns(terminals, caller) : [];
  if (owned.length === 1) return owned[0];
  if (owned.length > 1) throw new CliError(`Multiple live runs (${owned.join(', ')}); pass <runId> or --run <runId>`);
  throw new CliError('Cannot infer run; pass <runId> or --run <runId>');
}
