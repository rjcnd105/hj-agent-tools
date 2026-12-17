#!/usr/bin/env node
// Zero-dependency stdio JSON-RPC 2.0 MCP server for hj-team (`hj-team mcp`).
// Exposes typed Blackboard, Interrupt-Budget Inbox, Wave DAG Send, Stage-0 Ready,
// Silent Report, Waivers, Facts, and Hindsight Decision Export tools — eliminating
// bash PATH issues, zsh backtick escaping bugs, and manual events.jsonl parsing.

import { execFile } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { blackboardViews, loadBlackboard } from './blackboard.mjs';
import { DEFAULT_SOCKET_PATH, MAX_FRAME_BYTES, TeamBrokerClient } from './broker.mjs';
import { existsSync } from 'node:fs';

let sharedBrokerClient = null;
export function closeSharedBrokerClient() {
  if (sharedBrokerClient) {
    sharedBrokerClient.close();
    sharedBrokerClient = null;
  }
}
async function tryBrokerCall(op, params, env = process.env, { mutating = false, timeoutMs = 5000 } = {}) {
  if (env.HJ_TEAM_NO_BROKER === '1') return null;
  const sock = env.HJ_TEAM_BROKER_SOCKET || DEFAULT_SOCKET_PATH;
  if (!existsSync(sock)) return null;
  try {
    if (!sharedBrokerClient || sharedBrokerClient.socketPath !== sock) {
      if (sharedBrokerClient) sharedBrokerClient.close();
      sharedBrokerClient = new TeamBrokerClient(sock);
    }
    return await sharedBrokerClient.call(op, params, { timeoutMs });
  } catch (err) {
    if (err?.rpcError) throw err;
    if (mutating && err?.afterSend) {
      // Never silently fall back to CLI after bytes were sent to broker (prevents duplicate mutations!).
      throw new Error(`Broker error after send on ${op} (not retried to avoid duplicate): ${err.message}`);
    }
    return null;
  }
}

const execFileAsync = promisify(execFile);
const CLI_PATH = fileURLToPath(new URL('./hj-team.mjs', import.meta.url));
const RUNS_DIR = join(homedir(), '.local/state/hj-team/runs');
const SERVER_INFO = { name: 'hj-team', version: '2.0.0' };
const SUPPORTED_PROTOCOL_VERSION = '2025-03-26';

export const MCP_TOOLS = [
  {
    name: 'team_human',
    description: 'Ask a human about preference, scope, authority, irreversible actions or access. Continue independent work without waiting in chat. Hold sensitive actions; proceed only with a reversible recommendation. List your questions, get an answer (acknowledges receipt), mark its delivery_id applied only after acting on it, or withdraw your own open question. Do not duplicate ADE decisions.',
    inputSchema: {
      type: 'object', required: ['action'], additionalProperties: false,
      properties: {
        action: { type: 'string', enum: ['ask', 'list', 'get', 'applied', 'withdraw'] },
        question: { type: 'string', description: 'Required for ask.' },
        id: { type: 'string', description: 'For get/withdraw: <run|inbox>.H<n>. For applied: the exact answer.delivery_id.' },
        note: { type: 'string', description: 'Required for withdraw.' },
        reason: { type: 'string', enum: ['preference', 'scope', 'authority', 'irreversible', 'access'] },
        category: { type: 'string', enum: ['decision', 'auth', 'secret', 'permission', 'verify', 'other'] },
        importance: { type: 'integer', minimum: 0, maximum: 10 },
        whilePending: { type: 'string', enum: ['hold', 'proceed'] },
        options: { type: 'array', items: {
          type: 'object', required: ['label'], additionalProperties: false,
          properties: Object.fromEntries(['id', 'label', 'summary', 'detail', 'gain', 'cost', 'next', 'revert'].map(k => [k, { type: 'string' }])),
        } },
        ...Object.fromEntries(['context', 'recommend', 'why', 'proceedWith', 'slice', 'report', 'url', 'resume', 'key', 'runId'].map(k => [k, { type: 'string' }])),
      },
    },
  },
  {
    name: 'team_board',
    description: 'Read materialized O(1) Blackboard state (open slices, full verdict findings, active facts, gate waivers, coalesced PO inbox, peer mailboxes) without parsing events.jsonl.',
    inputSchema: {
      type: 'object',
      properties: {
        runId: { type: 'string', description: '6-char run ID (auto-inferred from $HC_TERMINAL_ID if omitted).' },
        slice: { type: 'string', description: 'Optional slice ID (e.g. S12) for full detail + verdict text.' },
        all: { type: 'boolean', description: 'Include closed/done slices (default false).' },
      },
    },
  },
  {
    name: 'team_inbox',
    description: 'Read or pop coalesced, deduplicated PO digest or worker peer mailbox without stale notifications.',
    inputSchema: {
      type: 'object',
      properties: {
        runId: { type: 'string' },
        role: { type: 'string', description: 'Target role ID or "parent".' },
        pop: { type: 'boolean', description: 'Clear inbox after reading.' },
      },
    },
  },
  {
    name: 'team_flush_po',
    description: 'Flush coalesced PO inbox digest as one compact message when PO terminal is idle/done.',
    inputSchema: {
      type: 'object',
      properties: {
        runId: { type: 'string' },
        force: { type: 'boolean', description: 'Deliver even if parent is currently working.' },
      },
    },
  },
  {
    name: 'team_report',
    description: 'Tier-0 silent progress update to Blackboard (0 PTY interrupts). Use instead of chat pings.',
    inputSchema: {
      type: 'object',
      required: ['summary'],
      properties: {
        summary: { type: 'string' },
        kind: { type: 'string', enum: ['report', 'user-reject'], description: 'Use "user-reject" when a user rejects verified output on a real screen.' },
        tags: { type: 'array', items: { type: 'string' }, description: 'Optional tags such as visual-escape or functional-escape.' },
        slice: { type: 'string' },
        artifact: { type: 'string' },
        runId: { type: 'string' },
        from: { type: 'string' },
      },
    },
  },
  {
    name: 'team_send',
    description: 'Typed agent-to-agent send / Wave DAG slice dispatch / verdict submission (zero shell escaping). Supports dependsOn, owns Write-Set guard, tags for sparse verifyWhen routing, and peer mailbox defer.',
    inputSchema: {
      type: 'object',
      required: ['to', 'summary'],
      properties: {
        to: { type: 'string', description: 'Target role ID or "parent".' },
        summary: { type: 'string' },
        kind: { type: 'string', enum: ['handoff', 'result', 'review', 'blocked', 'ask'] },
        accept: { type: 'string', description: 'Observable acceptance criterion (required for new slice).' },
        slice: { type: 'string' },
        upstream: { type: 'string' },
        dependsOn: { type: 'array', items: { type: 'string' }, description: 'Wave DAG dependency slice IDs (auto-dispatches when all complete).' },
        owns: { type: 'array', items: { type: 'string' }, description: 'Declared file/glob Write-Set for conflict & Stage-0 boundary guard.' },
        strictOwns: { type: 'boolean', description: 'Reject on active Write-Set overlap.' },
        tags: { type: 'array', items: { type: 'string' }, description: 'Slice tags for sparse verifyWhen routing.' },
        verdict: { type: 'string', enum: ['pass', 'fail'] },
        defer: { type: 'boolean', description: 'Queue in peer mailbox if target worker is currently working.' },
        urgent: { type: 'boolean', description: 'Bypass interrupt budget / mailbox defer.' },
        artifact: { type: 'string' },
        runId: { type: 'string' },
        from: { type: 'string' },
      },
    },
  },
  {
    name: 'team_ready',
    description: 'Submit slice ready with Stage-0 deterministic pre-gate, clean vendor-excluded diff, sparse verifier routing, peer mailbox drain, and Wave DAG auto-unblock.',
    inputSchema: {
      type: 'object',
      required: ['slice', 'summary'],
      properties: {
        slice: { type: 'string' },
        summary: { type: 'string' },
        url: { type: 'string' },
        noPreview: { type: 'boolean' },
        artifact: { type: 'string' },
        nextAccept: { type: 'string' },
        verifiers: { type: 'array', items: { type: 'string' } },
        skipVerify: { type: 'boolean' },
        includeVendor: { type: 'boolean' },
        noGate: { type: 'boolean' },
        pathspecs: { type: 'array', items: { type: 'string' } },
        runId: { type: 'string' },
        from: { type: 'string' },
      },
    },
  },
  {
    name: 'team_close',
    description: 'Close a slice (PO/operator only), promoting next queued and unblocked Wave DAG slices.',
    inputSchema: {
      type: 'object',
      required: ['slice', 'reason'],
      properties: {
        slice: { type: 'string' },
        reason: { type: 'string' },
        runId: { type: 'string' },
        from: { type: 'string' },
      },
    },
  },
  {
    name: 'team_fact',
    description: 'Manage durable run-local verified facts/constraints on Blackboard (injected into fresh/refreshed worker briefs).',
    inputSchema: {
      type: 'object',
      required: ['action'],
      properties: {
        action: { type: 'string', enum: ['add', 'list', 'clear'] },
        summary: { type: 'string', description: 'Fact text (for action=add).' },
        target: { type: 'string', description: 'F# or key (for action=clear).' },
        key: { type: 'string' },
        scope: { type: 'string' },
        all: { type: 'boolean' },
        runId: { type: 'string' },
        from: { type: 'string' },
      },
    },
  },
  {
    name: 'team_waive',
    description: 'Manage declarative Stage-0 gate waivers on Blackboard (auto-clears when owner slice finishes).',
    inputSchema: {
      type: 'object',
      required: ['action'],
      properties: {
        action: { type: 'string', enum: ['add', 'list', 'clear'] },
        pattern: { type: 'string', description: 'Failing test/error pattern (for action=add).' },
        target: { type: 'string', description: 'W#, S#, or pattern (for action=clear).' },
        owner: { type: 'string', description: 'Owner slice ID (e.g. S91) responsible for fixing.' },
        reason: { type: 'string' },
        all: { type: 'boolean' },
        runId: { type: 'string' },
      },
    },
  },
  {
    name: 'team_decision',
    description: 'Log an importance >= 3 decision, list decisions, or export clean Hindsight-ready durable run memory.',
    inputSchema: {
      type: 'object',
      required: ['action'],
      properties: {
        action: { type: 'string', enum: ['log', 'list', 'export'] },
        topic: { type: 'string' },
        importance: { type: 'integer', minimum: 0, maximum: 10 },
        decision: { type: 'string' },
        why: { type: 'string' },
        options: { type: 'string' },
        by: { type: 'string' },
        slice: { type: 'string' },
        runId: { type: 'string' },
      },
    },
  },
  {
    name: 'team_status',
    description: 'Get live run status as { count, runs }: role context%/turn meters, open slices, facts, waivers, and PO inbox count. Without runId, returns your runs, or every live run. Use team_board for finished slices and full slice detail.',
    inputSchema: {
      type: 'object',
      properties: {
        runId: { type: 'string' },
      },
    },
  },
  {
    name: 'team_meta_audit',
    description: 'Zero-LLM meta-cognitive self-audit of a run, cross-run meta-sweep (with delta vs previous baseline and SIM ledger summary), and Hindsight memory health.',
    inputSchema: {
      type: 'object',
      properties: {
        runId: { type: 'string' },
        retro: { type: 'boolean', description: 'When true, returns a full Meta-Retrospective markdown document for one run.' },
        sweep: { type: 'boolean', description: 'When true, runs a cross-run meta-sweep across recent runs and SIM ledger entries.' },
        cwd: { type: 'string', description: 'Optional project path filter for sweep.' },
        all: { type: 'boolean', description: 'Force cross-project sweep even when called inside a run.' },
        days: { type: 'number', description: 'Lookback window in days for sweep (default 14).' },
        limit: { type: 'integer', description: 'Max recent runs to scan for sweep (default 20).' },
        save: { type: 'boolean', description: 'Save current sweep summary as the new delta baseline.' },
        verbose: { type: 'boolean', description: 'Include full per-run and verifier arrays in sweep output (default compact summary).' },
      },
    },
  },
  {
    name: 'team_work_queue',
    description: 'Atomic SQLite WAL work-stealing DAG queue via local UDS broker (enqueue/claim/complete/list slices with dependsOn & disjoint Write-Set enforcement).',
    inputSchema: {
      type: 'object',
      required: ['action', 'runId'],
      properties: {
        action: { type: 'string', enum: ['enqueue', 'claim', 'renew', 'complete', 'list'] },
        runId: { type: 'string' },
        sliceId: { type: 'string' },
        worker: { type: 'string' },
        gen: { type: 'integer' },
        force: { type: 'boolean' },
        priority: { type: 'integer' },
        dependsOn: { type: 'array', items: { type: 'string' } },
        owns: { type: 'array', items: { type: 'string' } },
        tags: { type: 'array', items: { type: 'string' } },
        capabilities: { type: 'array', items: { type: 'string' } },
        isolateWorktree: { type: 'boolean' },
        payload: { type: 'object' },
      },
    },
  },
  {
    name: 'team_lease',
    description: 'Advisory TTL file reservations (mcp_agent_mail style) and shared compute resource locks (SCARCE style, e.g. cargo:workspace) via local Rust UDS broker.',
    inputSchema: {
      type: 'object',
      required: ['action', 'runId'],
      properties: {
        action: { type: 'string', enum: ['acquire', 'renew', 'release', 'list', 'check'] },
        runId: { type: 'string' },
        kind: { type: 'string', enum: ['file', 'resource'], description: 'file (default, glob-aware) or resource (e.g. cargo:workspace).' },
        pattern: { type: 'string' },
        owner: { type: 'string' },
        exclusive: { type: 'boolean' },
        ttlMs: { type: 'integer' },
        reason: { type: 'string' },
        paths: { type: 'array', items: { type: 'string' } },
      },
    },
  },
];

// MCP defines `structuredContent` as an object, and clients reject the whole result otherwise.
// hj_team_mcp.rs `build_tool_ok` applies the same rule to delegated and broker results.
export function toolResult(data) {
  const isObject = data !== null && typeof data === 'object' && !Array.isArray(data);
  const structuredContent = isObject ? data : Array.isArray(data) ? { items: data } : { value: data ?? null };
  return {
    content: [{ type: 'text', text: JSON.stringify(structuredContent) }],
    structuredContent,
    isError: false,
  };
}

const STATUS_RUN_FIELDS = [
  'runId', 'presetId', 'projectRoot', 'parent', 'live', 'openSliceCount', 'doneSliceCount', 'closedSliceCount',
  'poInboxCount', 'decisionCount', 'decisionsLog', 'exitedQuotaRoles',
];
const STATUS_ROLE_FIELDS = [
  'id', 'address', 'state', 'status', 'turn', 'contextPct', 'contextHeavy', 'worktree', 'readOnly', 'verify', 'last',
  'quotaExhausted', 'quotaDetail', 'fallbackCommand',
];
const STATUS_SLICE_FIELDS = [
  'id', 'owner', 'phase', 'round', 'summary', 'accept', 'dependsOn', 'blocked', 'blockedReason', 'needsOperator',
  'missingReviewers', 'url', 'updatedAt',
];
const STATUS_FACT_FIELDS = ['id', 'key', 'scope', 'summary', 'from'];
const STATUS_WAIVER_FIELDS = ['id', 'pattern', 'ownerSlice', 'reason'];
const STATUS_HUMAN_FIELDS = ['id', 'category', 'importance', 'summary', 'from', 'slice', 'url', 'artifact', 'createdAt'];
// Only prose is shortened: a cut URL, path, command, or waiver pattern would still look usable.
const STATUS_PROSE_FIELDS = new Set(['summary', 'accept', 'blockedReason', 'reason']);
const STATUS_PROSE_LIMIT = 300;

function shortenProse(text, fullTextIn) {
  const chars = [...text]; // whole code points: the Rust server rejects a split surrogate pair
  return chars.length > STATUS_PROSE_LIMIT
    ? `${chars.slice(0, STATUS_PROSE_LIMIT).join('')}… [cut; full text in ${fullTextIn}]`
    : text;
}

function pickStatus(source, fields, fullTextIn = 'team_board') {
  const out = {};
  for (const field of fields) {
    const value = source[field];
    if (value === undefined || value === null || (Array.isArray(value) && !value.length)) continue;
    out[field] = typeof value === 'string' && STATUS_PROSE_FIELDS.has(field) ? shortenProse(value, fullTextIn) : value;
  }
  return out;
}

// `hj-team status --json` also carries editor data and event history (about 290k characters for five runs).
export function statusView(runs) {
  const pickAll = (items, fields, fullTextIn) => (items ?? []).map(item => pickStatus(item, fields, fullTextIn));
  return {
    count: runs.length,
    runs: runs.map(run => ({
      ...pickStatus(run, STATUS_RUN_FIELDS),
      roles: pickAll(run.roles, STATUS_ROLE_FIELDS),
      slices: pickAll(run.slices, STATUS_SLICE_FIELDS),
      facts: pickAll(run.facts, STATUS_FACT_FIELDS),
      waivers: pickAll(run.waivers, STATUS_WAIVER_FIELDS),
      humanItems: pickAll(run.humanItems, STATUS_HUMAN_FIELDS, `hj-team human list --run ${run.runId}`),
    })),
  };
}

const CLI_TIMEOUT_MS = 70000;

// A stopped call may already have changed the run, so the agent must check before it repeats it.
export function cliFailureMessage(error, { parsed = null, stdout = '', stderr = '' } = {}) {
  return error.killed
    ? `Timed out after ${CLI_TIMEOUT_MS / 1000}s. It may already have taken effect: check team_status or team_board before you repeat it.`
    : parsed?.error?.message || stderr.trim() || stdout.trim() || error.message;
}

async function runCli(args, { stdin = null, env = process.env } = {}) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = execFile(process.execPath, [CLI_PATH, ...args, '--json'], {
      env,
      timeout: CLI_TIMEOUT_MS,
      maxBuffer: 16 * 1024 * 1024,
    }, (error, stdout, stderr) => {
      const text = (stdout || '').trim();
      let parsed = null;
      if (text) {
        try { parsed = JSON.parse(text); } catch { /* plain text fallback */ }
      }
      if (error) {
        const err = new Error(cliFailureMessage(error, { parsed, stdout: text, stderr: stderr ?? '' }));
        err.data = parsed;
        return rejectPromise(err);
      }
      resolvePromise(parsed ?? { output: text });
    });
    if (stdin !== null && child.stdin) {
      child.stdin.end(String(stdin));
    } else if (child.stdin) {
      child.stdin.end();
    }
  });
}

// Fast-path direct in-process Blackboard read when runId is supplied (sub-1ms, no child process!).
async function fastBoardRead(args = {}) {
  if (!args.runId || !/^[a-z0-9]{6}$/.test(args.runId)) {
    const cliArgs = ['board'];
    if (args.runId) cliArgs.push(args.runId);
    if (args.slice) cliArgs.push('--slice', args.slice);
    if (args.all) cliArgs.push('--all');
    return runCli(cliArgs);
  }
  const runDir = join(RUNS_DIR, args.runId);
  const meta = await readFile(join(runDir, 'meta.json'), 'utf8').then(JSON.parse).catch(() => null);
  const loaded = await loadBlackboard(runDir, { runId: args.runId, hasParent: meta?.parent !== null });
  const views = blackboardViews(loaded.state);
  if (args.slice) {
    const slice = views.slices.find(s => s.id === args.slice);
    if (!slice) throw new Error(`Unknown slice ${args.slice} in run ${args.runId}`);
    return { runId: args.runId, mode: loaded.mode, slice, activeWaivers: views.waivers, activeFacts: views.facts };
  }
  return {
    runId: args.runId,
    presetId: meta?.presetId ?? null,
    parent: meta?.parent ?? null,
    poNotify: meta?.poNotify ?? 'all',
    peerDelivery: meta?.peerDelivery ?? 'direct',
    hindsightWorkers: meta?.hindsightWorkers ?? 'inherit',
    mode: loaded.mode,
    eventCount: loaded.state.eventCount,
    openSliceCount: views.slices.filter(s => s.phase !== 'done').length,
    doneSliceCount: views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length,
    closedSliceCount: views.slices.filter(s => s.outcome === 'closed').length,
    slices: args.all ? views.slices : views.slices.filter(s => s.phase !== 'done'),
    facts: views.facts,
    waivers: views.waivers,
    poInbox: views.poInbox,
    peerInboxes: Object.fromEntries(Object.entries(loaded.state.inboxes ?? {}).filter(([, v]) => v?.length > 0)),
    openHumanItems: views.humanItems.filter(h => !h.resolved),
    decisionCount: views.decisions.length,
  };
}

export async function dispatchToolCall(name, args = {}, { env = process.env } = {}) {
  const pushOpt = (arr, flag, val) => { if (val !== undefined && val !== null && val !== '') arr.push(flag, String(val)); };
  const pushFlag = (arr, flag, on) => { if (on) arr.push(flag); };

  switch (name) {
    case 'team_human': {
      const serverPid = process.argv.includes('--call-once') ? process.ppid : process.pid;
      return runCli(['human', 'mcp'], { stdin: JSON.stringify(args), env: { ...env, HJ_TEAM_MCP_PID: String(serverPid) } });
    }
    case 'team_board': {
      if (args.runId) {
        const brokerData = await tryBrokerCall('board.get', { runId: args.runId, slice: args.slice, all: Boolean(args.all) }, env);
        if (brokerData && !brokerData.stale) return brokerData;
      }
      // Only use direct in-process fast path when HOME matches process homedir (tests override HOME via env).
      if ((!env.HOME || env.HOME === homedir()) && args.runId) return fastBoardRead(args);
      const cliArgs = ['board'];
      if (args.runId) cliArgs.push(args.runId);
      pushOpt(cliArgs, '--slice', args.slice);
      pushFlag(cliArgs, '--all', args.all);
      return runCli(cliArgs, { env });
    }
    case 'team_inbox': {
      const cliArgs = ['inbox'];
      pushOpt(cliArgs, '--run', args.runId);
      pushOpt(cliArgs, '--role', args.role);
      pushFlag(cliArgs, '--pop', args.pop);
      return runCli(cliArgs, { env });
    }
    case 'team_flush_po': {
      const cliArgs = ['flush-po'];
      pushOpt(cliArgs, '--run', args.runId);
      pushFlag(cliArgs, '--force', args.force);
      return runCli(cliArgs, { env });
    }
    case 'team_report': {
      const hasCustomKind = Boolean(args.kind && args.kind !== 'report');
      const hasTags = Array.isArray(args.tags) && args.tags.length > 0;
      // Only take broker fast path when `from` is explicit and no `--artifact`/`--kind`/`--tag` is attached (100% parity).
      if (!env.HC_TERMINAL_ID && args.runId && args.from && !args.artifact && !hasCustomKind && !hasTags) {
        const requestId = `mcp-${Date.now()}-${randomBytes(4).toString('hex')}`;
        const brokerData = await tryBrokerCall(
          'board.report',
          { runId: args.runId, from: args.from, slice: args.slice ?? null, summary: args.summary ?? '', requestId },
          env,
          { mutating: true },
        );
        if (brokerData) return brokerData;
      }
      const cliArgs = ['report', '--stdin'];
      pushOpt(cliArgs, '--kind', args.kind);
      if (hasTags) cliArgs.push('--tag', args.tags.join(','));
      pushOpt(cliArgs, '--slice', args.slice);
      pushOpt(cliArgs, '--artifact', args.artifact);
      pushOpt(cliArgs, '--run', args.runId);
      pushOpt(cliArgs, '--from', args.from);
      return runCli(cliArgs, { stdin: args.summary ?? '', env });
    }
    case 'team_send': {
      const cliArgs = ['send', String(args.to ?? ''), '--stdin'];
      pushOpt(cliArgs, '--kind', args.kind);
      pushOpt(cliArgs, '--accept', args.accept);
      pushOpt(cliArgs, '--slice', args.slice);
      pushOpt(cliArgs, '--upstream', args.upstream);
      if (Array.isArray(args.dependsOn) && args.dependsOn.length) cliArgs.push('--depends-on', args.dependsOn.join(','));
      if (Array.isArray(args.owns) && args.owns.length) cliArgs.push('--owns', args.owns.join(','));
      pushFlag(cliArgs, '--strict-owns', args.strictOwns);
      if (Array.isArray(args.tags) && args.tags.length) cliArgs.push('--tags', args.tags.join(','));
      pushOpt(cliArgs, '--verdict', args.verdict);
      pushFlag(cliArgs, '--defer', args.defer);
      pushFlag(cliArgs, '--urgent', args.urgent);
      pushOpt(cliArgs, '--artifact', args.artifact);
      pushOpt(cliArgs, '--run', args.runId);
      pushOpt(cliArgs, '--from', args.from);
      return runCli(cliArgs, { stdin: args.summary ?? '', env });
    }
    case 'team_ready': {
      const cliArgs = ['ready', String(args.slice ?? ''), '--stdin'];
      pushOpt(cliArgs, '--url', args.url);
      pushFlag(cliArgs, '--no-preview', args.noPreview);
      pushOpt(cliArgs, '--artifact', args.artifact);
      pushOpt(cliArgs, '--next-accept', args.nextAccept);
      if (Array.isArray(args.verifiers) && args.verifiers.length) cliArgs.push('--verifiers', args.verifiers.join(','));
      pushFlag(cliArgs, '--skip-verify', args.skipVerify);
      pushFlag(cliArgs, '--include-vendor', args.includeVendor);
      pushFlag(cliArgs, '--no-gate', args.noGate);
      pushOpt(cliArgs, '--run', args.runId);
      pushOpt(cliArgs, '--from', args.from);
      if (Array.isArray(args.pathspecs) && args.pathspecs.length) cliArgs.push('--', ...args.pathspecs);
      return runCli(cliArgs, { stdin: args.summary ?? '', env });
    }
    case 'team_close': {
      const cliArgs = ['close', String(args.slice ?? ''), String(args.reason ?? '')];
      pushOpt(cliArgs, '--run', args.runId);
      pushOpt(cliArgs, '--from', args.from);
      return runCli(cliArgs, { env });
    }
    case 'team_fact': {
      if (args.action === 'add') {
        const cliArgs = ['fact', 'add', '--stdin'];
        pushOpt(cliArgs, '--key', args.key);
        pushOpt(cliArgs, '--scope', args.scope);
        pushOpt(cliArgs, '--run', args.runId);
        pushOpt(cliArgs, '--from', args.from);
        return runCli(cliArgs, { stdin: args.summary ?? '', env });
      }
      if (args.action === 'clear') {
        const cliArgs = ['fact', 'clear', String(args.target ?? '')];
        pushOpt(cliArgs, '--run', args.runId);
        pushOpt(cliArgs, '--from', args.from);
        return runCli(cliArgs, { env });
      }
      const cliArgs = ['fact', 'list'];
      pushOpt(cliArgs, '--run', args.runId);
      pushFlag(cliArgs, '--all', args.all);
      return runCli(cliArgs, { env });
    }
    case 'team_waive': {
      if (args.action === 'add') {
        const cliArgs = ['waive', 'add', String(args.pattern ?? '')];
        pushOpt(cliArgs, '--owner', args.owner);
        pushOpt(cliArgs, '--reason', args.reason);
        pushOpt(cliArgs, '--run', args.runId);
        return runCli(cliArgs, { env });
      }
      if (args.action === 'clear') {
        const cliArgs = ['waive', 'clear', String(args.target ?? '')];
        pushOpt(cliArgs, '--reason', args.reason);
        pushOpt(cliArgs, '--run', args.runId);
        return runCli(cliArgs, { env });
      }
      const cliArgs = ['waive', 'list'];
      pushOpt(cliArgs, '--run', args.runId);
      pushFlag(cliArgs, '--all', args.all);
      return runCli(cliArgs, { env });
    }
    case 'team_decision': {
      if (args.action === 'log') {
        const cliArgs = ['decision', 'log', String(args.topic ?? '')];
        pushOpt(cliArgs, '--importance', args.importance);
        pushOpt(cliArgs, '--decision', args.decision);
        pushOpt(cliArgs, '--why', args.why);
        pushOpt(cliArgs, '--options', args.options);
        pushOpt(cliArgs, '--by', args.by);
        pushOpt(cliArgs, '--slice', args.slice);
        pushOpt(cliArgs, '--run', args.runId);
        return runCli(cliArgs, { env });
      }
      if (args.action === 'export') {
        const cliArgs = ['decision', 'export'];
        pushOpt(cliArgs, '--run', args.runId);
        return runCli(cliArgs, { env });
      }
      const cliArgs = ['decision', 'list'];
      pushOpt(cliArgs, '--run', args.runId);
      return runCli(cliArgs, { env });
    }
    case 'team_status': {
      const cliArgs = ['status', '--light', '--open'];
      if (args.runId) cliArgs.push(args.runId);
      return statusView(await runCli(cliArgs, { env }));
    }
    case 'team_meta_audit': {
      if (args.sweep) {
        const cliArgs = ['meta-sweep'];
        pushOpt(cliArgs, '--cwd', args.cwd);
        if (args.all) cliArgs.push('--all');
        pushOpt(cliArgs, '--days', args.days);
        pushOpt(cliArgs, '--limit', args.limit);
        if (args.save) cliArgs.push('--save');
        const full = await runCli(cliArgs, { env });
        if (args.verbose || !full || typeof full !== 'object') return full;
        return {
          generatedAt: full.generatedAt,
          projectRoot: full.projectRoot,
          window: full.window,
          summary: full.summary,
          ...(full.delta ? { delta: full.delta } : {}),
          recurringFindings: (full.recurringFindings ?? []).slice(0, 6).map(f => ({
            id: f.id,
            severity: f.severity,
            count: f.count,
            runs: f.runs,
            sampleMetric: f.sampleMetric,
            fix: f.fix,
          })),
          verifiers: (full.verifiers ?? []).slice(0, 5),
          ...(full.item3Rollout ? { item3Rollout: full.item3Rollout } : {}),
          ...(full.simLedger ? { simLedger: full.simLedger } : {}),
          recentRuns: (full.runs ?? []).slice(0, 5).map(r => ({
            runId: r.runId,
            score: r.score,
            grade: r.grade,
            eventCount: r.eventCount,
            topFinding: r.topFinding,
          })),
          ...(full.saved ? { saved: true, snapshotPath: full.snapshotPath } : {}),
        };
      }
      const cliArgs = [args.retro ? 'meta-retro' : 'meta-audit'];
      if (args.runId) cliArgs.push(args.runId);
      return runCli(cliArgs, { env });
    }
    case 'team_work_queue': {
      const opMap = { enqueue: 'work.enqueue', claim: 'work.claim', renew: 'work.renew', complete: 'work.complete', list: 'work.list' };
      const op = opMap[args.action];
      if (!op) throw new Error(`Unknown work queue action: ${args.action}`);
      const mutating = args.action !== 'list';
      const res = await tryBrokerCall(op, args, env, { mutating });
      if (!res) throw new Error('Local UDS broker is not running (start via `hj-teamd` or `hj-team broker`)');
      return res;
    }
    case 'team_lease': {
      const opMap = { acquire: 'lease.acquire', renew: 'lease.renew', release: 'lease.release', list: 'lease.list', check: 'lease.check' };
      const op = opMap[args.action];
      if (!op) throw new Error(`Unknown lease action: ${args.action}`);
      const mutating = !['list', 'check'].includes(args.action);
      const res = await tryBrokerCall(op, args, env, { mutating });
      if (!res) throw new Error('Local UDS broker is not running (start via `hj-teamd` or `hj-team broker`)');
      return res;
    }
    default:
      throw new Error(`Unknown tool: ${name}`);
  }
}

export async function handleJsonRpcMessage(msg, { env = process.env } = {}) {
  if (!msg || typeof msg !== 'object') return null;
  const { id, method, params } = msg;
  // Notifications have no id -> no response.
  if (id === undefined && method?.startsWith('notifications/')) return null;

  try {
    switch (method) {
      case 'initialize':
        return {
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion: params?.protocolVersion ?? SUPPORTED_PROTOCOL_VERSION,
            capabilities: { tools: {} },
            serverInfo: SERVER_INFO,
          },
        };
      case 'ping':
        return { jsonrpc: '2.0', id, result: {} };
      case 'tools/list':
        return { jsonrpc: '2.0', id, result: { tools: MCP_TOOLS } };
      case 'tools/call': {
        const toolName = params?.name;
        const toolArgs = params?.arguments ?? {};
        try {
          const data = await dispatchToolCall(toolName, toolArgs, { env });
          return {
            jsonrpc: '2.0',
            id,
            result: toolResult(data),
          };
        } catch (toolErr) {
          return {
            jsonrpc: '2.0',
            id,
            result: {
              content: [{ type: 'text', text: JSON.stringify({ error: toolErr.message, ...(toolErr.data ? { detail: toolErr.data } : {}) }) }],
              isError: true,
            },
          };
        }
      }
      default:
        if (id === undefined) return null;
        return { jsonrpc: '2.0', id, error: { code: -32601, message: `Method not found: ${method}` } };
    }
  } catch (err) {
    if (id === undefined) return null;
    return { jsonrpc: '2.0', id, error: { code: -32603, message: err?.message ?? 'Internal error' } };
  }
}

export async function runMcpServer({ stdin = process.stdin, stdout = process.stdout, env = process.env } = {}) {
  let buf = Buffer.alloc(0);
  let framing = 'ndjson'; // switches to 'content-length' if client uses LSP headers

  const writeResponse = async resp => {
    if (!resp) return;
    const payload = JSON.stringify(resp);
    const out = framing === 'content-length'
      ? `Content-Length: ${Buffer.byteLength(payload, 'utf8')}\r\n\r\n${payload}`
      : `${payload}\n`;
    if (!stdout.write(out)) {
      await new Promise(resolve => stdout.once('drain', resolve));
    }
  };

  const processMessage = async rawJson => {
    let msg;
    try { msg = JSON.parse(rawJson); } catch { return; }
    const resp = await handleJsonRpcMessage(msg, { env });
    await writeResponse(resp);
  };

  await new Promise(resolveEnd => {
    let closed = false;
    const abortOversize = async reason => {
      if (closed) return;
      closed = true;
      buf = Buffer.alloc(0);
      await writeResponse({ jsonrpc: '2.0', id: null, error: { code: -32600, message: reason } }).catch(() => {});
      closeSharedBrokerClient();
      resolveEnd();
    };
    const drain = async () => {
      while (!closed && buf.length > 0) {
        // Detect Content-Length header framing.
        const headStr = buf.subarray(0, Math.min(buf.length, 64)).toString('utf8');
        if (/^Content-Length:\s*\d+/i.test(headStr)) {
          framing = 'content-length';
          const sepIdx = buf.indexOf('\r\n\r\n');
          if (sepIdx === -1) {
            if (buf.length > 8192) { await abortOversize('MCP header exceeds limit'); return; }
            return;
          }
          const header = buf.subarray(0, sepIdx).toString('utf8');
          const m = /Content-Length:\s*(\d+)/i.exec(header);
          if (!m) { buf = buf.subarray(sepIdx + 4); continue; }
          const bodyLen = Number(m[1]);
          if (!Number.isSafeInteger(bodyLen) || bodyLen < 0 || bodyLen > MAX_FRAME_BYTES) {
            await abortOversize(`MCP Content-Length ${bodyLen} exceeds limit (${MAX_FRAME_BYTES})`);
            return;
          }
          const bodyStart = sepIdx + 4;
          if (buf.length < bodyStart + bodyLen) return;
          const body = buf.subarray(bodyStart, bodyStart + bodyLen).toString('utf8');
          buf = buf.subarray(bodyStart + bodyLen);
          await processMessage(body);
          continue;
        }
        // Standard MCP stdio newline-delimited JSON.
        const nl = buf.indexOf(10);
        if (nl === -1) {
          if (buf.length > MAX_FRAME_BYTES) {
            await abortOversize(`MCP line exceeds limit (${MAX_FRAME_BYTES})`);
          }
          return;
        }
        if (nl > MAX_FRAME_BYTES) {
          await abortOversize(`MCP line exceeds limit (${MAX_FRAME_BYTES})`);
          return;
        }
        const line = buf.subarray(0, nl).toString('utf8').trim();
        buf = buf.subarray(nl + 1);
        if (line) await processMessage(line);
      }
    };

    let queue = Promise.resolve();
    stdin.on('data', chunk => {
      if (closed) return;
      const next = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      if (buf.length + next.length > MAX_FRAME_BYTES + 8192) {
        queue = queue.then(() => abortOversize(`MCP input buffer exceeds limit`));
        return;
      }
      buf = Buffer.concat([buf, next]);
      queue = queue.then(drain);
    });
    stdin.on('end', () => {
      queue.then(() => { if (!closed) { closed = true; closeSharedBrokerClient(); resolveEnd(); } });
    });
    stdin.on('error', () => { if (!closed) { closed = true; closeSharedBrokerClient(); resolveEnd(); } });
  });
}

if (import.meta.main) {
  if (process.argv.includes('--call-once')) {
    const chunks = [];
    for await (const chunk of process.stdin) chunks.push(chunk);
    const raw = Buffer.concat(chunks).toString('utf8').trim();
    try {
      const req = JSON.parse(raw || '{}');
      const data = await dispatchToolCall(req.name, req.arguments ?? {});
      process.stdout.write(`${JSON.stringify({ ok: true, data })}\n`);
    } catch (err) {
      process.stdout.write(`${JSON.stringify({
        ok: false,
        error: err?.message ?? 'Tool execution failed',
        ...(err?.data ? { detail: err.data } : {}),
      })}\n`);
    } finally {
      closeSharedBrokerClient();
    }
  } else {
    await runMcpServer();
  }
}
