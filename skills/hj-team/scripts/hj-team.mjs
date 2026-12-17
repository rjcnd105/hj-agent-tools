#!/usr/bin/env node
import { spawn } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { readFile, unlink } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { exportRunOtlpJson } from './lib/otel-export.mjs';
import { formatMetaSweepText, formatVerifierMetrics, sweepMetaHistory } from './meta-audit.mjs';
import { scanServers } from './servers.mjs';
import {
  CliError,
  MAX_ROLE_INSTANCES,
  assertPresetId,
  assertRunId,
  atomicWrite,
  getPresetsDir,
  getRoot,
  isObject,
  messageOf,
  modelsPath,
  oneLine,
  parseJson,
  presetPath,
  pretty,
  readBytes,
  readJson,
  routesPath,
  runPath,
  sha256,
} from './lib/core.mjs';
import {
  PRESET_JSON_SCHEMA,
  applyDefaults,
  checked,
  checkedRoutes,
  getPreset,
  globalVersionOf,
  inspectMachine,
  jsonFiles,
  listError,
  loadRoutes,
  loadSyncedModels,
  positiveInt,
  presetViews,
  readRouteTable,
  removeOverlay,
  resolveRoutes,
  saveMachineConfig,
  saveOverlay,
  showOverlay,
  updateProject,
} from './lib/presets.mjs';
import { formatDecisionTierSummary, formatSliceLine } from './lib/projections.mjs';
import {
  brokerRpcFast,
  brokerRpcOrThrow,
  formatIdentityLabel,
  listTerminals,
  resolveBoardRunId,
} from './lib/runtime.mjs';
import { formatRoleHint, listAllPresetRoles, reportRule } from './lib/workflow.mjs';
import { metaLedgerCommand, readSimLedger } from './lib/sim-ledger.mjs';
import { fallbackRole, launch, refreshRole, spawnRole, stop, tuneRun } from './lib/lifecycle.mjs';
import { closeSlice, ready, send } from './lib/slices.mjs';
import {
  boardCommand,
  decisionExport,
  decisionList,
  decisionLog,
  factAdd,
  factClear,
  factList,
  flushInboxCommand,
  flushPoCommand,
  inboxCommand,
  leaseCommand,
  metaAuditCommand,
  metaRetroCommand,
  metaSweepCommand,
  poBrief,
  reportProgress,
  status,
  waiveAdd,
  waiveClear,
  waiveList,
  workCommand,
} from './lib/ops.mjs';
import { humanAdd, humanDeliver, humanList, humanMirror, humanResolve, humanShow, teamHuman } from './lib/human.mjs';

export {
  EFFORT_ORDER,
  buildCommandFromModel,
  buildModelCatalog,
  clampEffort,
  extractCommandIdentity,
  modelKeyOf,
  normalizeHarness,
  resolveRoleModel,
} from './model-pool.mjs';
export {
  BLACKBOARD_VERSION,
  DEFAULT_DIFF_EXCLUDES,
  HINDSIGHT_MODES,
  blackboardViews,
  coalesceInboxItems,
  extractChangedFilesFromNumstat,
  findOutOfScopeFiles,
  findUnblockedDepSlices,
  findWriteSetConflicts,
  formatPoDigest,
  formatVerdictHighlights,
  globMatch,
  hindsightEnvForMode,
  isExcludedDiffPath,
  loadBlackboard,
  matchVerifyWhen,
  matchWaivers,
  poInboxNeedsWakeup,
  renderDecisionExportMarkdown,
  resolveRoleHindsightMode,
} from './blackboard.mjs';
export {
  getPresetsDir,
  getMachineConfigPath,
  NEW_RUN_DEFAULTS,
  QUOTA_LIMIT_RE,
  findAfterCycle,
  effAfter,
  isLooperRole,
  isReportRole,
} from './lib/core.mjs';
export { sweepMetaHistory } from './meta-audit.mjs';
export {
  PRESET_JSON_SCHEMA,
  validatePreset,
  mergePresetOverlay,
  diffPresetOverlay,
} from './lib/presets.mjs';
export {
  parseDiffNumstat,
  parseHumanOptions,
  deriveHumanItems,
  decisionRoutingFor,
  deriveDecisions,
  renderDecisionsMarkdown,
  deriveSlices,
  formatSliceLine,
  formatPoBrief,
} from './lib/projections.mjs';
export {
  projectHasCargo,
  worktreeCargoEnv,
  assertWorktreeCargoDiskSpace,
  parseContextUsage,
} from './lib/runtime.mjs';
export {
  parseRoleSelection,
  routeTargets,
  describePresetFlow,
  defaultWorkflow,
} from './lib/workflow.mjs';
export {
  getSimLedgerPath,
  appendSimLedgerEntry,
  resolveSimLedgerEntry,
  readSimLedger,
} from './lib/sim-ledger.mjs';

const builtinsDir = fileURLToPath(new URL('../../../presets/', import.meta.url));

function parseOptions(argv, spec, options, jsonInput) {
  const positional = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--') { positional.push(...argv.slice(i + 1)); break; }
    if (arg === '--help' || arg === '-h') { options.help = true; continue; }
    if (!arg.startsWith('--')) { positional.push(arg); continue; }
    const [, key, inline] = arg.match(/^--([^=]+)(?:=([\s\S]*))?$/) ?? [];
    if (key === 'json') {
      if (jsonInput && (inline !== undefined || (argv[i + 1] && !argv[i + 1].startsWith('--')))) {
        if (options.input !== undefined) throw new CliError('Duplicate --json input');
        options.input = inline ?? argv[++i];
      } else if (inline === undefined) options.json = true;
      else throw new CliError('--json does not take a value for this command');
      continue;
    }
    if (!Object.hasOwn(spec, key)) throw new CliError(`Unknown option: ${arg}`);
    if (Object.hasOwn(options, key)) throw new CliError(`Duplicate option: --${key}`);
    if (spec[key] === 'flag') {
      if (inline !== undefined) throw new CliError(`--${key} does not take a value`);
      options[key] = true;
    } else {
      if (inline === undefined && (argv[i + 1] === undefined || argv[i + 1] === '--')) {
        throw new CliError(`Missing value for --${key}`);
      }
      options[key] = inline ?? argv[++i];
    }
  }
  return positional;
}

async function presetInput(options, implicitStdin) {
  const sources = [options.file !== undefined, options.input !== undefined, Boolean(options.stdin)].filter(Boolean).length;
  if (sources > 1 || (!sources && !implicitStdin)) throw new CliError('Specify exactly one of --json <text>, --file <path>, or --stdin');
  if (options.input !== undefined) return parseJson(options.input, '--json input');
  if (options.file !== undefined) return readJson(resolve(options.file));
  if (!options.stdin && process.stdin.isTTY) throw new CliError('Use --file, --json <text>, or --stdin');
  let text = '';
  process.stdin.setEncoding('utf8');
  for await (const chunk of process.stdin) text += chunk;
  return parseJson(text, 'stdin');
}

const usage = `Usage: hj-team <schema|seed|preset|overlay|roles|routes|models|machine|update-project|launch|fallback|refresh|po-brief|spawn|send|ready|close|board|inbox|flush-po|report|fact|waive|human|decision|status|stop|servers|mcp> [options]\n`
  + `Preset commands: list, get <id>, validate, save, delete <id>\n`
  + `Overlay: overlay show <id> | overlay save <id> (--json <text> | --file <path> | --stdin) [--merged] [--update --expected-sha <sha>] [--expected-global-sha <sha>] | overlay remove <id> [--config-only] [--yes [--expected-plan <sha>]] (all accept --cwd <dir>)\n`
  + `Project: update-project <id> [--prune] [--dry-run] [--cwd <dir>]\n`
  + `Roles: roles [--cwd <dir>] [--json]\n`
  + `Routes: routes [--json] | routes save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Models: models save (--text <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Machine: machine show [--json] | machine detect [--write] [--json] | machine save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Launch: launch <preset> [--cwd <dir>] [--roles <ids>] [--initial-model <harness:model>] [--allow-harnesses <list>] [--allow-models <list>] [--role-models <role=harness:model[@effort],...>] [--dynamic-models | --no-dynamic-models] [--po-notify all|digest|exceptions] [--peer-delivery direct|mailbox] [--hindsight-workers off|read|full] [--with-servers] [--run <runId>] [--dry-run] [--json]\n`
  + `Fallback: fallback <roleId> [--run <runId>] [--exhausted <model|harness>] [--exhausted-harness <harness>] [--to <model[:effort]>] [--reason "<summary>"] [--dry-run] [--json]\n`
  + `Refresh: refresh <roleId> [--run <runId>] [--context "<curated brief>"] [--context-file <path>] [--to <model[:effort]>] [--force] [--reason "<why>"] [--no-resume] [--keep-tail] [--dry-run] [--json]\n`
  + `PO Brief: po-brief [--run <runId>] [--parent <addr>] [--hook plain|claude|codex|agy] [--json]\n`
  + `Spawn: spawn [--run <runId>] (--from <preset>.<role> [--id <roleId>] [--task "<task>"] | --id <roleId> --agent <route> --task "<task>") [--title "<title>"] [--read-only] [--verify] [--owns <globs>] [--dry-run] [--json]\n`
  + `Send: send <role|parent> ["<summary>" | --stdin | --file <path>] [--accept "<check>"] [--slice <S#>] [--round <n>] [--depends-on <S1,S2>] [--owns <globs>] [--strict-owns] [--tags <list>] [--verdict pass|fail] [--kind <kind>] [--defer] [--urgent] [--artifact <path>] [--run <runId>] [--from <role|parent>]\n`
  + `Ready: ready <S#> ["<route & how to verify>" | --stdin | --file <path>] [--url <url>] [--no-preview] [--verifiers <list>] [--skip-verify] [--include-vendor] [--no-gate] [--run <runId>] [--from <role>] [-- <pathspec>...]\n`
  + `Close: close <S#> "<reason>" [--run <runId>] [--from <parent>]\n`
  + `Blackboard: board [runId] [--slice <S#> [--round <n>]] [--all] [--json] | inbox [--role <id|parent>] [--pop] [--run <runId>] [--json] | flush-po [--run <runId>] [--force] [--json] | report ["<summary>" | --stdin | --file <path>] [--kind report|user-reject] [--tag <tags>] [--slice <S#>] [--run <runId>]\n`
  + `Facts & Waivers: fact add "<fact>" [--key <k>] [--scope <glob>] [--run <runId>] | fact list [--all] [--run <runId>] | fact clear <F#|key> [--run <runId>] | waive add "<pattern>" [--owner <S#>] [--reason "<why>"] [--run <runId>] | waive list [--all] [--run <runId>] | waive clear <W#|S#|pattern> [--run <runId>]\n`
  + `Decision hooks: human hook --hook plain|claude|codex|agy|cursor\n`
  + `Human: human add "<summary>" [--reason preference|scope|authority|irreversible|access] [--while-pending hold|proceed] [--proceed-with ID] [--report id[#block]] [--standalone] [--category decision|auth|secret|permission|verify|other] [--importance <0-10>] [--context "<why it matters to user>"] [--options "A: ... — ... | B: ... — ..."] [--recommend "<id — why>"] [--resume "<PO resumption packet>"] [--resume-file <path>] [--action "<what user must do>"] [--impact "<what was skipped>"] [--slice <S#>] [--url <url>] [--artifact <path>] [--run <runId>] [--from <role|parent>] | human resolve <H#> ["<note>"] [--choice <id>] [--dismiss] [--notify-parent] [--run <runId>] [--rev R] [--replace ID] [--via agent] | human list [--all] [--run <runId>] [--cards --state all|active|open|answered|done|dismissed] | human deliver claim|status|refresh|release|sent|delivered <id> [--token T] [--expected-token T] [--route R] [--recipient JSON] | human show <id> --for-agent | human mirror <run.H#>=<id> ...\n`
  + `Decision: decision log "<topic>" --importance <3-10> --decision "<chosen>" [--by po|advisor|human|<role>] [--why "<rationale>"] [--options "<alternatives>"] [--slice <S#>] [--human <H#>] [--run <runId>] | decision list [--run <runId>] [--cwd <dir>] [--all-runs] [--min-importance <n>] [--by <who>] | decision export [--run <runId>] [--json]\n`
  + `Meta / RSI: meta-audit [runId] [--no-hindsight] [--json] | meta-sweep [--cwd <dir> | --all] [--days <n>] [--limit <n>] [--save] [--no-hindsight] [--json] | meta-retro [runId] [--write] [--no-hindsight] [--json] (includes local harness usage and round lookups when available) | telemetry export [--run <runId>] [--format otlp-json] [--no-usage] | meta-ledger add "<rootCause>" [--cwd <dir>] [--target "<path>"] [--edit "<change>"] [--predicted "<delta>"] [--before "<metrics>"] [--after "<metrics>"] [--model-route "<route>"] [--verdict keep|revert|pending] [--run <runId>] | meta-ledger resolve <SIM-id> --verdict keep|revert [--before "<metrics>"] [--observed-after "<metrics>"] [--edit "<note>"] [--cwd <dir>] [--run <runId>] | meta-ledger list [--cwd <dir>] [--run <runId>] [--verdict keep|revert|pending] [--limit <n>] [--json]\n`
  + `Status / MCP: status [runId] [--all-slices] [--open] [--light] [--json] | mcp\n`;

async function main(rawArgs) {
  const leadingJson = rawArgs[0] === '--json';
  const [verb, ...rest] = leadingJson ? rawArgs.slice(1) : rawArgs;
  const [sub, ...subArgs] = rest;
  if (!verb || ['-h', '--help'].includes(verb) || (['preset', 'machine', 'overlay', 'human', 'decision', 'fact', 'waive', 'lease', 'work', 'meta-ledger', 'telemetry'].includes(verb) && ['-h', '--help'].includes(sub))) {
    process.stdout.write(usage);
    return;
  }
  const hasSub = ['preset', 'machine', 'overlay', 'human', 'decision', 'fact', 'waive', 'lease', 'work', 'meta-ledger', 'telemetry'].includes(verb) || ((verb === 'routes' || verb === 'models') && sub === 'save');
  const action = hasSub ? `${verb} ${sub}` : verb;
  const args = hasSub ? subArgs : rest;
  const options = {};
  const json = () => leadingJson || options.json || options.input !== undefined;
  const inputSpec = { file: 'value', stdin: 'flag' };
  const specs = {
    schema: {}, seed: { from: 'value' },
    'preset list': { cwd: 'value' }, 'preset get': { cwd: 'value', merged: 'flag' },
    'preset validate': inputSpec,
    'preset save': { ...inputSpec, update: 'flag', 'expected-id': 'value', 'expected-sha': 'value' },
    'preset delete': {}, 'update-project': { cwd: 'value', prune: 'flag', 'dry-run': 'flag' },
    'overlay show': { cwd: 'value' },
    'overlay save': { ...inputSpec, cwd: 'value', merged: 'flag', update: 'flag', 'expected-sha': 'value', 'expected-global-sha': 'value' },
    'overlay remove': { cwd: 'value', 'config-only': 'flag', yes: 'flag', 'expected-plan': 'value' },
    roles: { cwd: 'value' },
    routes: {}, 'routes save': { ...inputSpec, 'expected-sha': 'value' },
    'models save': { ...inputSpec, text: 'value', 'expected-sha': 'value' },
    'machine show': {}, 'machine detect': { write: 'flag' }, 'machine save': { ...inputSpec, 'expected-sha': 'value' },
    launch: { cwd: 'value', parent: 'value', 'no-parent': 'flag', 'no-pair': 'flag', 'notify-parent': 'flag', roles: 'value', task: 'value', 'with-servers': 'flag', run: 'value', 'dry-run': 'flag', 'initial-model': 'value', 'allow-harnesses': 'value', 'allow-models': 'value', 'role-models': 'value', 'dynamic-models': 'flag', 'no-dynamic-models': 'flag', 'po-notify': 'value', 'peer-delivery': 'value', 'hindsight-workers': 'value' },
    fallback: { run: 'value', 'if-quota-at': 'value', exhausted: 'value', 'exhausted-harness': 'value', to: 'value', force: 'flag', reason: 'value', 'dry-run': 'flag' },
    refresh: { run: 'value', context: 'value', 'context-file': 'value', to: 'value', force: 'flag', reason: 'value', 'no-resume': 'flag', 'keep-tail': 'flag', 'dry-run': 'flag' },
    'po-brief': { run: 'value', parent: 'value', hook: 'value' },
    spawn: { run: 'value', from: 'value', id: 'value', title: 'value', agent: 'value', task: 'value', 'read-only': 'flag', verify: 'flag', after: 'value', owns: 'value', 'dry-run': 'flag' },
    send: { ...inputSpec, kind: 'value', artifact: 'value', run: 'value', from: 'value', accept: 'value', slice: 'value', round: 'value', upstream: 'value', 'depends-on': 'value', owns: 'value', 'strict-owns': 'flag', tags: 'value', defer: 'flag', urgent: 'flag', verdict: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    ready: { ...inputSpec, url: 'value', 'no-preview': 'flag', artifact: 'value', 'next-accept': 'value', verifiers: 'value', 'skip-verify': 'flag', 'include-vendor': 'flag', 'no-gate': 'flag', run: 'value', from: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    close: { run: 'value', from: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    board: { run: 'value', slice: 'value', round: 'value', all: 'flag' },
    inbox: { run: 'value', role: 'value', pop: 'flag', from: 'value' },
    'flush-po': { run: 'value', force: 'flag', from: 'value' },
    'flush-inbox': { run: 'value', role: 'value', force: 'flag', from: 'value' },
    report: { ...inputSpec, kind: 'value', tag: 'value', tags: 'value', slice: 'value', artifact: 'value', run: 'value', from: 'value' },
    'fact add': { ...inputSpec, key: 'value', scope: 'value', run: 'value', from: 'value' },
    'fact list': { run: 'value', all: 'flag' },
    'fact clear': { run: 'value', from: 'value' },
    'waive add': { owner: 'value', slice: 'value', reason: 'value', run: 'value', from: 'value' },
    'waive list': { run: 'value', all: 'flag' },
    'waive clear': { reason: 'value', run: 'value', from: 'value' },
    'human add': { standalone: 'flag', reason: 'value', why: 'value', 'while-pending': 'value', 'proceed-with': 'value', report: 'value', category: 'value', importance: 'value', context: 'value', options: 'value', recommend: 'value', resume: 'value', 'resume-file': 'value', action: 'value', impact: 'value', slice: 'value', url: 'value', artifact: 'value', key: 'value', run: 'value', from: 'value' },
    'human deliver': { token: 'value', 'expected-token': 'value', route: 'value', recipient: 'value' },
    'human show': { 'for-agent': 'flag', 'alternate-recipient': 'flag' },
    'human mirror': {},
    'human mcp': {},
    'human hook': { hook: 'value' },
    'human resolve': { rev: 'value', replace: 'value', via: 'value', choice: 'value', dismiss: 'flag', 'notify-parent': 'flag', run: 'value', from: 'value' },
    'human list': { cards: 'flag', state: 'value', all: 'flag', 'all-runs': 'flag', cwd: 'value', run: 'value' },
    'decision log': { importance: 'value', decision: 'value', by: 'value', why: 'value', options: 'value', slice: 'value', human: 'value', force: 'flag', run: 'value', from: 'value' },
    'decision list': { run: 'value', cwd: 'value', 'all-runs': 'flag', 'min-importance': 'value', by: 'value' },
    'decision export': { run: 'value' },
    'meta-audit': { run: 'value', 'no-hindsight': 'flag' },
    'meta-sweep': { cwd: 'value', all: 'flag', days: 'value', limit: 'value', save: 'flag', 'no-hindsight': 'flag' },
    'meta-retro': { run: 'value', 'no-hindsight': 'flag', write: 'flag', ingest: 'flag' },
    'telemetry export': { run: 'value', format: 'value', 'no-usage': 'flag' },
    'meta-ledger add': { cwd: 'value', run: 'value', target: 'value', edit: 'value', predicted: 'value', before: 'value', after: 'value', 'model-route': 'value', verdict: 'value' },
    'meta-ledger resolve': { cwd: 'value', run: 'value', verdict: 'value', 'observed-before': 'value', before: 'value', 'observed-after': 'value', after: 'value', edit: 'value' },
    'meta-ledger list': { cwd: 'value', all: 'flag', run: 'value', verdict: 'value', limit: 'value' },
    tune: { run: 'value', 'po-notify': 'value', 'peer-delivery': 'value', 'hindsight-workers': 'value', 'verify-when': 'value', 'verify-stage': 'value', worktree: 'value', 'refresh-po-guide': 'flag', from: 'value' },
    'lease acquire': { run: 'value', owner: 'value', from: 'value', kind: 'value', ttl: 'value', reason: 'value', shared: 'flag' },
    'lease renew': { run: 'value', owner: 'value', from: 'value', kind: 'value', ttl: 'value', reason: 'value', shared: 'flag' },
    'lease release': { run: 'value', owner: 'value', from: 'value', kind: 'value' },
    'lease list': { run: 'value', kind: 'value' },
    'lease check': { run: 'value', owner: 'value', from: 'value' },
    'work enqueue': { run: 'value', priority: 'value', 'depends-on': 'value', owns: 'value', tags: 'value' },
    'work claim': { run: 'value', worker: 'value', from: 'value', ttl: 'value' },
    'work renew': { run: 'value', worker: 'value', from: 'value', gen: 'value', ttl: 'value' },
    'work complete': { run: 'value', worker: 'value', from: 'value', gen: 'value', force: 'flag' },
    'work list': { run: 'value' },
    broker: { socket: 'value', db: 'value', 'no-hc': 'flag', js: 'flag' },
    'broker-stats': {},
    terminals: { run: 'value' },
    status: { 'all-slices': 'flag', open: 'flag', light: 'flag' }, stop: { force: 'flag' }, servers: { run: 'value', spaces: 'value' }, mcp: {},
  };
  try {
    if (!Object.hasOwn(specs, action)) throw new CliError(`Unknown command: ${action}`);
    const jsonInput = ['overlay save', 'preset save', 'preset validate', 'routes save', 'machine save'].includes(action);
    const positional = parseOptions(args, specs[action], options, jsonInput);
    if (options.help) { process.stdout.write(usage); return; }
    const hasExternalText = Boolean(options.stdin || options.file !== undefined);
    const min = action === 'human deliver' ? 2 : ['send', 'ready'].includes(action)
      ? (hasExternalText ? 1 : 2)
      : ['report', 'fact add'].includes(action)
        ? (hasExternalText ? 0 : 1)
        : ['overlay show', 'overlay remove', 'overlay save', 'preset get', 'preset delete', 'update-project', 'launch', 'fallback', 'refresh', 'close', 'human add', 'human show', 'human mirror', 'human resolve', 'decision log', 'fact clear', 'waive add', 'waive clear', 'meta-ledger add', 'meta-ledger resolve', 'stop'].includes(action) ? 1 : 0;
    const max = ['ready', 'lease check', 'human mirror'].includes(action) ? Infinity : ['status', 'board', 'report', 'fact add', 'meta-audit', 'meta-retro', 'tune', 'broker', 'terminals', 'lease acquire', 'lease renew', 'lease release', 'work renew', 'work complete'].includes(action) ? 1 : ['send', 'close', 'human resolve', 'work enqueue'].includes(action) ? 2 : min;
    if (positional.length < min || positional.length > max) throw new CliError(`Usage: hj-team ${action}${min >= 1 ? ' <id>' : ''}${min === 2 ? ' "<summary>"' : ''} [options]`);
    const [id, summary] = positional;
    let result, output;
    switch (action) {
      case 'schema': result = PRESET_JSON_SCHEMA; break;
      case 'seed': {
        const from = resolve(options.from ?? builtinsDir);
        const presetsDir = getPresetsDir();
        const files = await jsonFiles(from, false);
        const created = [], skipped = [];
        for (const name of ['_routes.json', '_models.md', ...files]) {
          const source = join(from, name);
          const data = await readBytes(source, name.startsWith('_'));
          if (data === undefined) continue;
          const target = join(presetsDir, name);
          if (name === '_routes.json') checkedRoutes(parseJson(data, source));
          if (name.startsWith('_')) {
            await atomicWrite(target, data);
          } else {
            const raw = parseJson(data, source);
            checked(raw, `Invalid seed ${name}`);
            if (`${raw.id}.json` !== name) throw new CliError(`Seed ID must match the filename: ${name}`);
            (await atomicWrite(target, data) ? created : skipped).push(raw.id);
          }
        }
        result = { presetsDir, created, skipped };
        output = `${created.length} seeded, ${skipped.length} already present`;
        break;
      }
      case 'preset list': {
        const presetsDir = getPresetsDir();
        const projectRoot = await getRoot(options.cwd);
        const routesErrors = [];
        const { reviewed, routes, routesSha } = await loadRoutes().catch(error => {
          routesErrors.push(listError('_routes', routesPath(), error));
          return { reviewed: null, routes: {}, routesSha: null };
        });
        const { presets, errors } = await presetViews(projectRoot, routes);
        result = { presetsDir, projectRoot, routesReviewed: reviewed, routes, routesSha, presets, errors: [...routesErrors, ...errors] };
        if (!json()) for (const error of result.errors) process.stderr.write(`${error.path}: ${error.message}\n`);
        output = presets.map(({ id, name, overlay: { state, summary } }) => `${id}\t${name}${state === 'config' ? ` (overlay: ${summary.count} changes)` : state === 'docs' ? ' (overlay)' : state === 'broken' ? ' (overlay: broken)' : ''}`).join('\n');
        break;
      }
      case 'preset get': {
        const view = await getPreset(id, options.merged ? await getRoot(options.cwd) : '', options.merged === true);
        result = options.merged ? resolveRoutes(view.preset, (await loadRoutes()).routes) : view.globalPreset;
        break;
      }
      case 'overlay show':
        result = await showOverlay(id, await getRoot(options.cwd));
        break;
      case 'overlay save':
        result = await saveOverlay(id, await getRoot(options.cwd), await presetInput(options, false), options);
        output = result.written ? `Saved project override: ${result.path}` : 'No project changes to save';
        break;
      case 'overlay remove':
        result = await removeOverlay(id, await getRoot(options.cwd), options);
        output = result.dryRun ? [...result.entries.map(e => e.path), `Dry run: pass --yes to remove ${result.fileCount} files from ${result.dir}`].join('\n')
          : `Removed ${result.removed.length} entries from ${result.dir}`;
        break;
      case 'preset validate':
      case 'preset save': {
        const raw = await presetInput(options, action === 'preset validate');
        const { routes } = await loadRoutes();
        checked(raw, 'Invalid preset', routes);
        if (action === 'preset save') {
          const expectedId = options['expected-id'];
          const expectedSha = options['expected-sha'];
          if (!options.update && (expectedId !== undefined || expectedSha !== undefined)) {
            throw new CliError('--expected-id and --expected-sha require --update');
          }
          if (expectedId !== undefined && raw.id !== expectedId) {
            throw new CliError(`Conflict: expected preset ID ${expectedId}, got ${raw.id}`);
          }
          const path = presetPath(raw.id);
          // The CLI owns the global version: an update that changes the content bumps the stored version.
          const stored = options.update ? await readJson(path, true).catch(() => undefined) : undefined;
          const { version: _input, ...body } = raw;
          let version = raw.version;
          if (isObject(stored)) {
            const { version: was, ...before } = stored;
            const same = isDeepStrictEqual(applyDefaults(PRESET_JSON_SCHEMA, before), applyDefaults(PRESET_JSON_SCHEMA, body));
            version = same ? positiveInt(was) ?? undefined : globalVersionOf(stored) + 1;
          }
          const next = version === undefined ? body : { schemaVersion: body.schemaVersion, id: body.id, version, ...body };
          if (!await atomicWrite(path, pretty(next), { replace: options.update, expectedSha })) {
            throw new CliError(`Preset ${raw.id} already exists; pass --update to overwrite it`);
          }
          result = { id: raw.id, path, version: globalVersionOf(next) };
          output = `Saved ${raw.id}: ${path}`;
        } else {
          result = { valid: true, id: raw.id };
          output = `Valid preset: ${raw.id}`;
        }
        break;
      }
      case 'roles': {
        const projectRoot = await getRoot(options.cwd).catch(() => '');
        const allRoles = await listAllPresetRoles({ projectRoot });
        result = { presetsDir: getPresetsDir(), projectRoot: projectRoot || null, roles: allRoles };
        output = allRoles.map(r => `${r.ref}\t${r.title}\t${[r.verify ? 'verify' : null, r.readOnly ? 'read-only' : 'writable', r.route].filter(Boolean).join(' · ')}`).join('\n');
        break;
      }
      case 'routes': {
        const [{ reviewed, models, routes, routesSha }, syncedModels] = await Promise.all([readRouteTable(), loadSyncedModels()]);
        const modelsFile = modelsPath();
        const modelsBytes = await readBytes(modelsFile, true);
        const { presets } = await presetViews('', routes, false);
        const usage = Object.create(null);
        for (const name of Object.keys(routes)) usage[name] = [];
        const literalRoles = [];
        for (const { id, preset } of presets) for (const role of preset.roles) {
          const reference = `${id}.${role.id}`;
          if (role.route) (usage[role.route] ??= []).push(reference);
          else literalRoles.push(reference);
        }
        result = {
          routesPath: routesPath(), reviewed, ...(models ? { models } : {}), syncedModels, routes, routesSha,
          modelsPath: modelsFile,
          modelsText: modelsBytes ? modelsBytes.toString('utf8') : '',
          modelsSha: modelsBytes ? sha256(modelsBytes) : null,
          usage, literalRoles,
        };
        break;
      }
      case 'routes save': {
        const table = checkedRoutes(await presetInput(options, false), { syncedModels: await loadSyncedModels() });
        const path = routesPath();
        const data = pretty(table);
        await atomicWrite(path, data, { replace: true, expectedSha: options['expected-sha'] });
        result = {
          routesPath: path, reviewed: table.reviewed,
          ...(table.models ? { models: table.models } : {}),
          routes: table.routes, routesSha: sha256(data),
        };
        output = `Saved route table: ${path}`;
        break;
      }
      case 'models save': {
        const sources = [options.text !== undefined, options.file !== undefined, options.stdin === true].filter(Boolean).length;
        if (sources !== 1) throw new CliError('Provide exactly one of --text, --file, or --stdin');
        const text = options.text !== undefined ? options.text
          : options.file !== undefined ? await readFile(options.file, 'utf8')
            : await new Promise((resolvePromise, reject) => {
              const chunks = [];
              process.stdin.on('data', chunk => chunks.push(chunk));
              process.stdin.once('end', () => resolvePromise(Buffer.concat(chunks).toString('utf8')));
              process.stdin.once('error', reject);
            });
        const path = modelsPath();
        const data = text.endsWith('\n') || !text.length ? text : `${text}\n`;
        await atomicWrite(path, data, { replace: true, expectedSha: options['expected-sha'] });
        result = { modelsPath: path, modelsSha: sha256(data) };
        output = `Saved model profiles: ${path}`;
        break;
      }
      case 'machine show': {
        result = await inspectMachine({ detect: false });
        output = [
          `Machine config: ${result.path} (${result.exists ? 'present' : 'not saved'})`,
          ...result.executables.map(row => `${row.name}\t${row.ok ? row.resolved : 'MISSING'}\t(${row.source})`),
        ].join('\n');
        break;
      }
      case 'machine detect': {
        result = await inspectMachine({ detect: true, write: Boolean(options.write) });
        output = [
          `${options.write ? 'Saved' : 'Detected'} machine config: ${result.path}`,
          ...result.executables.map(row => `${row.name}\t${row.ok ? row.resolved : 'MISSING'}\t(${row.source})`),
        ].join('\n');
        break;
      }
      case 'machine save': {
        result = await saveMachineConfig(await presetInput(options, false), { expectedSha: options['expected-sha'] });
        output = `Saved machine config: ${result.path}`;
        break;
      }
      case 'preset delete':
        assertPresetId(id);
        await unlink(presetPath(id)).catch(error => {
          if (error.code === 'ENOENT') throw new CliError(`Preset not found: ${id}`);
          throw error;
        });
        result = { id, path: presetPath(id) };
        output = `Deleted ${id}`;
        break;
      case 'update-project': {
        result = await updateProject(id, await getRoot(options.cwd), options);
        const { changed, previousVersion, version, previousBaseVersion, baseVersion, globalVersion, stale, pruned, orphanDocs } = result;
        const v = (base, revision) => `v${base ?? '-'}.${revision ?? '-'}`;
        const staleRows = [...stale.roles.map(row => `role ${row}`), ...stale.servers.map(row => `server ${row}`)];
        output = [
          `${result.dryRun ? 'Dry run: ' : ''}${result.overlayDir}: ${changed
            ? `${v(previousBaseVersion, previousVersion)} → ${v(globalVersion, version)}`
            : baseVersion === null ? 'no preset.json, nothing to sync' : `up to date (${v(globalVersion, version)})`}`,
          ...(staleRows.length ? [`Stale overrides not in global v${globalVersion}: ${staleRows.join(', ')}${pruned ? ' (removed)' : ' (pass --prune to remove)'}`] : []),
          ...(orphanDocs.length ? [`Role docs with no role (kept): ${orphanDocs.join(', ')}`] : []),
        ].join('\n');
        break;
      }
      case 'launch':
        if (options.parent !== undefined && options['no-parent']) throw new CliError('Choose --parent or --no-parent');
        if (options.parent === '') throw new CliError('Parent address must not be empty');
        result = await launch(id, options);
        if (!options['dry-run']) {
          if (result.roles.length && result.roles.every(role => !role.sent)) process.exitCode = 1;
          output = [
            `Run ${result.runId}: ${result.presetId}`,
            ...result.servers.map(server => `${server.name}\t${server.address ?? '-'}\t${server.reason ?? (server.ready ? server.urls.join(', ') || 'listening' : 'not ready')}`),
            ...result.roles.map(role => `${role.name}\t${role.address ?? '-'}\t${role.reason ?? 'sent'}`),
            ...(result.poGuide ? [`PO guide: ${result.poGuide}`] : []),
            ...(result.next ? [result.next] : []),
          ].join('\n');
        }
        break;
      case 'fallback':
        result = await fallbackRole(id, options);
        if (result.skipped) { output = result.skipped; break; }
        if (!options['dry-run']) {
          if (!result.sent) process.exitCode = 1;
          output = [
            `Fallback ${result.roleId} (${result.runId}): ${formatIdentityLabel(result.from)} -> ${formatIdentityLabel(result.to)} (${result.address ?? '-'})`,
            ...(result.resumedSlices?.length ? [`Resumed slices: ${result.resumedSlices.join(', ')}`] : []),
            ...(result.pendingReviews?.length ? [`Pending reviews: ${result.pendingReviews.join(', ')}`] : []),
            ...(result.reason ? [`Reason: ${result.reason}`] : []),
          ].join('\n');
        }
        break;
      case 'refresh':
        result = await refreshRole(id, options);
        if (!options['dry-run']) {
          if (!result.sent) process.exitCode = 1;
          output = [
            `Refreshed ${result.roleId} (${result.runId}): ${formatIdentityLabel(result.from) === formatIdentityLabel(result.to) ? formatIdentityLabel(result.to) : `${formatIdentityLabel(result.from)} -> ${formatIdentityLabel(result.to)}`} (${result.address ?? '-'})`,
            ...(result.curatedContext ? [`Curated context injected${result.contextFile ? ` (${result.contextFile})` : ''}`] : []),
            ...(result.resumedSlices?.length ? [`Resumed slices: ${result.resumedSlices.join(', ')}`] : []),
            ...(result.pendingReviews?.length ? [`Pending reviews: ${result.pendingReviews.join(', ')}`] : []),
            ...(result.reason ? [`Reason: ${result.reason}`] : []),
          ].join('\n');
        }
        break;
      case 'po-brief': {
        result = await poBrief(options);
        if (result.hook === 'claude' || result.hook === 'codex') {
          output = result.active && result.brief
            ? JSON.stringify({ hookSpecificOutput: { hookEventName: 'SessionStart', additionalContext: result.brief } })
            : '';
        } else if (result.hook === 'agy') {
          output = result.active && result.brief && !result.skipped
            ? JSON.stringify({ injectSteps: [{ systemMessage: { systemMessage: result.brief } }] })
            : '{}';
        } else {
          output = result.active ? result.brief : '';
        }
        break;
      }
      case 'spawn':
        result = await spawnRole(options);
        if (!options['dry-run']) {
          if (!result.role.sent) process.exitCode = 1;
          output = [
            `${result.role.name}\t${result.role.address ?? '-'}\t${result.role.reason ?? 'sent'}`,
            ...(result.next ? [result.next] : []),
          ].join('\n');
        }
        break;
      case 'send':
        result = await send(id, hasExternalText ? undefined : summary, options);
        output = [
          result.waitingDeps
            ? `Waiting ${result.slice} for ${id} (depends on ${result.unmetDeps.join(', ')})`
            : result.queued
              ? `Queued ${result.slice} for ${id} (behind ${result.queuedBehind})`
              : result.queuedInMailbox
                ? `Queued in ${id}'s peer mailbox (no mid-turn Steering interrupt)`
                : result.queuedInPoInbox
                  ? `Queued in PO coalesced inbox (no PTY interrupt)`
                  : result.sent ? `Sent${result.slice ? ` ${result.slice}` : ''} to ${id} (${result.address})` : 'Recorded (no live agent parent)',
          ...(result.settled ? [`Settled ${result.slice}: ${result.settled}`] : []),
          ...(result.next ? [result.next] : []),
        ].join('\n');
        break;
      case 'ready': {
        const readyPathspecs = hasExternalText ? positional.slice(1) : positional.slice(2);
        result = await ready(id, hasExternalText ? undefined : summary, readyPathspecs, options);
        const targets = result.verifiers.map(v => v.id).join(', ')
          || (result.spawnedSlices?.map(s => `${s.slice}→${s.owner}`).join(', '))
          || 'parent';
        const metaParts = [
          result.url ? `preview: ${result.url}` : null,
          result.stat ? `diff: ${result.stat}${result.large ? ', large' : ''}` : null,
          result.artifact ? `artifact: ${result.artifact}` : null,
          result.skippedVerifiers?.length ? `skipped: ${result.skippedVerifiers.map(s => s.id).join(', ')}` : null,
          result.waivedBy?.length ? `waived: ${result.waivedBy.join('; ')}` : null,
        ].filter(Boolean).join(', ') || 'preview: none';
        output = [
          `Ready ${result.slice} r${result.round} -> ${targets} (${metaParts})`,
          ...(result.inboxMessages?.length
            ? [`Mailbox (${result.inboxMessages.length}): ${result.inboxMessages.map(m => `[${m.from}${m.slice ? `/${m.slice}` : ''}] ${oneLine(m.summary)}`).join(' | ')}`]
            : []),
          ...(result.nextSlice
            ? [
              `Next: ${result.nextSlice.slice} — ${result.nextSlice.summary} | accept: ${result.nextSlice.accept}`,
              `When done: hj-team ready ${result.nextSlice.slice} "<summary>" --run ${result.runId}`,
            ]
            : ['No queued slices. Wait for feedback or next slice from parent.']),
        ].join('\n');
        break;
      }
      case 'close':
        result = await closeSlice(id, summary, options);
        output = `Closed ${result.slice} (${result.runId}): ${result.summary}`;
        break;
      case 'board': {
        result = await boardCommand(id, options);
        if (result.round !== undefined) {
          const render = (v, label) => `${label} ${v.from} [${v.verdict}]${v.artifact ? ` [artifact: ${v.artifact}]` : ''}:\n${v.summary ?? ''}`;
          output = [
            `${result.slice} r${result.round} (${result.settled ? 'settled' : 'pending'})`,
            ...Object.values(result.verdicts).map(v => render(v, 'verdict')),
            ...result.late.map(v => render(v, 'late')),
          ].join('\n');
        } else if (result.slice) {
          const s = result.slice;
          output = [
            `${s.id} (${s.phase}, owner: ${s.owner}${s.dependsOn?.length ? `, deps: ${s.dependsOn.join(',')}` : ''}${s.owns?.length ? `, owns: ${s.owns.join(',')}` : ''})`,
            `summary: ${s.summary}`,
            `accept: ${s.accept}`,
            ...Object.entries(s.verdicts ?? {}).map(([by, v]) => `verdict ${by} [${v.verdict}]: ${oneLine(v.summary)}`),
          ].join('\n');
        } else {
          output = [
            `Board #${result.runId} (${result.presetId ?? 'team'} · ${result.mode} · ${result.eventCount} events · poNotify=${result.poNotify} · peer=${result.peerDelivery})`,
            `slices: ${result.openSliceCount} open, ${result.doneSliceCount} done, ${result.closedSliceCount} closed`,
            ...result.slices.map(s => `  ${formatSliceLine(s)}`),
            ...(result.facts.length ? [`facts (${result.facts.length}): ${result.facts.map(f => `${f.id}${f.key ? `[${f.key}]` : ''}: ${oneLine(f.summary)}`).join(' | ')}`] : []),
            ...(result.waivers.length ? [`waivers (${result.waivers.length}): ${result.waivers.map(w => `${w.id}(${w.ownerSlice ?? 'run'}): ${w.pattern}`).join(' | ')}`] : []),
            ...(result.poInbox.items.length ? [`po-inbox: ${result.poInbox.items.length} coalesced (${result.poInbox.rawCount} raw) → hj-team inbox --pop --run ${result.runId}`] : []),
          ].join('\n');
        }
        break;
      }
      case 'inbox': {
        result = await inboxCommand(options);
        output = result.role === 'parent'
          ? (result.digest || 'PO inbox is empty')
          : result.items.length
            ? result.items.map(m => `[${m.from}${m.slice ? ` ${m.slice}` : ''} ${m.kind}] ${oneLine(m.summary)}`).join('\n')
            : `${result.role} mailbox is empty`;
        break;
      }
      case 'flush-po': {
        result = await flushPoCommand(options);
        output = result.flushed
          ? `Flushed PO digest (${result.items?.length ?? 0} coalesced from ${result.rawCount ?? 0} raw) → ${result.address}`
          : (result.skippedReason ?? 'PO inbox is empty');
        break;
      }
      case 'flush-inbox': {
        result = await flushInboxCommand(options);
        output = result.flushed
          ? `Flushed ${result.role} mailbox (${result.count} msg(s)) → ${result.address}`
          : (result.skippedReason ?? `${result.role ?? 'worker'} mailbox is empty`);
        break;
      }
      case 'report':
        result = await reportProgress(hasExternalText ? undefined : id, options);
        output = `Reported ${result.from}${result.slice ? ` (${result.slice})` : ''} on #${result.runId} (0 interrupts)`;
        break;
      case 'fact add':
        result = await factAdd(hasExternalText ? undefined : id, options);
        output = `Recorded ${result.factId} (${result.runId}): ${result.summary}`;
        break;
      case 'fact list':
        result = await factList(options);
        output = result.items.length
          ? result.items.map(f => `${f.id}\t${f.key ?? '-'}\t${f.scope ?? '-'}\t${f.summary}`).join('\n')
          : 'No active run facts';
        break;
      case 'fact clear':
        result = await factClear(id, options);
        output = `Cleared fact ${result.cleared} (${result.runId})`;
        break;
      case 'waive add':
        result = await waiveAdd(id, options);
        output = `Added waiver ${result.waiverId} (${result.runId}, owner: ${result.ownerSlice ?? 'run'}): ${result.pattern}`;
        break;
      case 'waive list':
        result = await waiveList(options);
        output = result.items.length
          ? result.items.map(w => `${w.id}\t${w.ownerSlice ?? '-'}\t${w.pattern}\t${w.reason}`).join('\n')
          : 'No active gate waivers';
        break;
      case 'waive clear':
        result = await waiveClear(id, options);
        output = `Cleared waiver ${result.cleared} (${result.runId})`;
        break;
      case 'decision export':
        result = await decisionExport(options);
        output = result.markdown;
        break;
      case 'meta-audit': {
        result = await metaAuditCommand(id, options);
        const runMetaForLedger = await readJson(join(runPath(result.runId), 'meta.json'), true).catch(() => null);
        const ledger = await readSimLedger({ projectRoot: runMetaForLedger?.projectRoot ?? null, runId: result.runId }).catch(() => null);
        if (ledger?.total > 0) {
          const counts = { keep: 0, revert: 0, pending: 0 };
          for (const e of ledger.entries) counts[e.verdict] = (counts[e.verdict] ?? 0) + 1;
          result.simLedger = { path: ledger.path, total: ledger.total, counts };
        }
        output = [
          `Meta-Audit #${result.runId} (${result.presetId ?? 'team'}): score ${result.score}/100 (${result.grade}) · ${result.eventCount} events`,
          `PO: ${result.metrics.poToParentCount} msgs, median gap ${result.metrics.poMedianGapSec ?? '-'}s (${result.metrics.poBurst30Pct}% <=30s)`,
          `Chatter: peer ${result.metrics.peerChatCount} (${result.metrics.peerChatPct}%) · collision ${result.metrics.collisionChatCount} (${result.metrics.collisionPct}%) · ack ${result.metrics.ackChatCount} (${result.metrics.ackPct ?? 0}%)`,
          ...result.metrics.verifiers.map(v => `Verifier ${v.role}: ${formatVerifierMetrics(v)}`),
          ...(result.simLedger ? [`SIM Ledger: ${result.simLedger.total} entry(s) (keep=${result.simLedger.counts.keep}, revert=${result.simLedger.counts.revert}, pending=${result.simLedger.counts.pending}) · ${result.simLedger.path}`] : []),
          ...result.findings.map(f => `[${f.severity.toUpperCase()}] ${f.id}: ${f.metric}\n  → ${f.fix}`),
          ...(result.hindsight?.findings?.length
            ? ['Hindsight:', ...result.hindsight.findings.map(f => `  [${f.severity.toUpperCase()}] ${f.id}: ${f.metric}\n    → ${f.fix}`)]
            : []),
        ].join('\n');
        break;
      }
      case 'meta-sweep':
        result = await metaSweepCommand(options);
        output = formatMetaSweepText(result);
        break;
      case 'meta-retro':
        result = await metaRetroCommand(id, options);
        output = [
          result.markdown,
          ...(result.retroPath ? ['', `Saved: ${result.retroPath}`] : []),
        ].join('\n');
        break;
      case 'telemetry export': {
        const fmt = options.format ?? 'otlp-json';
        if (fmt !== 'otlp-json') throw new CliError(`Unsupported telemetry export format: ${fmt} (expected otlp-json)`);
        const targetRun = await resolveBoardRunId(id, options);
        const targetDir = runPath(targetRun);
        result = await exportRunOtlpJson(targetDir, {
          runId: targetRun,
          includeUsage: !options['no-usage'],
        });
        output = `${JSON.stringify(result, null, 2)}\n`;
        break;
      }
      case 'meta-ledger add':
      case 'meta-ledger resolve':
      case 'meta-ledger list':
        result = await metaLedgerCommand(sub, id, options);
        output = sub === 'add'
          ? `Logged ${result.entry.id} [${result.entry.verdict}]: ${result.entry.rootCause} (${result.path})`
          : sub === 'resolve'
            ? `Resolved ${result.entry.id} -> [${result.entry.verdict}]: ${result.entry.rootCause}${result.entry.observedAfter ? ` → ${result.entry.observedAfter}` : ''} (${result.path})`
            : (result.entries.length
              ? result.entries.map(e => `${e.id}\t${e.ts}\t[${e.verdict}]${e.runId ? `\t#${e.runId}` : ''}\t${e.rootCause}${e.observedAfter ? ` → ${e.observedAfter}` : ''}`).join('\n')
              : `No SIM ledger entries (${result.path})`);
        break;
      case 'tune':
        result = await tuneRun(id, options);
        output = `Tuned #${result.runId}: poNotify=${result.meta.poNotify}, peerDelivery=${result.meta.peerDelivery}, hindsightWorkers=${result.meta.hindsightWorkers}${result.presetUpdated ? ' (preset updated)' : ''}${result.poGuideRefreshed ? ' (PO.md refreshed)' : ''}`;
        break;
      case 'lease acquire':
      case 'lease renew':
      case 'lease release':
      case 'lease list':
      case 'lease check':
        result = await leaseCommand(sub, positional, options);
        output = JSON.stringify(result);
        break;
      case 'work enqueue':
      case 'work claim':
      case 'work renew':
      case 'work complete':
      case 'work list':
        result = await workCommand(sub, positional, options);
        output = JSON.stringify(result);
        break;
      case 'broker-stats': {
        result = await brokerRpcOrThrow('ping', {}, 500);
        output = JSON.stringify(result, null, 2);
        break;
      }
      case 'terminals': {
        const rid = id ?? options.run;
        const terms = await listTerminals(rid);
        result = { source: 'hc', terminals: terms, count: terms.length };
        output = JSON.stringify(result);
        break;
      }
      case 'broker': {
        if (id === 'status') {
          const res = await brokerRpcFast('ping', {}, 500);
          if (!res) throw new CliError('Local UDS broker is not running');
          result = res;
          output = JSON.stringify(res, null, 2);
          break;
        }
        const rustDaemon = join(homedir(), '.local/bin/hj-teamd');
        if (!options.js && existsSync(rustDaemon)) {
          const dArgs = [];
          if (options.socket) dArgs.push('--socket', options.socket);
          if (options.db) dArgs.push('--db', options.db);
          if (options['no-hc']) dArgs.push('--no-hc');
          const child = spawn(rustDaemon, dArgs, { stdio: 'inherit' });
          await new Promise(res => child.once('exit', code => { process.exitCode = code ?? 0; res(); }));
          return;
        }
        const { TeamBrokerServer, DEFAULT_SOCKET_PATH, DEFAULT_DB_PATH } = await import('./broker.mjs');
        const srv = new TeamBrokerServer({
          socketPath: options.socket ?? DEFAULT_SOCKET_PATH,
          dbPath: options.db ?? DEFAULT_DB_PATH,
          watchHcEvents: !options['no-hc'],
        });
        const info = await srv.start();
        process.stdout.write(`${JSON.stringify({ status: 'listening', ...info })}\n`);
        await new Promise(resolveStop => {
          const stopNow = async () => { await srv.stop(); resolveStop(); };
          process.once('SIGINT', stopNow);
          process.once('SIGTERM', stopNow);
        });
        return;
      }
      case 'mcp': {
        const { runMcpServer } = await import('./hj-team-mcp.mjs');
        await runMcpServer();
        return;
      }
      case 'human hook': {
        const { humanHook } = await import('./lib/human-hook.mjs');
        process.stdout.write(await humanHook(options.hook));
        return;
      }
      case 'human mcp':
        result = await teamHuman(await presetInput(options, true));
        break;
      case 'human deliver':
        result = await humanDeliver(id, summary, options);
        if (id !== 'status') output = id === 'claim' ? result.token : '';
        break;
      case 'human show':
        result = output = await humanShow(id, options);
        break;
      case 'human mirror':
        result = await humanMirror(positional);
        break;
      case 'human add':
        result = await humanAdd(id, options);
        output = `Queued ${result.id} [${result.category}] (${result.runId}): ${result.summary}`;
        break;
      case 'human resolve':
        result = await humanResolve(id, summary, options);
        output = `${result.item.dismissed ? 'Dismissed' : 'Resolved'} ${result.item.id} (${result.runId}): ${result.item.summary}`;
        break;
      case 'human list':
        result = await humanList(options);
        if (options.cards) break;
        output = result.items.length
          ? result.items.map(i => `${i.id}\t[${i.category}${i.importance != null ? ` ${i.importance}/10` : ''}]\t${i.resolved ? (i.dismissed ? 'dismissed' : 'resolved') : 'open'}\t${i.from ?? '-'}\t${i.summary}`).join('\n')
          : 'No human action items';
        break;
      case 'decision log':
        result = await decisionLog(id, options);
        output = result.logged
          ? `Logged ${result.id} [imp ${result.importance}/10 · ${result.decidedBy}] (${result.runId}): ${result.summary} → ${result.decision} (${result.logPath})`
          : `Skipped (${result.runId}): ${result.reason}`;
        break;
      case 'decision list':
        result = await decisionList(options);
        output = result.items.length
          ? [
            ...result.items.map(d => `${result.multiRun ? `${d.runId}\t` : ''}${d.id}\t[${d.importance ?? '-'}/10 · ${d.decidedBy} · ${d.status}]\t${d.slice ?? '-'}\t${d.summary} → ${d.decision ?? '(pending)'}`),
            ...(result.logPath ? [`Log: ${result.logPath}`] : []),
          ].join('\n')
          : 'No logged decisions (importance >= 3)';
        break;
      case 'status': {
        result = await status(id, { light: Boolean(options.light), openOnly: Boolean(options.open) });
        const caller = process.env.HC_TERMINAL_ID;
        const lines = [];
        for (const run of result) {
          for (const role of run.roles) {
            const event = role.latestEvent;
            const last = role.last ?? (event ? `${event.kind} → ${event.to}: ${oneLine(event.summary)}` : '');
            const meterParts = [
              role.contextPct != null ? `${role.contextPct}%` : null,
              Number.isInteger(role.turn) ? `${role.turn}t` : null,
            ].filter(Boolean);
            const meter = meterParts.length ? `${meterParts.join(' ')}${role.contextHeavy ? '!' : ''}` : '';
            const roleState = typeof role.status === 'string' ? role.status : (role.status?.state ?? role.state);
            lines.push(`${run.runId}/${role.id}\t${role.address}\t${roleState}${meter ? `\t${meter}` : ''}${last ? `\t${last}` : ''}`);
          }
          if (run.slices.length) {
            const openSlices = run.slices.filter(s => s.phase !== 'done');
            const closedCount = run.slices.filter(s => s.outcome === 'closed').length;
            const doneCount = run.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length;
            if (options['all-slices']) {
              lines.push(`slices (${run.runId}): ${run.slices.map(formatSliceLine).join(' | ')}`);
            } else {
              const doneBits = [doneCount ? `${doneCount} done` : null, closedCount ? `${closedCount} closed` : null].filter(Boolean).join(', ');
              if (openSlices.length) {
                lines.push(`slices (${run.runId}): ${openSlices.map(formatSliceLine).join(' | ')}${doneBits ? ` (${doneBits}; --all-slices)` : ''}`);
              } else {
                lines.push(`slices (${run.runId}): ${doneBits} (--all-slices)`);
              }
            }
            const openAttention = openSlices.filter(s => ['fixing', 'needs-human', 'awaiting-po'].includes(s.phase));
            if (openAttention.length) {
              lines.push(`open (${run.runId}): ${openAttention.map(s => `${s.id} ${s.phase} (${s.owner})`).join(' · ')} → hj-team close <S#> "<reason>" --run ${run.runId}`);
            }
          }
          if (run.humanItems?.length) {
            lines.push(`human (${run.runId}): ${run.humanItems.map(h => `${h.id} [${h.category}${h.importance != null ? ` ${h.importance}/10` : ''}] ${oneLine(h.summary)}`).join(' | ')} (prune: hj-team human resolve <H#> --dismiss --run ${run.runId})`);
          }
          if (run.facts?.length) {
            lines.push(`facts (${run.runId}): ${run.facts.map(f => `${f.id}${f.key ? `[${f.key}]` : ''}: ${oneLine(f.summary)}`).join(' | ')}`);
          }
          if (run.waivers?.length) {
            lines.push(`waivers (${run.runId}): ${run.waivers.map(w => `${w.id}(${w.ownerSlice ?? 'run'}): ${w.pattern}`).join(' | ')}`);
          }
          if (run.poInboxCount > 0) {
            lines.push(`inbox (${run.runId}): ${run.poInboxCount} coalesced item(s) → hj-team inbox --pop --run ${run.runId}`);
          }
          if (run.decisionCount > 0 && run.decisionsLog) {
            lines.push(`decisions (${run.runId}): ${run.decisionCount} logged (${formatDecisionTierSummary(run.roles)}) → ${run.decisionsLog}`);
          }
          const heavyRoles = run.roles.filter(r => r.contextHeavy);
          if (heavyRoles.length) {
            const summaryList = heavyRoles.map(r => `${r.id} (${[r.contextPct != null ? `${r.contextPct}%` : null, Number.isInteger(r.turn) ? `${r.turn}t` : null].filter(Boolean).join(', ')})`).join(' · ');
            lines.push(`context (${run.runId}): ${summaryList} → hj-team refresh <role> --run ${run.runId} --context "<brief>" --json`);
          }
          if (caller && run.parent === caller) {
            const writer = run.workflow?.sliceRole ?? run.roles.find(r => !r.readOnly && !r.adhoc)?.id ?? run.roles.find(r => !r.readOnly)?.id ?? '<role>';
            const head = run.workflow?.head;
            if (run.workflow?.lines.length) lines.push(`workflow (${run.runId}): ${run.workflow.lines.join(' | ')}`);
            if (run.scalableRoles.length) {
              lines.push(`scale-out (${run.runId}): ${run.scalableRoles.map(s => `${s.role}${s.pairedRoles?.length ? ` (+${s.pairedRoles.join('+')} 1:1)` : ''} (${s.live.length}/${MAX_ROLE_INSTANCES} -> ${s.nextPair ? s.nextPair.join(' + ') : s.next}) · ${s.command}`).join('; ')}`);
            }
            if (run.availableRoles.length) {
              lines.push(`available (${run.runId}): ${run.availableRoles.map(r => `${r.id} (${formatRoleHint(r)}${r.busyElsewhere ? ' · QA busy' : ''})`).join('; ')}`);
            }
            const crossRoles = (run.otherPresetRoles ?? []).filter(r => !r.idConflict);
            if (crossRoles.length) {
              if (crossRoles.length <= 4) {
                lines.push(`other presets (${run.runId}): ${crossRoles.map(r => `${r.ref}${r.verify ? '*' : ''}`).join(', ')} → hj-team spawn --run ${run.runId} --from <preset>.<role> --json`);
              } else {
                const presetNames = [...new Set(crossRoles.map(r => r.presetId))];
                lines.push(`other presets (${run.runId}): ${crossRoles.length} roles in ${presetNames.join(', ')} → hj-team roles | spawn --from <preset>.<role>`);
              }
            }
            lines.push(`PO dispatch (${run.runId}): ${head ? `New work -> hj-team send ${head} "<req>" --accept "<check>" --run ${run.runId}, then ${writer} (--upstream S<n>)` : `hj-team send ${writer} "<goal>" --accept "<check>" --run ${run.runId}`} · guide: ${join(runPath(run.runId), 'PO.md')} · hj-team po-brief`);
            const reporters = run.roles.filter(r => r.report).map(r => r.id);
            if (reporters.length) lines.push(`PO reports (${run.runId}): ${reportRule(reporters, run.runId)}`);
            const quotaHit = [...run.roles.filter(r => r.quotaExhausted), ...(run.exitedQuotaRoles ?? [])];
            if (quotaHit.length) {
              lines.push(`PO fallback (${run.runId}): ${quotaHit.map(r => `${r.id} hit quota (${r.quotaDetail}) -> ${r.fallbackCommand}`).join(' | ')}`);
            }
          }
        }
        output = lines.join('\n');
        break;
      }
      case 'stop':
        result = await stop(id, options);
        output = result.stopped.length ? `Stopped ${result.stopped.join(', ')}` : 'No live terminals';
        break;
      case 'servers': {
        if (options.run !== undefined) assertRunId(options.run);
        const spaces = options.spaces === undefined ? [] : parseJson(options.spaces, '--spaces');
        if (!Array.isArray(spaces) || spaces.some(space => typeof space !== 'string' || !space.startsWith('/'))) {
          throw new CliError('--spaces must be a JSON array of absolute folder paths');
        }
        const meta = options.run ? await readJson(join(runPath(options.run), 'meta.json'), true) : null;
        result = await scanServers(await listTerminals(), { runId: options.run, projectRoot: meta?.projectRoot, spaces });
        output = [
          ...Object.entries(result.byTerminal).flatMap(([address, rows]) => rows.map(row => `${address}\t${row.url}\t${row.comm}`)),
          ...result.detached.map(row => `detached\t${row.url}\t${row.cwd}`),
        ].join('\n');
        break;
      }
    }
    process.stdout.write(json() || output === undefined ? pretty(result) : output ? `${output}\n` : '');
  } catch (error) {
    process.exitCode = 1;
    const message = oneLine(messageOf(error));
    const issues = error.issues ?? [];
    if (json()) process.stdout.write(pretty({ error: { message, issues } }));
    else process.stderr.write([message, ...issues.map(issue => `${issue.path || '(root)'}: ${issue.message}`)].join('\n') + '\n');
  }
}

const isCliEntry = (() => {
  if (import.meta.main !== undefined) return import.meta.main;
  if (!process.argv[1]) return false;
  try { return fileURLToPath(import.meta.url) === realpathSync(process.argv[1]); } catch { return false; }
})();
if (isCliEntry) {
  await main(process.argv.slice(2));
}
