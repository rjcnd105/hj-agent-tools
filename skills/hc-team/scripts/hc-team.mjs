#!/usr/bin/env node
import { execFile, execFileSync, spawn } from 'node:child_process';
import { createHash, randomBytes, randomInt } from 'node:crypto';
import { accessSync, constants, createReadStream, existsSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { appendFile, copyFile, cp, link, lstat, mkdir, open, readFile, readdir, readlink, realpath, rename, rm, rmdir, stat, statfs, unlink, utimes, writeFile } from 'node:fs/promises';
import { createConnection, createServer as createNetServer } from 'node:net';
import { homedir, tmpdir, userInfo } from 'node:os';
import { basename, delimiter, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual, promisify } from 'node:util';
import { inFolder, scanServers } from './servers.mjs';
import {
  EFFORT_ORDER,
  buildCommandFromModel,
  buildModelCatalog,
  clampEffort,
  extractCommandIdentity,
  findCatalogEntries,
  isCandidateAllowed,
  modelKeyOf,
  normalizeHarness,
  resolveRoleModel,
} from './model-pool.mjs';
import {
  BLACKBOARD_VERSION,
  DEFAULT_DIFF_EXCLUDES,
  HINDSIGHT_MODES,
  blackboardViews,
  coalesceInboxItems,
  extractChangedFilesFromNumstat,
  findOutOfScopeFiles,
  findUnblockedDepSlices,
  findWriteSetConflicts,
  foldEventIntoBlackboard,
  formatPoDigest,
  formatPoDigestBatch,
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
import {
  auditHindsightHealth,
  auditRunMeta,
  formatMetaAlertBanner,
  renderMetaRetroMarkdown,
} from './meta-audit.mjs';
export {
  BLACKBOARD_VERSION,
  DEFAULT_DIFF_EXCLUDES,
  EFFORT_ORDER,
  HINDSIGHT_MODES,
  blackboardViews,
  buildCommandFromModel,
  buildModelCatalog,
  clampEffort,
  coalesceInboxItems,
  extractChangedFilesFromNumstat,
  extractCommandIdentity,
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
  modelKeyOf,
  normalizeHarness,
  poInboxNeedsWakeup,
  renderDecisionExportMarkdown,
  resolveRoleHindsightMode,
  resolveRoleModel,
};

const exec = promisify(execFile);
const presetId = '^[a-z0-9][a-z0-9-]{0,31}$';
const roleId = '^(?!parent$)[a-z0-9][a-z0-9_-]{0,23}$';
const serverId = '^[a-z0-9][a-z0-9_-]{0,15}$';
const runIdPattern = /^[a-z0-9]{6}$/;
const string = { type: 'string', minLength: 1 };
const strings = { type: 'array', items: string, default: [] };
const command = { type: 'array', items: string, minItems: 1 };
const expandHome = value => (value === '~' ? homedir() : value.startsWith('~/') ? join(homedir(), value.slice(2)) : value);
export function getPresetsDir() {
  const configured = [process.env.HERDR_MOD_HJ_TEAM_DIR, process.env.HC_TEAM_PRESETS_DIR]
    .map(value => (typeof value === 'string' ? value.trim() : ''))
    .find(Boolean);
  return resolve(configured ? expandHome(configured) : join(homedir(), '.herdr', 'hj-team'));
}
export function getMachineConfigPath() {
  const configured = typeof process.env.HC_TEAM_MACHINE_CONFIG === 'string' ? process.env.HC_TEAM_MACHINE_CONFIG.trim() : '';
  return resolve(configured ? expandHome(configured) : join(homedir(), '.config', 'hc-team', 'machine.json'));
}
const runsDir = join(homedir(), '.local/state/hc-team/runs');
// Materialized into a NEW run's meta.json by launch(). Runs created earlier (no key in meta.json)
// keep the read-side fallbacks 'all' / 'direct' / inherit, so their behaviour never changes.
export const NEW_RUN_DEFAULTS = Object.freeze({ poNotify: 'digest', peerDelivery: 'mailbox', hindsightWorkers: 'off' });
const builtinsDir = fileURLToPath(new URL('../../../presets/', import.meta.url));
const qaSkills = new Set(['ego-browser', 'ego-recorder', 'input-replay']);
const kinds = new Set(['handoff', 'result', 'review', 'blocked', 'ask', 'ready']);
const sliceIdPattern = /^S[1-9]\d*$/;
const humanIdPattern = /^H[1-9]\d*$/;
const decisionIdPattern = /^D[1-9]\d*$/;
const DECISION_LOG_MIN_IMPORTANCE = 3;
const humanCategories = new Set(['auth', 'secret', 'permission', 'decision', 'verify', 'other']);
const verdictValues = new Set(['pass', 'fail']);
const EMPTY_GIT_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
const runLabel = 'hc.team.run';
const roleLabel = 'hc.team.role';
const serverLabel = 'hc.team.server';
const presetLabel = 'hc.team.preset';
const parentLabel = 'hc.team.parent';
const cwdLabel = 'hc.team.cwd';
const lastLabel = 'hc.team.last';
const taskLabel = 'hc.team.task';

export const PRESET_JSON_SCHEMA = {
  $schema: 'https://json-schema.org/draft/2020-12/schema',
  title: 'hc-team preset v1',
  type: 'object',
  additionalProperties: false,
  required: ['schemaVersion', 'id', 'name', 'roles'],
  properties: {
    schemaVersion: { type: 'integer', const: 1 },
    id: { type: 'string', pattern: presetId },
    version: { type: 'integer', minimum: 1, $comment: 'Global preset version; absent means 1. `preset save --update` bumps it when the content changes.' },
    name: { ...string, maxLength: 80 },
    description: { type: 'string', maxLength: 400, default: '' },
    po: { ...string, maxLength: 1500, $comment: 'Preset-specific operating protocol for the parent (PO) agent; shown in PO.md and the launch notification.' },
    poNotify: { type: 'string', pattern: '^(all|digest|exceptions)$', $comment: 'PO PTY interrupt policy: all (legacy push-everything), digest (coalesced inbox for routine updates), exceptions (only blockers/escalations interrupt PO).' },
    peerDelivery: { type: 'string', pattern: '^(direct|mailbox)$', $comment: 'Peer worker delivery policy: direct (immediate PTY) or mailbox (queue for working targets to avoid mid-turn Steering interrupts).' },
    hindsightWorkers: { type: 'string', pattern: '^(off|read|full)$', $comment: 'Default Hindsight memory policy for sub-workers launched from this preset (off disables recall/retain on coding/verify workers; advisor/planner stay read-only).' },
    readyGate: { ...string, maxLength: 500, $comment: 'Optional Stage-0 deterministic shell gate run inside `hc-team ready` before waking LLM verifiers (honors active Blackboard waivers).' },
    diffExcludes: strings,
    preview: {
      type: 'object', additionalProperties: false,
      properties: {
        url: { ...string, pattern: '^https?://[^\\s]+$' },
        required: { type: 'boolean', default: true },
      },
    },
    servers: {
      type: 'array', default: [], $comment: 'Server IDs must be unique.',
      items: {
        type: 'object', additionalProperties: false, required: ['id', 'command'],
        properties: {
          id: { type: 'string', pattern: serverId }, command,
          cwd: { ...string, pattern: '^(?![\\\\/]|[a-zA-Z]:)(?!.*(?:^|[\\\\/])\\.\\.(?:[\\\\/]|$))[^\\u0000\\r\\n]+$', default: '.' },
        },
      },
    },
    roles: {
      type: 'array', minItems: 1, maxItems: 12, $comment: 'Role IDs must be unique.',
      items: {
        type: 'object', additionalProperties: false, required: ['id', 'title', 'instructions'],
        oneOf: [{ required: ['route'] }, { required: ['command'] }],
        properties: {
          id: { type: 'string', pattern: roleId },
          title: { ...string, maxLength: 60 }, command, route: { type: 'string', pattern: presetId },
          default: { type: 'boolean', default: true },
          readOnly: { type: 'boolean', default: false },
          verify: { type: 'boolean', default: false },
          scalable: { type: 'boolean', default: false },
          paired: {
            type: ['boolean', 'string'],
            default: false,
            pattern: roleId,
            $comment: 'true = 1:1 paired with after[0]; string = peer 1:1 bundle ID shared by 2+ scalable roles without requiring after.',
          },
          worktree: { type: 'boolean', default: false },
          ownServer: { type: 'boolean', default: false },
          freshContext: { type: 'boolean', default: false, $comment: 'Hint that this role works best as a stateless fresh-context worker/verifier per slice.' },
          hindsight: { type: 'string', pattern: '^(off|read|full)$', $comment: 'Per-role Hindsight memory policy: off (HINDSIGHT_DISABLED=1), read (HINDSIGHT_RETAIN_SESSIONS=0), or full.' },
          verifyStage: { type: 'integer', minimum: 1, maximum: 2, $comment: 'Early-Fail verification stage: 1 (default, fast) runs first; 2 (heavy visual/browser QA) runs only after Stage-1 passes.' },
          verifyWhen: {
            type: 'object',
            additionalProperties: false,
            $comment: 'Sparse verification routing filter (SMoA): invoke this verify role only when changedFiles/tags match.',
            properties: {
              paths: strings,
              excludePaths: strings,
              tags: strings,
              minFiles: { type: 'integer', minimum: 0 },
              matchArtifact: { type: 'boolean' },
            },
          },
          skills: strings, tools: strings, owns: strings, checkpoints: strings,
          after: { ...strings, items: { type: 'string', pattern: roleId }, $comment: 'Same-preset role IDs whose slices this role receives.' },
          talksTo: { ...strings, items: { type: 'string', pattern: roleId }, $comment: 'Each ID must refer to another role in the same preset.' },
          instructions: string,
        },
      },
    },
  },
};

const modelIdPattern = '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,63}$';
const effortPattern = '^(minimal|low|medium|high|xhigh|max)$';
const harnessPattern = '^[a-z0-9][a-z0-9_-]{0,31}$';

const ROUTES_SCHEMA = {
  type: 'object', additionalProperties: false, required: ['schemaVersion', 'reviewed', 'routes'],
  properties: {
    schemaVersion: { type: 'integer', const: 1 },
    reviewed: { ...string, pattern: '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' },
    models: {
      type: 'object',
      propertyNames: { type: 'string', pattern: modelIdPattern },
      additionalProperties: {
        type: 'object', additionalProperties: false, required: ['harness', 'command'],
        properties: {
          harness: { type: 'string', pattern: harnessPattern },
          command,
          effortFlag: { type: 'string', minLength: 1 },
          efforts: { type: 'array', items: { type: 'string', pattern: effortPattern }, minItems: 1 },
          readOnlyArgs: strings,
          tier: { type: 'integer', minimum: 1 },
          note: { type: 'string' },
        },
      },
    },
    routes: {
      type: 'object', propertyNames: { type: 'string', pattern: presetId },
      additionalProperties: {
        type: 'object', additionalProperties: false, required: ['command'],
        properties: {
          command,
          why: { type: 'string' },
          readOnly: { type: 'boolean' },
          fallbacks: {
            type: 'array',
            items: {
              type: 'object', additionalProperties: false,
              properties: {
                model: { type: 'string', pattern: modelIdPattern },
                effort: { type: 'string', pattern: effortPattern },
                command,
                note: { type: 'string' },
              },
            },
          },
        },
      },
    },
  },
};

const MACHINE_SCHEMA = {
  type: 'object', additionalProperties: false, required: ['schemaVersion'],
  properties: {
    schemaVersion: { type: 'integer', const: 1 },
    executables: { type: 'object', default: {}, additionalProperties: string },
    path: strings,
    env: { type: 'object', default: {}, additionalProperties: string },
    shell: { type: 'string', minLength: 1 },
  },
};

const isObject = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const isId = (value, pattern) => typeof value === 'string' && new RegExp(pattern).test(value);
const pointer = (path, key) => `${path}/${String(key).replaceAll('~', '~0').replaceAll('/', '~1')}`;

// The printed schema owns field validation and defaults; the checks below it
// cover ID relationships that a static JSON Schema cannot express.
function validateShape(schema, value, path, issues) {
  const add = message => issues.push({ path, message });
  const checkType = t => (t === 'object' ? isObject(value)
    : t === 'array' ? Array.isArray(value)
      : t === 'integer' ? Number.isInteger(value) : typeof value === t);
  const matchesType = Array.isArray(schema.type) ? schema.type.some(checkType) : checkType(schema.type);
  if (!matchesType) return add(`Expected ${Array.isArray(schema.type) ? schema.type.join(' or ') : schema.type}`);
  if (schema.const !== undefined && value !== schema.const) add(`Must equal ${schema.const}`);
  const effType = Array.isArray(schema.type) ? typeof value : schema.type;
  if (effType === 'integer') {
    if (value < schema.minimum) add(`Must be at least ${schema.minimum}`);
  } else if (effType === 'string') {
    const length = [...value].length;
    if (length < schema.minLength) add('Must not be empty');
    if (length > schema.maxLength) add(`Must be at most ${schema.maxLength} characters`);
    if (schema.pattern && !new RegExp(schema.pattern).test(value)) {
      add(path.endsWith('/cwd') ? 'Must be a relative path without .. segments' : `Must match ${schema.pattern}`);
    }
  } else if (effType === 'array') {
    if (value.length < schema.minItems) add(`Must have at least ${schema.minItems} item(s)`);
    if (value.length > schema.maxItems) add(`Must have at most ${schema.maxItems} item(s)`);
    value.forEach((item, i) => validateShape(schema.items, item, pointer(path, i), issues));
  } else if (effType === 'object') {
    for (const key of schema.required ?? []) {
      if (!Object.hasOwn(value, key)) issues.push({ path: pointer(path, key), message: 'Required' });
    }
    if (schema.oneOf && schema.oneOf.filter(choice => choice.required.every(key => Object.hasOwn(value, key))).length !== 1) {
      add(`Specify exactly one of ${schema.oneOf.flatMap(choice => choice.required).join(' or ')}`);
    }
    for (const [key, item] of Object.entries(value)) {
      const field = schema.properties?.[key];
      const at = pointer(path, key);
      if (schema.propertyNames) validateShape(schema.propertyNames, key, at, issues);
      if (field && Object.hasOwn(schema.properties, key)) validateShape(field, item, at, issues);
      else if (isObject(schema.additionalProperties)) validateShape(schema.additionalProperties, item, at, issues);
      else if (!schema.additionalProperties) issues.push({ path: at, message: 'Unknown field' });
    }
  }
}

export function validatePreset(preset, routes = {}) {
  const issues = [];
  validateShape(PRESET_JSON_SCHEMA, preset, '', issues);
  for (const field of ['servers', 'roles']) {
    if (!Array.isArray(preset?.[field])) continue;
    const ids = new Set();
    for (const [index, row] of preset[field].entries()) {
      if (typeof row?.id !== 'string') continue;
      if (ids.has(row.id)) issues.push({ path: `/${field}/${index}/id`, message: `Duplicate ID ${row.id}` });
      ids.add(row.id);
    }
    if (field === 'roles') {
      const byId = new Map(preset.roles.filter(r => typeof r?.id === 'string').map(r => [r.id, r]));
      for (const [index, role] of preset.roles.entries()) {
        if (routes !== null && isId(role?.route, presetId) && !Object.hasOwn(routes, role.route)) {
          const available = Object.keys(routes).sort().join(', ') || '(none)';
          issues.push({ path: `/roles/${index}/route`, message: `Unknown route ${role.route}; available routes: ${available}` });
        }
        if (Array.isArray(role?.talksTo)) {
          for (const [i, target] of role.talksTo.entries()) {
            if (!isId(target, roleId)) continue;
            const path = `/roles/${index}/talksTo/${i}`;
            if (target === role.id) issues.push({ path, message: 'Cannot refer to this role' });
            else if (!ids.has(target)) issues.push({ path, message: `Unknown role ${target}` });
          }
        }
        if (Array.isArray(role?.after)) {
          for (const [i, target] of role.after.entries()) {
            if (!isId(target, roleId)) continue;
            const path = `/roles/${index}/after/${i}`;
            if (target === role.id) issues.push({ path, message: 'Cannot refer to this role' });
            else if (!ids.has(target)) issues.push({ path, message: `Unknown role ${target}` });
            else if (byId.get(target)?.verify === true) issues.push({ path, message: `Cannot follow verify role ${target}` });
          }
        }
        if (role?.paired === true) {
          const path = `/roles/${index}/paired`;
          if (role.scalable !== true) issues.push({ path, message: 'paired requires scalable: true' });
          const afterList = Array.isArray(role.after) ? role.after : [];
          if (afterList.length !== 1) {
            issues.push({ path, message: 'paired requires exactly one target role in after' });
          } else {
            const target = byId.get(afterList[0]);
            if (target && !target.verify && target.scalable !== true) {
              issues.push({ path, message: `paired target ${target.id} must have scalable: true` });
            }
          }
        } else if (typeof role?.paired === 'string' && role.paired.trim()) {
          const path = `/roles/${index}/paired`;
          if (role.scalable !== true) issues.push({ path, message: 'paired bundle requires scalable: true' });
          const peers = preset.roles.filter(r => r?.paired === role.paired);
          if (peers.length < 2) {
            issues.push({ path, message: `paired bundle "${role.paired}" requires at least 2 roles` });
          }
        }
      }
      const cycle = findAfterCycle(preset.roles);
      if (cycle) {
        const idx = preset.roles.findIndex(r => r?.id === cycle[0]);
        issues.push({ path: `/roles/${Math.max(0, idx)}/after`, message: `Circular after dependency: ${cycle.join(' -> ')}` });
      }
    }
  }
  return issues;
}

function applyDefaults(schema, value) {
  if (value === undefined) value = schema.default;
  if (value === undefined) return undefined;
  if (schema.type === 'object') {
    return Object.fromEntries(Object.entries(schema.properties).flatMap(([key, field]) => {
      const val = applyDefaults(field, value[key]);
      return val === undefined ? [] : [[key, val]];
    }));
  }
  if (schema.type === 'array' && value !== undefined) return value.map(item => applyDefaults(schema.items, item));
  return value;
}

class CliError extends Error {
  constructor(message, issues = []) {
    super(message);
    this.issues = issues;
  }
}

function checked(preset, context = 'Invalid preset', routes = null) {
  const issues = validatePreset(preset, routes);
  if (issues.length) throw new CliError(context, issues);
  return applyDefaults(PRESET_JSON_SCHEMA, preset);
}

// Overlay bookkeeping, not preset fields: `version` counts revisions of this project override itself and
// `baseVersion` records the global preset version it was last synced with (overlay save/update-project).
const overlayMetaKeys = ['version', 'baseVersion'];
const positiveInt = value => Number.isInteger(value) && value >= 1 ? value : null;
const overlayBody = overlay => isObject(overlay)
  ? Object.fromEntries(Object.entries(overlay).filter(([key]) => !overlayMetaKeys.includes(key))) : overlay;
const globalVersionOf = preset => positiveInt(preset?.version) ?? 1;

export function mergePresetOverlay(globalPreset, overlayPreset) {
  const merged = structuredClone(globalPreset);
  if (!isObject(overlayPreset)) throw new CliError('Invalid overlay', [{ path: '', message: 'Expected object' }]);
  const issues = [];
  for (const [key, value] of Object.entries(overlayPreset)) {
    if (overlayMetaKeys.includes(key)) {
      if (positiveInt(value) === null) issues.push({ path: `/${key}`, message: 'Must be an integer of at least 1' });
    } else if (value === null && ['description', 'po', 'preview', 'servers', 'poNotify', 'peerDelivery', 'hindsightWorkers', 'readyGate', 'diffExcludes'].includes(key)) {
      delete merged[key];
    } else if (['name', 'description', 'po', 'poNotify', 'peerDelivery', 'hindsightWorkers', 'readyGate', 'diffExcludes'].includes(key)) {
      merged[key] = structuredClone(value);
    } else if (key === 'preview') {
      if (!isObject(value)) {
        issues.push({ path: '/preview', message: 'Expected object' });
        continue;
      }
      merged.preview = { ...merged.preview, ...structuredClone(value) };
      for (const k of Object.keys(value)) if (value[k] === null && Object.hasOwn(PRESET_JSON_SCHEMA.properties.preview.properties, k)) delete merged.preview[k];
    } else if (key === 'servers' || key === 'roles') {
      if (!Array.isArray(value)) {
        issues.push({ path: `/${key}`, message: 'Expected array' });
        continue;
      }
      const rows = new Map((merged[key] ?? []).map(row => [row.id, row]));
      const seen = new Set();
      const pattern = key === 'roles' ? roleId : serverId;
      for (const [i, row] of value.entries()) {
        const path = `/${key}/${i}`;
        if (!isObject(row)) {
          issues.push({ path, message: 'Expected object' });
          continue;
        }
        const { id, remove, ...fields } = row;
        if (!isId(id, pattern)) {
          issues.push({ path: `${path}/id`, message: `Must match ${pattern}` });
        } else if (seen.has(id)) {
          issues.push({ path: `${path}/id`, message: `Duplicate ID ${id}` });
        } else if (Object.hasOwn(row, 'remove') && (remove !== true || Object.keys(fields).length)) {
          issues.push({ path: `${path}/remove`, message: 'Removal must be { id, remove: true }' });
        } else {
          seen.add(id);
          if (remove) rows.delete(id);
          else if (key === 'servers') rows.set(id, structuredClone(row));
          else {
            const next = { ...rows.get(id), ...structuredClone(row) };
            if (rows.has(id)) for (const k of Object.keys(fields)) {
              if (fields[k] === null && Object.hasOwn(PRESET_JSON_SCHEMA.properties.roles.items.properties, k)) delete next[k];
            }
            const setsCommand = row.command != null;
            const setsRoute = row.route != null;
            if (setsCommand && !setsRoute) delete next.route;
            if (setsRoute && !setsCommand) delete next.command;
            rows.set(id, next);
          }
        }
      }
      merged[key] = [...rows.values()];
    } else {
      issues.push({ path: pointer('', key), message: 'Unknown overlay field' });
    }
  }
  if (issues.length) throw new CliError('Invalid overlay', issues);
  return merged;
}

// Return only changes that can be represented by the overlay merge language.
export function diffPresetOverlay(global, target) {
  const reject = (path, message) => { throw new CliError('Invalid project override', [{ path, message }]); };
  for (const k of ['id', 'schemaVersion']) if (global[k] !== target[k]) reject('/' + k, 'Must match global preset');
  const fieldDiff = (before, after, keys) => Object.fromEntries([...keys]
    .filter(k => !isDeepStrictEqual(before[k], after[k])).map(k => [k, after[k] ?? null]));
  const patch = fieldDiff(global, target, ['name', 'description', 'po', 'poNotify', 'peerDelivery', 'hindsightWorkers', 'readyGate', 'diffExcludes', 'preview']);
  if (patch.preview && global.preview) patch.preview = fieldDiff(global.preview, target.preview,
    new Set([...Object.keys(global.preview), ...Object.keys(target.preview)]));
  for (const key of ['roles', 'servers']) {
    if (isDeepStrictEqual(global[key], target[key])) continue;
    if (!global[key] || !target[key]) { patch[key] = target[key] ?? null; continue; }
    const before = new Map(global[key].map(row => [row.id, row]));
    const after = new Set(target[key].map(row => row.id));
    const order = [...before.keys()].filter(id => after.has(id)).concat([...after].filter(id => !before.has(id)));
    if (!isDeepStrictEqual(order, [...after])) reject('/' + key, `Project override keeps global ${key} order; new rows go after inherited ones`);
    const rows = [...before.keys()].filter(id => !after.has(id)).map(id => ({ id, remove: true }));
    for (const row of target[key]) {
      const old = before.get(row.id);
      if (isDeepStrictEqual(old, row)) continue;
      if (!old || key === 'servers') rows.push(row);
      else {
        const fields = fieldDiff(old, row, new Set([...Object.keys(old), ...Object.keys(row)]));
        if (fields.route && fields.command === null) delete fields.command;
        if (fields.command && fields.route === null) delete fields.route;
        rows.push({ id: row.id, ...fields });
      }
    }
    patch[key] = rows;
  }
  return patch;
}

function summarizeOverlay(global, merged) {
  const patch = diffPresetOverlay(global, merged);
  const fields = Object.keys(patch).filter(k => k !== 'roles' && k !== 'servers');
  const groups = {};
  let count = fields.length;
  for (const key of ['roles', 'servers']) {
    const added = [], removed = [], changed = [];
    const ids = new Set((global[key] ?? []).map(row => row.id));
    if (patch[key] === null) removed.push(...ids);
    for (const { id, remove, ...rest } of patch[key] ?? []) {
      if (remove) removed.push(id);
      else if (!ids.has(id)) added.push(id);
      else changed.push(key === 'roles' ? { id, fields: Object.keys(rest) } : id);
    }
    groups[key] = { added, removed, changed };
    count += added.length + removed.length + changed.length;
  }
  return { fields, ...groups, count };
}

const pretty = value => `${JSON.stringify(value, null, 2)}\n`;
const oneLine = value => String(value).replace(/[\r\n\u2028\u2029]+/g, ' ');
const messageOf = error => error instanceof Error ? error.message : String(error);

function parseJson(text, source) {
  try { return JSON.parse(text); } catch { throw new CliError(`Invalid JSON in ${source}`); }
}

async function readBytes(path, optional = false) {
  try { return await readFile(path); } catch (error) {
    if (optional && error.code === 'ENOENT' && !await statFile(path)) return undefined;
    if (error.code === 'ENOENT') throw new CliError(`File not found: ${path}`);
    throw error;
  }
}

async function readJson(path, optional = false) {
  const bytes = await readBytes(path, optional);
  return bytes === undefined ? undefined : parseJson(bytes, path);
}

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

async function atomicWrite(path, data, { replace = false, expectedSha, mode = 0o600 } = {}) {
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

async function statFile(path) {
  return lstat(path).catch(error => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
}

function assertPresetId(id) {
  if (!isId(id, presetId)) throw new CliError(`Invalid preset ID: ${id}`);
}

function assertRunId(id) {
  if (!runIdPattern.test(id)) throw new CliError(`Invalid run ID: ${id}`);
}

async function getRoot(cwd = process.cwd()) {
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

const overlayPath = (root, id) => join(root, 'docs/agent-presets', id);
const presetPath = id => join(getPresetsDir(), `${id}.json`);
const runPath = id => join(runsDir, id);

const routesPath = () => join(getPresetsDir(), '_routes.json');
const modelsPath = () => join(getPresetsDir(), '_models.md');
const toolsPath = () => join(getPresetsDir(), '_tools.md');

export const QUOTA_LIMIT_RE = /you(?:'ve| have) hit your (?:\d+[-\s]?hour|daily|weekly|usage|session) limit|\b(?:5-hour|weekly) limit\b|out of usage credits|credit balance is too low|insufficient_quota|quota[ _-]exceeded|rate_limit_error|usage[ _-]limit[ _-](?:reached|exceeded)|too many requests.*(?:try again|later)|limit reached.*resets \d/i;

function parseCsvSet(value, normalize = v => v) {
  if (value === undefined || value === null) return null;
  const list = Array.isArray(value)
    ? value
    : String(value).split(',');
  const items = list.map(s => normalize(String(s ?? '').trim())).filter(Boolean);
  return new Set(items);
}

function applyModelPoolToPreset(preset, { routes = {}, models = {}, allowHarnesses = null, allowModels = null, excludeHarnesses = null, excludeModels = null } = {}) {
  const substitutions = [];
  const errors = new Map();
  const extraCommands = (preset.roles ?? []).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
  const roles = (preset.roles ?? []).map(role => {
    const res = resolveRoleModel(role, {
      routes, models, extraCommands, allowHarnesses, allowModels, excludeHarnesses, excludeModels,
    });
    if (res.error) {
      errors.set(role.id, res.error);
      return role;
    }
    if (res.replaced) {
      substitutions.push({ roleId: role.id, from: res.from, to: res.to, reason: res.reason, ...(res.note ? { note: res.note } : {}) });
      return { ...role, command: res.command };
    }
    return role;
  });
  return { preset: { ...preset, roles }, substitutions, errors };
}

function checkedRoutes(raw) {
  const issues = [];
  validateShape(ROUTES_SCHEMA, raw, '', issues);
  if (!issues.length) {
    const reviewed = new Date(`${raw.reviewed}T00:00:00Z`);
    if (!Number.isFinite(+reviewed) || reviewed.toISOString().slice(0, 10) !== raw.reviewed) {
      issues.push({ path: '/reviewed', message: 'Expected a calendar date (YYYY-MM-DD)' });
    }
    const models = raw.models ?? null;
    for (const [routeName, spec] of Object.entries(raw.routes ?? {})) {
      for (const [i, fb] of (spec?.fallbacks ?? []).entries()) {
        const at = `/routes/${routeName}/fallbacks/${i}`;
        if (!fb.model && !fb.command) {
          issues.push({ path: at, message: 'Specify model or command' });
        } else if (fb.model && !fb.command && models && !Object.hasOwn(models, fb.model)) {
          issues.push({ path: `${at}/model`, message: `Unknown model ${fb.model}; available models: ${Object.keys(models).sort().join(', ') || '(none)'}` });
        }
      }
    }
  }
  if (issues.length) throw new CliError('Invalid route table', issues);
  return raw;
}

async function loadRoutes(path = routesPath()) {
  const bytes = await readBytes(path, true);
  if (bytes === undefined) return { reviewed: null, models: null, routes: {}, routesSha: null };
  const { reviewed, models, routes } = checkedRoutes(parseJson(bytes, path));
  return { reviewed, models: models ?? null, routes, routesSha: sha256(bytes) };
}

function resolveRoutes(preset, routes) {
  return { ...preset, roles: preset.roles.map(role => {
    if (!role.route) return role;
    return Object.hasOwn(routes, role.route)
      ? { ...role, command: routes[role.route].command }
      : { ...role, routeError: `unknown route: ${role.route}` };
  }) };
}

async function readGlobalPreset(id) {
  assertPresetId(id);
  const path = presetPath(id);
  const bytes = await readBytes(path);
  const globalPreset = parseJson(bytes, path);
  checked(globalPreset, `Invalid preset ${id}`);
  if (globalPreset.id !== id) throw new CliError(`Preset ID must match the filename: ${id}.json`);
  return { globalPreset, globalSha: sha256(bytes), globalVersion: globalVersionOf(globalPreset) };
}

async function readOverlay(id, root, globalPreset) {
  const dir = root ? overlayPath(root, id) : null;
  const configPath = dir && join(dir, 'preset.json');
  const info = { state: 'none', dir, configPath, exists: false, overlaySha: null, overlayPreset: null,
    mergedPreset: globalPreset, summary: null, docs: null, error: null, version: null, baseVersion: null, outdated: false };
  try {
    if (!dir || !await statFile(dir)) return info;
    const entries = await readdir(dir, { withFileTypes: true });
    const names = folder => entries.some(e => e.name === folder && e.isDirectory())
      ? readdir(join(dir, folder), { withFileTypes: true }).catch(() => []) : [];
    info.exists = entries.some(e => e.name === 'preset.json');
    const [roles, tools] = await Promise.all([names('roles'), names('tools')]);
    info.docs = { shared: entries.some(e => e.name === 'shared.md' && !e.isDirectory()),
      roles: roles.filter(e => !e.isDirectory() && e.name.endsWith('.md')).map(e => e.name.slice(0, -3)).sort(),
      tools: tools.map(e => e.name).filter(name => !name.startsWith('.')).sort(),
      other: entries.filter(({ name }) => !['roles', 'tools', 'shared.md', 'preset.json'].includes(name)).length };
    if (info.exists) {
      const bytes = await readBytes(configPath);
      info.overlaySha = sha256(bytes);
      info.overlayPreset = parseJson(bytes, configPath);
      info.version = positiveInt(info.overlayPreset?.version);
      info.baseVersion = positiveInt(info.overlayPreset?.baseVersion);
      info.mergedPreset = mergePresetOverlay(globalPreset, info.overlayPreset);
      checked(info.mergedPreset, `Invalid merged preset ${id}`);
    }
    info.summary = summarizeOverlay(globalPreset, info.mergedPreset);
    info.state = info.summary.count ? 'config' : 'docs';
  } catch (cause) {
    info.state = 'broken';
    info.mergedPreset = null;
    cause.presetPath = configPath;
    info.cause = cause;
    info.error = { path: configPath, message: listError(id, configPath, cause).message };
  }
  // Only preset.json carries a version: docs alone have nothing to sync, and a broken file needs a repair, not an update.
  info.outdated = info.exists && (info.state === 'docs' || info.state === 'config') && info.baseVersion !== globalVersionOf(globalPreset);
  return info;
}

async function getPreset(id, projectRoot, useOverlay = true, tolerateBroken = false) {
  const global = await readGlobalPreset(id);
  const { state, dir, summary, docs, error, cause, exists, mergedPreset, version, baseVersion, outdated } =
    await readOverlay(id, useOverlay ? projectRoot : null, global.globalPreset);
  if (cause && !tolerateBroken) throw cause;
  return { ...global, overlayDir: dir, hasOverlay: exists, overlay: { state, dir, summary, docs, error, version, baseVersion, outdated },
    preset: applyDefaults(PRESET_JSON_SCHEMA, mergedPreset ?? global.globalPreset) };
}

function listError(id, path, error) {
  return { id, path, message: [messageOf(error), ...(error.issues ?? []).map(({ path, message }) => `${path}: ${message}`)].join('; ') };
}

async function presetViews(projectRoot, routes, useOverlay = true) {
  const presets = [], errors = [];
  for (const file of await jsonFiles(getPresetsDir())) {
    const id = basename(file, '.json');
    try {
      const { preset, ...rest } = await getPreset(id, projectRoot, useOverlay, true);
      if (rest.overlay.error) errors.push({ id, ...rest.overlay.error });
      presets.push({ id, name: preset.name, description: preset.description, roleCount: preset.roles.length,
        defaultRoles: preset.roles.filter(role => role.default).map(role => role.id), ...rest, preset: resolveRoutes(preset, routes) });
    } catch (error) {
      errors.push(listError(id, error.presetPath ?? presetPath(id), error));
    }
  }
  return { presets, errors };
}

// Runtime snapshots may include a resolved command alongside its source route, plus adhoc roles
// spawned into a run. Validate the authored preset shape without consulting today's route table.
async function readSnapshot(path) {
  const raw = await readJson(path);
  const adhocRoles = [];
  const routeById = new Map();
  if (Array.isArray(raw?.roles)) {
    const authored = [];
    for (const role of raw.roles) {
      if (!isObject(role)) { authored.push(role); continue; }
      const { route, routeError, adhoc, ...fields } = role;
      if (typeof fields.id === 'string' && typeof route === 'string' && route) routeById.set(fields.id, route);
      const cleaned = Object.hasOwn(fields, 'command') || route === undefined ? fields : { ...fields, route };
      if (adhoc === true) {
        if (!isId(cleaned.id, roleId) || typeof cleaned.title !== 'string' || !cleaned.title
          || !Array.isArray(cleaned.command) || !cleaned.command.length) {
          throw new CliError('Invalid adhoc role in run snapshot');
        }
        adhocRoles.push({ ...cleaned, ...(route ? { route } : {}), adhoc: true });
      } else {
        authored.push(cleaned);
      }
    }
    raw.roles = authored;
  }
  const resolved = resolveRoutes(checked(raw, 'Invalid run snapshot'), {});
  if (routeById.size) {
    resolved.roles = resolved.roles.map(role => (routeById.has(role.id) ? { ...role, route: routeById.get(role.id) } : role));
  }
  if (adhocRoles.length) {
    resolved.roles = [...resolved.roles, ...adhocRoles.map(role => ({
      default: false, readOnly: false, verify: false, scalable: false, paired: false, worktree: false, ownServer: false,
      skills: [], tools: [], owns: [], after: [], talksTo: [], checkpoints: [],
      ...role,
      adhoc: true,
    }))];
  }
  return resolved;
}

async function jsonFiles(dir, optional = true) {
  const names = await readdir(dir).catch(error => {
    if (optional && error.code === 'ENOENT') return [];
    throw error;
  });
  return names.filter(name => name.endsWith('.json') && isId(basename(name, '.json'), presetId)).sort();
}

async function assertProjectPaths(root, paths, exact = false) {
  const realRoot = await realpath(root);
  for (const path of paths) {
    if (!await statFile(path)) continue;
    const actual = await realpath(path);
    const within = relative(realRoot, actual);
    if (!within || within === '..' || within.startsWith(`..${sep}`) || isAbsolute(within)
        || (exact && (actual !== join(realRoot, relative(root, path)) || (await lstat(path)).isSymbolicLink()))) {
      throw new CliError(`Project directory escapes project root: ${path} → ${actual}`);
    }
    if (!(await stat(actual)).isDirectory()) throw new CliError(`Not a directory: ${path}`);
  }
  return realRoot;
}

// A row is stale when it targets a global role or server that no longer exists and cannot stand alone as a new row.
function staleOverlayRows(globalPreset, body) {
  const stale = { roles: [], servers: [] };
  for (const key of ['roles', 'servers']) {
    if (!Array.isArray(body[key])) continue;
    const ids = new Set((globalPreset[key] ?? []).map(row => row.id));
    const complete = row => key === 'roles'
      ? typeof row.title === 'string' && typeof row.instructions === 'string' && (row.route != null || row.command != null)
      : Array.isArray(row.command);
    stale[key] = body[key].filter(row => isObject(row) && !ids.has(row.id) && (row.remove === true || !complete(row))).map(row => row.id);
  }
  return stale;
}

// Sync a project override to the current global preset version. The override's content is kept, and stale rows are
// removed only with --prune. Only preset.json is versioned: an override made of docs alone has nothing to sync.
async function updateProject(id, root, options) {
  assertPresetId(id);
  const dir = overlayPath(root, id);
  const { globalPreset, globalVersion } = await readGlobalPreset(id);
  await assertProjectPaths(root, [join(root, 'docs'), dirname(dir), dir, join(dir, 'roles'), join(dir, 'tools')]);
  if (!await statFile(dir)) throw new CliError(`No project override for ${id}`);
  const configPath = join(dir, 'preset.json');
  const bytes = await readBytes(configPath, true);
  const raw = bytes === undefined ? {} : parseJson(bytes, configPath);
  if (!isObject(raw)) throw new CliError(`Invalid project override ${configPath}: expected an object; repair it with overlay save`);
  const previousVersion = positiveInt(raw.version), previousBaseVersion = positiveInt(raw.baseVersion);
  const body = overlayBody(raw);
  const stale = staleOverlayRows(globalPreset, body);
  const staleCount = stale.roles.length + stale.servers.length;
  const kept = { ...body };
  for (const key of ['roles', 'servers']) {
    if (!stale[key].length) continue;
    kept[key] = body[key].filter(row => !stale[key].includes(row?.id));
    if (!kept[key].length) delete kept[key];
  }
  const known = new Set([...globalPreset.roles, ...(Array.isArray(kept.roles) ? kept.roles : [])].map(row => row?.id));
  const orphanDocs = (await readdir(join(dir, 'roles')).catch(() => []))
    .filter(name => name.endsWith('.md') && !known.has(name.slice(0, -3))).sort().map(name => `roles/${name}`);
  const prune = Boolean(options.prune) && staleCount > 0;
  const rebased = previousBaseVersion !== globalVersion;
  const changed = bytes !== undefined && (previousVersion === null || rebased || prune);
  // The override counts revisions within its base (shown as v<base>.<version>), so catching up restarts it at 1.
  const version = !changed ? previousVersion : rebased ? 1 : (previousVersion ?? 0) + 1;
  const dryRun = Boolean(options['dry-run']);
  if (changed && !dryRun) {
    const data = pretty({ version, baseVersion: globalVersion, ...(prune ? kept : body) });
    if (!await atomicWrite(configPath, data, { replace: true, expectedSha: sha256(bytes), mode: 0o644 })) {
      throw new CliError(`Conflict: ${configPath} changed concurrently; run update-project again`);
    }
  }
  return { id, projectRoot: root, overlayDir: dir, dryRun, changed, globalVersion, previousBaseVersion,
    baseVersion: bytes === undefined ? null : globalVersion, previousVersion, version, stale, pruned: prune && !dryRun, orphanDocs };
}

async function showOverlay(id, root) {
  const global = await readGlobalPreset(id);
  const { cause, exists, ...overlay } = await readOverlay(id, root, global.globalPreset);
  return { id, projectRoot: root, ...global, ...overlay };
}

async function saveOverlay(id, root, raw, options) {
  const global = await readGlobalPreset(id);
  const dir = overlayPath(root, id);
  const path = join(dir, 'preset.json');
  await assertProjectPaths(root, [join(root, 'docs'), dirname(dir), dir]);
  const expectedSha = options['expected-sha'];
  if (options.update && !expectedSha) throw new CliError('--update requires --expected-sha; read overlaySha with overlay show');
  if (!options.update && expectedSha !== undefined) throw new CliError('--expected-sha requires --update');
  if (options['expected-global-sha'] !== undefined && options['expected-global-sha'] !== global.globalSha) {
    throw new CliError(`Conflict: global preset ${id} changed; reload before saving`);
  }
  const exists = await statFile(path);
  const alreadyExists = () => new CliError(`Project override ${id} already exists; pass --update to overwrite it`);
  if (exists && !options.update) throw alreadyExists();
  const { routes } = await loadRoutes();
  // The CLI owns the overlay's version fields; input values are only a fallback when repairing unreadable JSON.
  let overlay = overlayBody(raw);
  if (options.merged) {
    checked(raw, 'Invalid preset', routes);
    overlay = diffPresetOverlay(global.globalPreset, raw);
  }
  let merged;
  try { merged = mergePresetOverlay(global.globalPreset, overlay); } catch (e) {
    if (e instanceof CliError) throw new CliError('Invalid project override', e.issues);
    throw e;
  }
  checked(merged, 'Invalid project override', routes);
  const summary = summarizeOverlay(global.globalPreset, merged);
  if (options.merged && !Object.keys(overlay).length && !exists && !options.update) {
    return { id, dir, path, written: false, overlaySha: null, state: await statFile(dir) ? 'docs' : 'none', summary };
  }
  const previous = exists ? await readJson(path).catch(() => null) : null;
  const prior = isObject(previous) ? previous : exists && !options.merged && isObject(raw) ? raw : {};
  const priorVersion = positiveInt(prior.version) ?? (exists ? 1 : 0);
  const version = isObject(previous) && isDeepStrictEqual(overlayBody(previous), overlay) ? Math.max(priorVersion, 1) : priorVersion + 1;
  const baseVersion = positiveInt(prior.baseVersion) ?? (exists ? null : global.globalVersion);
  const data = pretty({ version, ...(baseVersion ? { baseVersion } : {}), ...overlay });
  if (!await atomicWrite(path, data, { replace: options.update, expectedSha, mode: 0o644 })) throw alreadyExists();
  return { id, dir, path, written: true, overlaySha: sha256(data), state: summary.count ? 'config' : 'docs', summary, version, baseVersion };
}

// Hash all entries (including those omitted from the preview). Never descend through links.
async function removalInventory(dir, mode) {
  const rows = [];
  let configBytes;
  async function visit(rel) {
    const path = join(dir, rel);
    const entry = await lstat(path);
    const type = entry.isSymbolicLink() ? 'symlink' : entry.isDirectory() ? 'dir' : entry.isFile() ? 'file' : null;
    if (!type || (mode === 'config' && type === 'dir')) throw new CliError(`Not a removable file: ${path}`);
    let content = '';
    if (type === 'symlink') content = await readlink(path);
    if (type === 'file') {
      if (rel === 'preset.json') {
        configBytes = await readFile(path);
        content = sha256(configBytes);
      } else {
        const digest = createHash('sha256');
        for await (const chunk of createReadStream(path)) digest.update(chunk);
        content = digest.digest('hex');
      }
    }
    rows.push([rel, type, type === 'dir' ? 0 : entry.size, content]);
    if (type === 'dir') for (const child of await readdir(path)) await visit(join(rel, child));
  }
  const names = mode === 'config' ? (await statFile(join(dir, 'preset.json')) ? ['preset.json'] : []) : await readdir(dir);
  for (const name of names) await visit(name);
  rows.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
  const config = rows.find(([name, type]) => name === 'preset.json' && type !== 'dir');
  const entries = rows.map(([path, type, bytes]) => ({ path, type, bytes }));
  return { entries, configBytes, configPlanSha: config ? sha256(JSON.stringify([config])) : null,
    planSha: mode === 'all' || config ? sha256(JSON.stringify(rows)) : null };
}

async function removeOverlay(id, root, options) {
  assertPresetId(id);
  const expected = options['expected-plan'];
  if (expected !== undefined && !options.yes) throw new CliError('--expected-plan requires --yes');
  const dir = overlayPath(root, id), mode = options['config-only'] ? 'config' : 'all';
  const realRoot = await assertProjectPaths(root, [join(root, 'docs'), dirname(dir), dir], true);
  const realDir = overlayPath(realRoot, id);
  const dirExists = Boolean(await statFile(realDir));
  const { entries, configBytes, planSha, configPlanSha } = dirExists ? await removalInventory(realDir, mode)
    : { entries: [], planSha: null, configPlanSha: null };
  if (expected !== undefined && planSha !== expected) {
    throw new CliError(`Conflict: project override ${id} changed since it was reviewed; run the dry run again`);
  }
  const result = { id, projectRoot: root, dir, mode, dryRun: !options.yes, exists: planSha !== null,
    entries: entries.slice(0, 200), truncated: entries.length > 200,
    fileCount: entries.filter(e => e.type !== 'dir').length, bytes: entries.reduce((n, e) => n + e.bytes, 0),
    planSha, configPlanSha, summary: null, removed: [], prunedParents: [], state: dirExists ? 'docs' : 'none' };
  if (options.yes && result.exists) {
    if (mode === 'config') await unlink(join(realDir, 'preset.json'));
    else {
      await rm(realDir, { recursive: true });
      result.state = 'none';
      for (const parent of [dirname(realDir), dirname(dirname(realDir))]) {
        try { await rmdir(parent); result.prunedParents.push(parent); } catch (e) {
          if (e.code === 'ENOTEMPTY' || e.code === 'EEXIST') break;
          if (e.code !== 'ENOENT') throw e;
        }
      }
    }
    result.removed = entries.map(e => e.path);
  } else if (configBytes) {
    try {
      const { globalPreset } = await readGlobalPreset(id);
      const merged = mergePresetOverlay(globalPreset, parseJson(configBytes, join(dir, 'preset.json')));
      checked(merged);
      result.summary = summarizeOverlay(globalPreset, merged);
      result.state = result.summary.count ? 'config' : 'docs';
    } catch { result.state = 'broken'; } // Also removable when the global preset is gone.
  } else if (entries.some(e => e.path === 'preset.json')) result.state = 'broken'; // Do not follow a config link when planning removal.
  return result;
}

function checkedMachine(raw, message = 'Invalid machine config') {
  const issues = [];
  validateShape(MACHINE_SCHEMA, raw, '', issues);
  if (issues.length) throw new CliError(message, issues);
  return {
    schemaVersion: 1,
    executables: { ...(raw.executables ?? {}) },
    path: [...(raw.path ?? [])],
    env: { ...(raw.env ?? {}) },
    ...(raw.shell ? { shell: raw.shell } : {}),
  };
}

let machineConfigCache = null;

function loadMachineConfigSync() {
  const path = getMachineConfigPath();
  if (machineConfigCache?.path === path) return machineConfigCache.config;
  let text;
  try { text = readFileSync(path, 'utf8'); } catch (error) {
    if (error.code === 'ENOENT') {
      machineConfigCache = { path, config: { schemaVersion: 1, executables: {}, path: [], env: {} } };
      return machineConfigCache.config;
    }
    throw error;
  }
  const config = checkedMachine(parseJson(text, path), `Invalid machine config ${path}`);
  machineConfigCache = { path, config };
  return config;
}

const SUPPORTED_SHELLS = new Set(['sh', 'bash', 'zsh', 'dash', 'ksh', 'fish']);
const PATH_SENTINEL = '__HC_TEAM_PATH__';
const loginShellPathCache = new Map();

function resolveUserShell(machine = loadMachineConfigSync()) {
  let passwdShell = '';
  try { passwdShell = userInfo().shell ?? ''; } catch { /* ignore */ }
  const configured = machine?.shell ? expandHome(machine.shell.trim()) : '';
  for (const candidate of [configured, process.env.SHELL, passwdShell, '/bin/sh']) {
    if (!candidate || !isAbsolute(candidate) || !isExecutableFile(candidate)) continue;
    if (SUPPORTED_SHELLS.has(basename(candidate))) return candidate;
  }
  return '/bin/sh';
}

function probeLoginShellPath(cwd = process.cwd()) {
  if (process.env.HC_TEAM_NO_LOGIN_SHELL === '1' || process.platform === 'win32') return [];
  const key = cwd || '';
  if (loginShellPathCache.has(key)) return loginShellPathCache.get(key);
  const shell = resolveUserShell();
  const args = basename(shell) === 'fish'
    ? ['-l', '-i', '-c', `printf '${PATH_SENTINEL}%s${PATH_SENTINEL}' (string join : $PATH)`]
    : ['-ilc', `printf '${PATH_SENTINEL}%s${PATH_SENTINEL}' "$PATH"`];
  let dirs = [];
  try {
    const out = execFileSync(shell, args, {
      cwd: key || undefined, encoding: 'utf8', timeout: 8000, stdio: ['ignore', 'pipe', 'ignore'],
    });
    const parts = out.split(PATH_SENTINEL);
    const extracted = parts.length >= 3 ? parts[1] : out;
    dirs = extracted.split(delimiter).map(part => part.trim()).filter(Boolean);
  } catch {
    dirs = [];
  }
  loginShellPathCache.set(key, dirs);
  return dirs;
}

function isExecutableFile(candidate) {
  try {
    accessSync(candidate, constants.X_OK);
    return statSync(candidate).isFile();
  } catch { return false; }
}

function fallbackBinDirs() {
  const home = homedir();
  return [
    join(home, '.local/bin'), join(home, '.cache/.bun/bin'), join(home, '.bun/bin'),
    join(home, '.volta/bin'), join(home, '.cargo/bin'), join(home, '.npm-global/bin'),
    join(home, '.nix-profile/bin'), join(home, '.local/share/mise/shims'),
    '/opt/homebrew/bin', '/usr/local/bin',
  ];
}

function resolveExecutableWithSource(executable, cwd, { ignoreMachine = false, skipShellProbe = false } = {}) {
  if (executable.includes('/') || (sep === '\\' && executable.includes('\\'))) {
    const candidate = resolve(cwd, executable);
    if (isExecutableFile(candidate)) return { resolved: candidate, source: 'explicit' };
    throw new CliError(`Executable not found: ${executable}`);
  }
  const machine = ignoreMachine ? { executables: {}, path: [] } : loadMachineConfigSync();
  if (!ignoreMachine && Object.hasOwn(machine.executables, executable)) {
    const configured = resolve(cwd, expandHome(machine.executables[executable].trim()));
    if (isExecutableFile(configured)) return { resolved: configured, source: 'machine' };
    throw new CliError(`Configured executable for ${executable} not found: ${configured} (run \`hc-team machine detect --write\` or update ${getMachineConfigPath()})`);
  }
  const seen = new Set();
  const findIn = (dirs, source, skipShims = false) => {
    for (const rawDir of dirs) {
      const dir = typeof rawDir === 'string' ? expandHome(rawDir.trim()) : '';
      if (!dir || seen.has(dir)) continue;
      if (skipShims && /[\\/]shims$/.test(dir)) continue;
      seen.add(dir);
      const candidate = resolve(dir, executable);
      if (isExecutableFile(candidate)) return { resolved: candidate, source };
    }
    return null;
  };
  const activeDirs = (process.env.PATH ?? '').split(delimiter);
  const machineDirs = machine.path ?? [];
  const fallbacks = fallbackBinDirs();
  // Avoid spawning an interactive shell for `hc` itself when it already lives in ~/.local/bin (e.g. periodic servers polling).
  if (skipShellProbe) {
    const fast = findIn(activeDirs, 'PATH', true) ?? findIn(machineDirs, 'machine-path', true) ?? findIn(fallbacks, 'fallback', true);
    if (fast) return fast;
  }
  const loginDirs = probeLoginShellPath(cwd);
  // Prefer direct binaries over shims when probing, then allow shims as fallback.
  const found = findIn(activeDirs, 'PATH', true)
    ?? findIn(machineDirs, 'machine-path', true)
    ?? findIn(loginDirs, 'login-shell', true)
    ?? findIn(fallbacks, 'fallback', true)
    ?? (() => { seen.clear(); return findIn(activeDirs, 'PATH') ?? findIn(machineDirs, 'machine-path') ?? findIn(loginDirs, 'login-shell') ?? findIn(fallbacks, 'fallback'); })();
  if (found) return found;
  throw new CliError(`Executable not found: ${executable}`);
}

function resolveExecutable(executable, cwd, options) {
  return resolveExecutableWithSource(executable, cwd, options).resolved;
}

function hc(args, { timeout = 65000 } = {}) {
  const child = exec(resolveExecutable('hc', process.cwd(), { skipShellProbe: true }), args, { timeout, maxBuffer: 8 * 1024 * 1024 });
  child.child.stdin?.on('error', () => {});
  child.child.stdin?.end();
  return child.then(({ stdout }) => stdout, error => {
    const detail = error.stderr?.trim() || error.stdout?.trim() || (error.killed ? 'timed out' : error.code);
    const failure = new CliError(`hc ${args[0]}: ${detail || 'failed'}`);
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

const isLocal = address => typeof address === 'string' && address.length > 0 && !address.includes('/');
const isAgent = terminal => Boolean(terminal?.status || terminal?.reported);

function brokerSocketPath() {
  return process.env.HC_TEAM_BROKER_SOCKET || join(homedir(), '.local/state/hc-team/broker.sock');
}

function brokerRpcEnvelope(op, params = {}, timeoutMs = 250) {
  if (process.env.HC_TEAM_NO_BROKER === '1') return Promise.resolve(null);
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

async function brokerRpcFast(op, params = {}, timeoutMs = 250) {
  const env = await brokerRpcEnvelope(op, params, timeoutMs);
  return env?.ok ? env.data : null;
}

// Capability probe: only the Rust hc-teamd implements the idle-boundary flush ops (the Node broker rejects them).
async function hasQueueFlusher() {
  const env = await brokerRpcEnvelope('po.schedule_flush', { runId: '' }, 250);
  return env?.ok === true;
}

async function brokerRpcOrThrow(op, params = {}, timeoutMs = 1500) {
  const env = await brokerRpcEnvelope(op, params, timeoutMs);
  if (!env) throw new CliError('Local UDS broker is not running (start `hc-teamd` or `hc-team broker`)');
  if (!env.ok) throw new CliError(env.error || `Broker RPC ${op} failed`);
  return env.data;
}

async function listTerminals(runId, { includeFinished = false, preferBroker = true } = {}) {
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

async function allocateFreePorts(count) {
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

async function projectHasCargo(projectRoot) {
  if (!projectRoot) return false;
  if (await statFile(join(projectRoot, 'Cargo.toml'))) return true;
  const cratesDir = join(projectRoot, 'crates');
  const entries = await readdir(cratesDir).catch(() => []);
  for (const name of entries) {
    if (await statFile(join(cratesDir, name, 'Cargo.toml'))) return true;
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

async function gcFinishedCargoTargets(liveTerminals, excludeRunId = null) {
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
  if (process.env.HC_TEAM_SKIP_DISK_CHECK === '1') return;
  const perRoleGb = minGbPerRole ?? (Number(process.env.HC_TEAM_MIN_WORKTREE_GB) || 15);
  if (!(perRoleGb > 0)) return;
  const fsInfo = await statfsFn(dir).catch(() => null);
  if (!fsInfo) return;
  const availBytes = Number(fsInfo.bavail) * Number(fsInfo.bsize);
  const requiredBytes = cargoWorktreeCount * perRoleGb * 1024 * 1024 * 1024;
  if (Number.isFinite(availBytes) && availBytes < requiredBytes) {
    const availGb = (availBytes / (1024 ** 3)).toFixed(1);
    const reqGb = (requiredBytes / (1024 ** 3)).toFixed(0);
    throw new CliError(`Insufficient free disk space for ${cargoWorktreeCount} Cargo worktree role(s): ${availGb} GiB available < ${reqGb} GiB required (${perRoleGb} GiB/role). Clean unused target/ directories or pass HC_TEAM_SKIP_DISK_CHECK=1 to override.`);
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

async function cleanupRunWorktrees(runId, projectRoot) {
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

async function ensureWorktree(projectRoot, runId, instanceId) {
  const target = join(runPath(runId), 'worktrees', instanceId);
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
  const branch = `hc-team/${runId}/${instanceId}`;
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

const MAX_ROLE_INSTANCES = 8;
const MAX_TOTAL_ROLES = 12;

function roleOrdinal(templateId, instanceId) {
  if (!templateId || !instanceId) return null;
  if (instanceId === templateId) return 1;
  if (!instanceId.startsWith(`${templateId}-`)) return null;
  const suffix = instanceId.slice(templateId.length + 1);
  return /^[1-9]\d*$/.test(suffix) ? Number(suffix) : null;
}

function pairAnchorOf(role) {
  return role?.paired === true && Array.isArray(role.after) && role.after.length === 1 ? role.after[0] : null;
}

function pairBundleOf(role) {
  return typeof role?.paired === 'string' && role.paired.trim() ? role.paired.trim() : null;
}

function pairedInstanceId(templateId, anchorTemplateId, anchorInstanceId) {
  if (anchorInstanceId === anchorTemplateId) return templateId;
  const ord = roleOrdinal(anchorTemplateId, anchorInstanceId);
  return ord !== null ? `${templateId}-${ord}` : templateId;
}

function findRoleSpec(preset, id) {
  return preset.roles.find(r => r.id === id)
    ?? preset.roles.find(r => r.scalable && roleOrdinal(r.id, id) !== null && id !== r.id);
}

export function parseRoleSelection(rolesOption, preset, presetIdValue, { allowScaledInstance = false, liveRoleIds = null, seenRoleIds = null, noPair = false } = {}) {
  const presetRoles = preset.roles.filter(role => !role.adhoc);
  if (rolesOption === undefined) {
    return presetRoles.filter(role => role.default).map(role => ({ ...role, templateId: role.id }));
  }
  const byId = new Map(presetRoles.map(role => [role.id, role]));
  const rawTokens = rolesOption.split(',').map(token => token.trim()).filter(Boolean);
  const parsedTokens = [];
  const seenSelectors = new Set();
  for (const rawToken of rawTokens) {
    const match = /^([a-z0-9][a-z0-9_-]{0,23})(?:=([0-9]+))?$/.exec(rawToken);
    if (!match) throw new CliError(`Invalid role selector: ${rawToken}`);
    const [, roleKey, countText] = match;
    if (seenSelectors.has(roleKey)) continue;
    seenSelectors.add(roleKey);
    parsedTokens.push({ roleKey, countText });
  }
  const tokenMap = new Map(parsedTokens.map(tok => [tok.roleKey, tok]));
  const liveSet = liveRoleIds ?? new Set();
  const seenSet = seenRoleIds ?? liveSet;
  const liveOrdinals = templateId => [...liveSet].map(id => roleOrdinal(templateId, id)).filter(n => n !== null);
  const seenInstances = new Set();
  const expanded = [];
  const maxSeenOrdinal = templateId => {
    const ords = [...seenSet, ...expanded.map(r => r.id)].map(id => roleOrdinal(templateId, id)).filter(n => n !== null);
    return ords.length ? Math.max(...ords) : 0;
  };
  // Identify paired roles (directed anchor OR peer bundle) whose partner is also selected in this launch
  // so their ordinals co-expand instead of producing stray mismatched instances.
  const explicitPaired = new Set();
  const deferredPaired = new Set();
  const bundleLeader = new Map();
  const anchorIsSelected = anchorId => {
    let cur = anchorId;
    const visited = new Set();
    while (cur && !visited.has(cur)) {
      visited.add(cur);
      if (tokenMap.has(cur) || parsedTokens.some(tok => roleOrdinal(cur, tok.roleKey) !== null)) return true;
      const spec = byId.get(cur);
      cur = pairAnchorOf(spec);
    }
    return false;
  };
  for (const tok of parsedTokens) {
    const role = byId.get(tok.roleKey);
    const bundle = pairBundleOf(role);
    if (bundle) {
      explicitPaired.add(role.id);
      if (!bundleLeader.has(bundle)) {
        bundleLeader.set(bundle, tok);
      } else {
        const leaderTok = bundleLeader.get(bundle);
        if (tok.countText !== undefined) {
          const leaderCount = leaderTok.countText === undefined ? 1 : Number(leaderTok.countText);
          if (Number(tok.countText) !== leaderCount) {
            throw new CliError(`Paired bundle role ${role.id} must match ${leaderTok.roleKey}'s count (${leaderCount}); omit =${tok.countText} or pass ${role.id}=${leaderCount}`);
          }
        }
        deferredPaired.add(role.id);
      }
      continue;
    }
    const anchorId = pairAnchorOf(role);
    if (!anchorId) continue;
    explicitPaired.add(role.id);
    if (anchorIsSelected(anchorId)) {
      if (tok.countText !== undefined) {
        const anchorTok = tokenMap.get(anchorId);
        const anchorCount = anchorTok ? (anchorTok.countText === undefined ? 1 : Number(anchorTok.countText)) : null;
        if (anchorCount !== null && Number(tok.countText) !== anchorCount) {
          throw new CliError(`Paired role ${role.id} must match ${anchorId}'s count (${anchorCount}); omit =${tok.countText} or pass ${role.id}=${anchorCount}`);
        }
      }
      deferredPaired.add(role.id);
    }
  }
  for (const { roleKey, countText } of parsedTokens) {
    if (deferredPaired.has(roleKey)) continue;
    if (!byId.has(roleKey)) {
      const scaledTemplate = allowScaledInstance && countText === undefined ? findRoleSpec(preset, roleKey) : null;
      if (!scaledTemplate || scaledTemplate.adhoc) throw new CliError(`Unknown role ${roleKey} in preset ${presetIdValue}`);
      const ord = roleOrdinal(scaledTemplate.id, roleKey);
      if (ord === 1 && liveSet.has(scaledTemplate.id)) {
        const nextOrd = maxSeenOrdinal(scaledTemplate.id) + 1;
        throw new CliError(`Role ${scaledTemplate.id} is already live as ordinal 1; use ${scaledTemplate.id}-${nextOrd} or bare ${scaledTemplate.id} to scale out`);
      }
      if (seenInstances.has(roleKey)) throw new CliError(`Duplicate role instance ${roleKey}`);
      const existingLive = liveOrdinals(scaledTemplate.id).length;
      const addingForTemplate = expanded.filter(r => r.templateId === scaledTemplate.id).length;
      if (existingLive + addingForTemplate + 1 > MAX_ROLE_INSTANCES) {
        throw new CliError(`Role ${scaledTemplate.id} reached the maximum of ${MAX_ROLE_INSTANCES} live instances`);
      }
      seenInstances.add(roleKey);
      expanded.push({ ...scaledTemplate, id: roleKey, templateId: scaledTemplate.id, title: `${scaledTemplate.title} #${ord}` });
      continue;
    }
    const role = byId.get(roleKey);
    const count = countText === undefined ? 1 : Number(countText);
    if (!Number.isInteger(count) || count < 1 || count > MAX_ROLE_INSTANCES) {
      throw new CliError(`Invalid count for role ${roleKey}: expected 1..${MAX_ROLE_INSTANCES}`);
    }
    if (count > 1 && !role.scalable) {
      throw new CliError(`Role ${roleKey} is single-instance only (set scalable: true to launch ${count})`);
    }
    const existingLive = liveOrdinals(role.id).length;
    if (allowScaledInstance && role.scalable && existingLive > 0) {
      if (existingLive + count > MAX_ROLE_INSTANCES) {
        throw new CliError(`Role ${role.id} can add at most ${MAX_ROLE_INSTANCES - existingLive} more instance(s) (max ${MAX_ROLE_INSTANCES})`);
      }
      let nextOrd = maxSeenOrdinal(role.id);
      for (let i = 0; i < count; i++) {
        nextOrd++;
        const instanceId = `${role.id}-${nextOrd}`;
        if (byId.has(instanceId) || seenInstances.has(instanceId)) {
          throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
        }
        seenInstances.add(instanceId);
        expanded.push({ ...role, id: instanceId, templateId: role.id, title: `${role.title} #${nextOrd}` });
      }
      continue;
    }
    if (count === 1) {
      if (seenInstances.has(role.id)) throw new CliError(`Duplicate role instance ${role.id}`);
      seenInstances.add(role.id);
      expanded.push({ ...role, templateId: role.id });
    } else {
      for (let i = 1; i <= count; i++) {
        const instanceId = `${role.id}-${i}`;
        if (byId.has(instanceId) || seenInstances.has(instanceId)) {
          throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
        }
        seenInstances.add(instanceId);
        expanded.push({ ...role, id: instanceId, templateId: role.id, title: `${role.title} #${i}` });
      }
    }
  }
  // Co-expand 1:1 paired roles (directed chains and peer bundles) to match partner ordinals.
  const pairedRoles = presetRoles.filter(r => pairAnchorOf(r));
  const bundleRoles = presetRoles.filter(r => pairBundleOf(r));
  const maxPasses = Math.max(1, pairedRoles.length + bundleRoles.length);
  const coExpandRoleFor = (pRole, srcInst, srcTplId) => {
    const shouldCoExpand = explicitPaired.has(pRole.id)
      || (!noPair && (pRole.default || (allowScaledInstance && liveOrdinals(pRole.id).length > 0)));
    if (!shouldCoExpand) return false;
    const instanceId = pairedInstanceId(pRole.id, srcTplId, srcInst.id);
    if (liveSet.has(instanceId) || seenInstances.has(instanceId)) return false;
    if (instanceId !== pRole.id && byId.has(instanceId)) {
      throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
    }
    const existingLive = liveOrdinals(pRole.id).length;
    const addingForTemplate = expanded.filter(r => r.templateId === pRole.id).length;
    if (existingLive + addingForTemplate + 1 > MAX_ROLE_INSTANCES) {
      throw new CliError(`Role ${pRole.id} reached the maximum of ${MAX_ROLE_INSTANCES} live instances`);
    }
    const ord = roleOrdinal(srcTplId, srcInst.id);
    seenInstances.add(instanceId);
    expanded.push({
      ...pRole,
      id: instanceId,
      templateId: pRole.id,
      title: instanceId === pRole.id ? pRole.title : `${pRole.title} #${ord}`,
    });
    return true;
  };
  for (let pass = 0; pass < maxPasses; pass++) {
    let added = false;
    for (const pRole of bundleRoles) {
      const bundle = pairBundleOf(pRole);
      const srcInstances = expanded.filter(r => {
        const tpl = byId.get(r.templateId ?? r.id);
        return tpl && tpl.id !== pRole.id && pairBundleOf(tpl) === bundle;
      });
      for (const src of srcInstances) {
        if (coExpandRoleFor(pRole, src, src.templateId ?? src.id)) added = true;
      }
    }
    for (const pRole of pairedRoles) {
      const anchorId = pairAnchorOf(pRole);
      const anchorInstances = expanded.filter(r => (r.templateId ?? r.id) === anchorId);
      for (const anc of anchorInstances) {
        if (coExpandRoleFor(pRole, anc, anchorId)) added = true;
      }
    }
    if (!added) break;
  }
  if (liveSet.size + expanded.length > MAX_TOTAL_ROLES) {
    throw new CliError(`Too many role instances (${liveSet.size + expanded.length}); maximum is ${MAX_TOTAL_ROLES}`);
  }
  return expanded;
}

function uniqueTerminalName(prefix, id, usedNames) {
  const raw = `${prefix}${id}`;
  if (raw.length <= 32 && !usedNames.has(raw)) {
    usedNames.add(raw);
    return raw;
  }
  const digest = createHash('sha256').update(id).digest('hex');
  for (let n = 0; n < 16; n++) {
    const suffix = n === 0 ? digest.slice(0, 4) : `${digest.slice(0, 3)}${n.toString(16)}`;
    const candidate = `${raw.slice(0, 27)}-${suffix}`;
    if (!usedNames.has(candidate)) {
      usedNames.add(candidate);
      return candidate;
    }
  }
  throw new CliError(`Could not generate unique terminal name for ${id}`);
}

function planTerminal(row, label, { runId, id, projectRoot, parent, usedNames = new Set() }, extra = {}) {
  const cwd = extra.cwd ?? (label === serverLabel ? resolve(projectRoot, row.cwd) : projectRoot);
  const labels = { [runLabel]: runId, [presetLabel]: id, [label]: row.id, [cwdLabel]: projectRoot };
  if (parent !== null) labels[parentLabel] = parent;
  const name = uniqueTerminalName(`${runId}${label === serverLabel ? '--' : '-'}`, row.id, usedNames);
  const plan = {
    id: row.id, address: null, name, command: null, cwd, labels, reason: row.routeError ?? null,
    ...(extra.worktree ? { worktree: extra.worktree } : {}),
    ...(extra.port ? { port: extra.port } : {}),
    ...(extra.forRole ? { forRole: extra.forRole } : {}),
    ...(extra.extraEnv ? { extraEnv: extra.extraEnv } : {}),
    ...(extra.rawExe ? { rawExe: extra.rawExe } : {}),
  };
  if (plan.reason) return plan;
  const [exe, ...rawArgs] = row.command;
  const args = extra.port ? rawArgs.map(arg => arg.replaceAll('{port}', String(extra.port))) : [...rawArgs];
  const end = args.indexOf('--');
  if (basename(exe) === 'codex' && !args.slice(0, end === -1 ? args.length : end).includes('--no-daemon')) args.unshift('--no-daemon');
  plan.command = [exe, ...args];
  plan.rawExe = exe;
  try { plan.command[0] = resolveExecutable(exe, extra.resolveCwd ?? cwd); } catch (error) { plan.reason = messageOf(error); }
  return plan;
}

export function parseContextUsage(screen) {
  if (typeof screen !== 'string' || !screen.trim()) return null;
  const tail = screen.split(/\r?\n/).slice(-14).join('\n');
  // Pi / Pi-Bolt footer: "76.2%/272k (auto)"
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

function summarizeScreenTail(screen) {
  if (typeof screen !== 'string' || !screen.trim()) return '';
  const meaningful = screen.split(/\r?\n/)
    .map(line => line.trim())
    .filter(line => line && !/^[─━═\-_=│┃┌┐└┘├┤┬┴┼\s]+$/.test(line))
    .slice(-12)
    .slice(-3);
  const joined = oneLine(meaningful.join(' | '));
  return joined.length > 240 ? `...${joined.slice(-237)}` : joined;
}

async function readTerminalScreen(address) {
  try {
    return await hc(['read', address], { timeout: 2000 });
  } catch { return ''; }
}

async function readTerminalTail(address) {
  return summarizeScreenTail(await readTerminalScreen(address));
}

async function spawnTerminal(plan, parent) {
  if (plan.reason) throw new CliError(plan.reason);
  const machine = loadMachineConfigSync();
  const mergedEnv = { ...(machine.env ?? {}), ...(plan.extraEnv ?? {}) };
  const envEntries = Object.entries(mergedEnv)
    .filter(([key]) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(key))
    .map(([key, value]) => `${key}=${value}`);
  const inner = envEntries.length > 0 ? ['/usr/bin/env', ...envEntries, ...plan.command] : plan.command;
  let argv;
  if (process.env.HC_TEAM_NO_LOGIN_SHELL !== '1' && process.platform !== 'win32') {
    const shell = resolveUserShell(machine);
    argv = basename(shell) === 'fish'
      ? [shell, '-l', '-i', '-c', 'exec $argv', '--', ...inner]
      : [shell, '-ilc', 'exec "$@"', 'hc-team', ...inner];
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

async function deliver(address, text) {
  const result = await hcJson(['send', '--json', '--', address, text]).catch(error => {
    if (error.response?.started === false) return error.response;
    throw error;
  });
  if (result.started === false) {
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

async function waitForRole(address) {
  const deadline = Date.now() + 45000;
  let transientBlockedUntil = 0;
  for (let remaining = deadline - Date.now(); remaining > 0; remaining = deadline - Date.now()) {
    const state = await hcJson(['wait', '--json', '--timeout', String(Math.ceil(remaining / 1000)), address], { timeout: remaining + 5000 });
    if (state.reason === 'message') continue;
    if (state.reason === 'status' && ['idle', 'done'].includes(state.status)) return;
    const detail = (state.reason === 'status' ? state.status : state.reason) ?? 'unknown';
    const tail = await readTerminalTail(address);
    if (detail === 'blocked' && /signing in|authenticating|connecting/i.test(tail)) {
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

async function resolveSkillPath(skillName, projectRoot) {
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

async function listOverlayTools(overlayDir) {
  const dir = join(overlayDir, 'tools');
  const names = await readdir(dir).catch(() => []);
  return names
    .filter(name => name !== 'README.md' && !name.startsWith('.'))
    .sort()
    .map(name => join(dir, name));
}

async function writeBrief(role, plan, snapshot, overlayDir, task, parent = null, { projectRoot = plan.cwd, roleServers = [], preset = null, dynamicModels = false, continuation = null, facts = [], waivers = [] } = {}) {
  const runId = plan.labels[runLabel];
  const list = (label, values) => values.length ? `\n## ${label}\n${values.map(value => `- ${value}`).join('\n')}\n` : '';
  const trimmedTask = task.trim();
  const taskSection = trimmedTask || `Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}. Read this brief and any project overlay files so you are ready, then wait without reporting a missing task.`;
  const resolvedSkills = await Promise.all((role.skills ?? []).map(async name => {
    const skillFile = await resolveSkillPath(name, projectRoot);
    return skillFile ? `${name} -> ${skillFile}` : name;
  }));
  const userToolsFile = toolsPath();
  const hasUserTools = Boolean(await statFile(userToolsFile));
  const overlayScripts = await listOverlayTools(overlayDir);
  const sourceOverlayDir = role.sourcePreset ? overlayPath(projectRoot, role.sourcePreset) : null;
  // A project writes only the docs it has content for, so list the ones that exist.
  const overlayDocs = [
    join(overlayDir, 'shared.md'),
    join(overlayDir, 'roles', `${role.templateId ?? role.id}.md`),
    ...(sourceOverlayDir ? [
      join(sourceOverlayDir, 'shared.md'),
      join(sourceOverlayDir, 'roles', `${role.sourceRole ?? role.id}.md`),
    ] : []),
    join(overlayDir, 'tools/README.md'),
  ];
  const existingDocs = (await Promise.all(overlayDocs.map(async file => await statFile(file).catch(() => false) ? file : null))).filter(Boolean);
  const contextFiles = [
    ...(hasUserTools ? [`${userToolsFile} (global CLI playbook)`] : []),
    ...existingDocs,
    ...overlayScripts.map(file => `${file} (helper script)`),
  ];
  const serverLines = roleServers.map(srv => {
    const urlPart = srv.urls?.length ? srv.urls.join(', ') : (srv.port ? `http://127.0.0.1:${srv.port}` : '(discover via hc-team servers)');
    const portPart = srv.port ? `PORT=${srv.port}, ` : '';
    return `${srv.id}: ${urlPart} (${portPart}cwd=${srv.cwd})`;
  });
  const workspaceMeta = plan.worktree
    ? `Worktree: ${plan.cwd}\nMain checkout: ${projectRoot}\n`
    : `Project: ${plan.cwd}\n`;
  const modeLine = role.readOnly
    ? 'Read-only (inspect/report; do not edit project files).'
    : 'Writable (keep edits within task scope).';
  const residentLine = `Resident until \`hc-team stop ${runId}\`${parent ? ` or parent (${parent}) closes` : ''} — stay alive after reporting.${dynamicModels ? ` On quota/rate limit: \`hc-team send parent "quota exhausted: <err>" --kind blocked --run ${runId}\`.` : ''}`;
  let continuationSection = '';
  if (continuation) {
    const isRefresh = continuation.mode === 'refresh';
    const cLines = isRefresh
      ? [
        '\n## Clean Context Refresh (from PO)',
        `Fresh \`${role.id}\` session replacing prior context (${continuation.fromLabel === continuation.toLabel ? continuation.toLabel : `${continuation.fromLabel} -> ${continuation.toLabel}`}${continuation.reason ? `; ${continuation.reason}` : ''}). Rely only on this brief, PO context below, and current workspace files.`,
      ]
      : [
        '\n## Continuation (Model Fallback)',
        `Replacing \`${role.id}\` after model limit/fallback (${continuation.fromLabel} -> ${continuation.toLabel}${continuation.reason ? `; ${continuation.reason}` : ''}). Continue from existing workspace edits and artifacts.`,
      ];
    if (continuation.note) cLines.push(`- Note: ${continuation.note}`);
    if (continuation.contextFile) cLines.push(`- Curated context file: ${continuation.contextFile}`);
    if (continuation.curatedContext) {
      cLines.push('', '### Curated Context from PO', continuation.curatedContext, '');
    }
    if (continuation.handoffPath) cLines.push(`- Previous session tail transcript: ${continuation.handoffPath}`);
    if (continuation.dirtyFiles?.length) {
      cLines.push('- Uncommitted workspace changes:');
      for (const line of continuation.dirtyFiles) cLines.push(`  - \`${line}\``);
    }
    if (continuation.activeSlices?.length) {
      cLines.push('- Active slice(s):');
      for (const s of continuation.activeSlices) {
        const failInfo = Object.entries(s.verdicts ?? {}).filter(([, v]) => v?.verdict === 'fail').map(([by, v]) => `${by}: ${v.summary}`).join('; ');
        cLines.push(`  - \`${s.id}\` (${s.phase}${s.round ? ` r${s.round}` : ''}): ${s.summary}${s.accept ? ` | accept: ${s.accept}` : ''}${s.input ? ` | input: ${s.input}` : ''}${failInfo ? ` | fix: ${failInfo}` : ''}`);
      }
    }
    if (continuation.pendingReviews?.length) {
      cLines.push('- Pending review slice(s):');
      for (const s of continuation.pendingReviews) {
        cLines.push(`  - \`${s.id}\` r${s.round} from \`${s.owner}\`: ${s.summary}${s.accept ? ` | accept: ${s.accept}` : ''}${s.url ? ` | preview: ${s.url}` : ''}${s.diff ? ` | diff: ${s.diff}` : ''}${s.artifact ? ` | artifact: ${s.artifact}` : ''} | \`hc-team send ${s.owner} "<verdict + evidence>" --run ${runId} --slice ${s.id} --verdict pass|fail\``);
      }
    }
    if (continuation.queuedSlices?.length) {
      cLines.push(`- Queued behind active slice: ${continuation.queuedSlices.map(s => `${s.id} (${s.summary})`).join(', ')} (auto-dequeued on \`hc-team ready\`).`);
    }
    if (continuation.lastDirective) {
      cLines.push(`- Last directive: ${continuation.lastDirective}`);
    }
    continuationSection = `${cLines.join('\n')}\n`;
  }
  const sliceWorkflow = !role.verify
    ? [
      '\n## Async slice workflow',
      `- \`[parent/handoff S<n>]\` gives one slice + \`accept:\` check${role.after?.length ? ' (+ `input:` from upstream)' : ''}.`,
      ...(role.readOnly
        ? [`- Write your artifact to \`out:\` (outside checkout), then run \`hc-team ready S<n> "<summary>" --artifact <path> --next-accept "<downstream check>" --run ${runId}\`.`]
        : [`- Verify the slice, then run \`hc-team ready S<n> "<route & how to verify>" --run ${runId}\` (\`--no-preview\`, \`--artifact <path>\`, \`--next-accept "<check>"\`, or \`-- <pathspec>...\`).`]),
      `- \`hc-team ready\` snapshots diffs/artifacts, auto-routes to reviewers/downstream (no manual relay), and prints your next queued slice — start it immediately.`,
      `- On \`[review S<n> fail ← <role>]\`, fix and re-run \`hc-team ready S<n> "<what changed>" --run ${runId}\`.`,
    ].join('\n') + '\n'
    : [
      '\n## Async verification workflow',
      `- On \`[S<n> r<k> ← <author>]\`, check that slice against its \`accept:\`, \`preview:\`, \`diff:\`, and/or \`artifact:\`.`,
      `- Reply per slice via \`hc-team send <author> "<verdict + evidence>" --run ${runId} --slice S<n> --verdict pass|fail\` (report blocking failures immediately; don't batch or duplicate to parent — CLI settles automatically).`,
      `- Attach \`--human "<blocker>"\` only for external human-only gates (auth/SSO/secrets/OS permissions).`,
    ].join('\n') + '\n';
  const pairLines = [];
  const tplId = role.templateId ?? role.id;
  const anchorId = pairAnchorOf(role);
  if (anchorId) {
    const partnerInst = pairedInstanceId(anchorId, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: ${role.verify ? `review ONLY \`${partnerInst}\`'s slices.` : `take over ONLY \`${partnerInst}\`'s slices.`}`);
  }
  const bundle = pairBundleOf(role);
  if (bundle) {
    const peers = (preset?.roles ?? [])
      .filter(r => r.id !== tplId && pairBundleOf(r) === bundle)
      .map(r => `\`${pairedInstanceId(r.id, tplId, role.id)}\``);
    if (peers.length) {
      pairLines.push(`Peer 1:1 bundle \`${bundle}\`: co-scaled with ${peers.join(', ')}.`);
    }
  }
  for (const child of (preset?.roles ?? []).filter(r => pairAnchorOf(r) === tplId)) {
    const partnerInst = pairedInstanceId(child.id, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: \`hc-team ready\` routes ONLY to \`${partnerInst}\`.`);
  }
  const pairSection = pairLines.length ? `\n## 1:1 Pair\n${pairLines.map(l => `- ${l}`).join('\n')}\n` : '';
  const isAdvisorRole = tplId === 'advisor' || role.id === 'advisor';
  const decisionLine = isAdvisorRole
    ? `- Decisions (advisor): you own imp 4–8 (0–3 PO, 9–10 user via PO). Log each decision you settle once via \`hc-team decision log "<topic>" --importance <4-8> --decision "<chosen>" --why "<reason>" --run ${runId}\`.\n`
    : `- Decisions: settle imp 0–2 internal details yourself; escalate imp ≥3 choices via \`hc-team send parent "<topic>" --kind ask --run ${runId}\`. Queue \`hc-team human add "<summary>" --category <auth|secret|permission|verify> --action "<step>" --impact "<skipped>" [--slice S#] [--url <url>] --run ${runId}\` only for external human-only gates (auth/SSO/secrets/OS permissions).\n`;
  // Prefix-cache friendly ordering (RelayCaching / SwarmKV / Prompt Cache best practice):
  // Immutable role/project prefix comes FIRST so every slice & refresh shares the identical KV prefix;
  // dynamic run facts, waivers, continuation, and current task come LAST.
  const factsLines = (facts ?? []).filter(f => f.active !== false).map(f => `${f.id}${f.key ? ` [${f.key}]` : ''}${f.scope ? ` (${f.scope})` : ''}: ${oneLine(f.summary)}`);
  const waiverLines = (waivers ?? []).filter(w => w.active !== false).map(w => `${w.id} (${w.ownerSlice ?? 'run'}): \`${w.pattern}\` — ${oneLine(w.reason)}`);
  const brief = `# ${role.title} (${role.id})\n\nRun: ${runId}\n${workspaceMeta}Preset snapshot: ${snapshot}\nMode: ${modeLine}\nLifecycle: ${residentLine}\n`
    + `\n## Role instructions\n${role.instructions}\n`
    + pairSection
    + sliceWorkflow
    + list('Servers', serverLines)
    + list('Tools', role.tools ?? [])
    + list('Skills', resolvedSkills)
    + list('Ownership', role.owns)
    + list('Talks to', role.talksTo) + list('Checkpoints', role.checkpoints)
    + list('Context files', contextFiles)
    + `\n## Coordination\n- Message parent/peers: \`hc-team send <role|parent> "<summary>" --run ${runId} --kind <handoff|result|review|blocked|ask>\` · Silent progress: \`hc-team report "<note>" --run ${runId}\` · Blackboard: \`hc-team board ${runId} --json\` · URLs: \`hc-team servers --run ${runId}\`.\n`
    + decisionLine
    + list('Verified Run Facts', factsLines)
    + list('Active Gate Waivers', waiverLines)
    + continuationSection
    + `\n## Task\n${taskSection}\n`;
  await writeFile(plan.briefPath, brief, { flag: 'wx', mode: 0o600 });
}

async function waitForServers(plans, root) {
  const pending = new Map(plans.filter(plan => plan.address && !plan.reason).map(plan => [plan.address, plan]));
  if (!pending.size) return;
  const deadline = Date.now() + 15000;
  const timer = new AbortController();
  const expired = delay(15000, null, { signal: timer.signal });
  let scanFailure;
  try {
    while (pending.size && Date.now() < deadline) {
      const result = await Promise.race([
        listTerminals().then(terminals => scanServers(terminals, { runId: plans[0].labels[runLabel], raw: true }))
          .catch(error => ({ error })),
        expired,
      ]);
      if (result === null) break;
      if (result.error) {
        scanFailure = `server scan failed: ${oneLine(messageOf(result.error))}`;
        break;
      }
      for (const [address, plan] of pending) {
        if (result.listenersByTerminal[address]?.length) {
          plan.ready = true;
          plan.urls = result.byTerminal[address]?.map(row => row.url) ?? [];
          pending.delete(address);
        }
      }
      if (pending.size) await delay(Math.max(0, Math.min(500, deadline - Date.now())));
    }
  } finally {
    timer.abort();
  }
  for (const plan of pending.values()) {
    plan.reason = scanFailure ?? 'no listening socket found';
    process.stderr.write(`Warning: ${plan.name} (${root}): ${plan.reason}\n`);
  }
}

const ROUND_CAP = 3;
const MAX_ARTIFACT_BYTES = 5 * 1024 * 1024;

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

export function routeTargets(preset, authorId, liveIds = new Set()) {
  const roles = preset?.roles ?? [];
  const presetIds = new Set(roles.map(r => r.id));
  const authorSpec = findRoleSpec(preset, authorId);
  const authorTemplateId = authorSpec?.id ?? authorId;
  const authorOrd = roleOrdinal(authorTemplateId, authorId);
  const reviewers = [];
  const missingReviewers = [];
  const reviewsAuthor = spec => {
    const eff = effAfter(spec, presetIds);
    return eff.length > 0 ? eff.includes(authorTemplateId) : !authorSpec?.readOnly;
  };
  const liveReviewerSpecs = new Set();
  for (const rid of [...liveIds].sort()) {
    if (rid === authorId) continue;
    const spec = findRoleSpec(preset, rid);
    if (!spec?.verify) continue;
    if (!reviewsAuthor(spec)) continue;
    liveReviewerSpecs.add(spec.id);
    if (spec.paired) {
      const revOrd = roleOrdinal(spec.id, rid);
      if (revOrd !== null && authorOrd !== null && revOrd === authorOrd) reviewers.push(rid);
    } else {
      reviewers.push(rid);
    }
  }
  for (const spec of roles) {
    if (!spec.verify || !spec.paired || pairAnchorOf(spec) !== authorTemplateId) continue;
    const expectedId = pairedInstanceId(spec.id, authorTemplateId, authorId);
    const hasPairedLive = [...liveIds].some(rid => roleOrdinal(spec.id, rid) === authorOrd);
    if (!hasPairedLive) missingReviewers.push(expectedId);
  }
  // Shared verify roles the preset points at this author but that are not running. Empty together
  // with the lists above means no role in the preset ever reviews this author.
  const absentReviewers = roles
    .filter(spec => spec.verify && !spec.paired && spec.id !== authorTemplateId && reviewsAuthor(spec) && !liveReviewerSpecs.has(spec.id))
    .map(spec => spec.id);
  const liveTakers = [];
  const missingTakers = [];
  const reporters = [];
  // Live analysis roles take over along the run's default workflow, not only along `after`.
  const { intakeAfter } = runWorkflow(preset, liveIds);
  for (const spec of roles) {
    if (spec.verify || spec.id === authorTemplateId) continue;
    if (isReportRole(spec)) {
      const liveInstances = isReportRole(authorSpec) ? [] : [...liveIds].filter(id => findRoleSpec(preset, id)?.id === spec.id).sort();
      if (liveInstances.length) reporters.push({ spec, liveInstances });
      continue;
    }
    const eff = intakeAfter.get(spec.id) ?? effAfter(spec, presetIds);
    if (!eff.includes(authorTemplateId)) continue;
    const liveInstances = [...liveIds]
      .filter(id => {
        if (id === authorId) return false;
        const ord = roleOrdinal(spec.id, id);
        if (ord === null || (ord !== 1 && !spec.scalable)) return false;
        if (spec.paired) return authorOrd !== null && ord === authorOrd;
        return true;
      })
      .sort();
    if (liveInstances.length) liveTakers.push({ spec, liveInstances });
    else missingTakers.push(spec.paired ? pairedInstanceId(spec.id, authorTemplateId, authorId) : spec.id);
  }
  return { reviewers, missingReviewers, absentReviewers, liveTakers, missingTakers, reporters };
}

export function describePresetFlow(roles = []) {
  const allIds = new Set(roles.map(r => r.id));
  const byId = new Map(roles.map(r => [r.id, r]));
  const reporters = roles.filter(isReportRole).map(r => r.id);
  const workRoles = roles.filter(r => !r.verify && !isReportRole(r));
  const reviewersOf = id => {
    const spec = byId.get(id);
    return roles
      .filter(r => r.verify && r.id !== id)
      .filter(r => {
        const eff = effAfter(r, allIds);
        return eff.length > 0 ? eff.includes(id) : !spec?.readOnly;
      });
  };
  const takersOf = id => workRoles.filter(r => r.id !== id && effAfter(r, allIds).includes(id));
  const hasUpstream = id => effAfter(byId.get(id), allIds).length > 0;
  const chains = [];
  const loose = [];
  const roots = workRoles.filter(r => !hasUpstream(r.id));
  const visited = new Set();
  const formatNode = id => {
    const spec = byId.get(id);
    const revs = reviewersOf(id);
    if (!revs.length) return id;
    const labels = revs.map(r => (r.paired ? `1:1 ${r.id}` : spec?.scalable ? `N:1 ${r.id}` : r.id));
    return `${id} [${labels.join(' · ')}]`;
  };
  function walk(id, prefix) {
    visited.add(id);
    const nodeText = formatNode(id);
    const nexts = takersOf(id);
    const hasRevs = reviewersOf(id).length > 0;
    const cur = prefix ? `${prefix}${nodeText}` : nodeText;
    if (!nexts.length) {
      if (prefix || hasRevs) chains.push(cur);
      else loose.push(id);
      return;
    }
    for (const nxt of nexts) {
      const arrow = nxt.paired ? (hasRevs ? ' ✓1:1→ ' : ' 1:1→ ') : (hasRevs ? ' ✓→ ' : ' → ');
      walk(nxt.id, `${cur}${arrow}`);
    }
  }
  for (const r of roots) walk(r.id, '');
  for (const r of workRoles) if (!visited.has(r.id)) walk(r.id, '');
  return { chains, loose, reporters };
}

// Every launched role has a place in the default workflow, so the PO never treats a role it was
// given as optional. Pass the launched roles; `presetIds` keeps explicit `after` edges to roles that
// are not launched. Read-only roles that no `after` connects form the analysis stage, in preset
// order: new work starts at the first one (`head`), or, when the pipeline opens with a read-only
// lead such as an investigator, it follows that lead. Each analysis role passes its result to the
// next, and the last returns to the PO, who splits it into slices for the `entry` roles. A report
// role closes every finished slice.
export function defaultWorkflow(roles = [], presetIds = null) {
  const flow = describePresetFlow(roles);
  const byId = new Map(roles.map(r => [r.id, r]));
  const ids = presetIds ?? new Set(byId.keys());
  const intake = flow.loose.filter(id => {
    const spec = byId.get(id);
    return spec.readOnly && !spec.adhoc && !pairBundleOf(spec) && effAfter(spec, ids).length === 0;
  });
  const liveIds = new Set(byId.keys());
  const build = roles.filter(r => !r.verify && !isReportRole(r) && !intake.includes(r.id));
  const entry = build.filter(r => effAfter(r, liveIds).length === 0).map(r => r.id);
  const leads = entry.filter(id => byId.get(id).readOnly && build.some(r => r.id !== id && effAfter(r, liveIds).includes(id)));
  const intakeAfter = new Map(intake.map((id, i) => [id, i ? [intake[i - 1]] : leads]));
  return {
    chains: flow.chains,
    loose: flow.loose.filter(id => !intake.includes(id)),
    reporters: flow.reporters,
    intake,
    intakeAfter,
    head: intake.length && !leads.length ? intake[0] : null,
    leads,
    entry,
  };
}

// The default workflow over the run's live role instances.
function runWorkflow(preset, liveIds) {
  const templateOf = id => (preset?.roles ? findRoleSpec(preset, id)?.id : undefined);
  const liveTemplates = new Set([...liveIds].map(templateOf).filter(Boolean));
  const roles = (preset?.roles ?? []).filter(r => liveTemplates.has(r.id));
  const wf = defaultWorkflow(roles, new Set((preset?.roles ?? []).map(r => r.id)));
  const instancesOf = tid => [...liveIds].filter(id => templateOf(id) === tid).sort();
  return { ...wf, instancesOf, entryInstances: wf.entry.flatMap(instancesOf) };
}

// PO-facing lines for the run's default workflow.
function workflowLines(wf) {
  const path = wf.intake.join(' → ');
  return [
    ...(wf.head ? [`- New work → ${path} → you: split the result into slices for ${wf.entryInstances.join(', ') || 'a writer you add'} with \`--upstream S<n>\``] : []),
    ...wf.chains.map(c => `- ${c}`),
    ...(wf.intake.length && !wf.head ? [`- ${wf.leads.join(', ')} ready → ${path} (beside the pipeline) → you`] : []),
    ...(wf.loose.length ? [`- Also takes slices: ${wf.loose.join(', ')}`] : []),
    ...(wf.reporters.length ? [`- Every finished slice ⇒ ${wf.reporters.join(', ')} (auto report)`] : []),
  ];
}

// PO rule for the start of new work: the analysis head when there is one, else the writers.
function intakeRule(wf, runId, writerExample) {
  if (!wf.head) return null;
  const rest = wf.intake.slice(1);
  return `New work starts at \`${wf.head}\`: send each new user request to \`${wf.head}\` first with \`hc-team send ${wf.head} "<request>" --accept "<what the analysis must settle>" --run ${runId}\`. ${rest.length ? `Its result passes to ${rest.join(' → ')} automatically, and the last result` : 'Its result'} comes back to you; split it into small, verifiable slices for ${wf.entryInstances.join(', ') || writerExample} with \`hc-team send ${writerExample} "<slice goal>" --accept "<observable check>" --upstream S<n> --run ${runId}\`.`;
}

function pairRelation(preset, aId, bId) {
  const aSpec = findRoleSpec(preset, aId);
  const bSpec = findRoleSpec(preset, bId);
  if (!aSpec || !bSpec || aSpec.id === bSpec.id) return null;
  if (pairAnchorOf(aSpec) === bSpec.id || pairAnchorOf(bSpec) === aSpec.id
    || (pairBundleOf(aSpec) && pairBundleOf(aSpec) === pairBundleOf(bSpec))) {
    const aOrd = roleOrdinal(aSpec.id, aId), bOrd = roleOrdinal(bSpec.id, bId);
    return { matched: aOrd !== null && bOrd !== null && aOrd === bOrd, expectedForA: pairedInstanceId(bSpec.id, aSpec.id, aId) };
  }
  return null;
}

function isAfterConnected(preset, fromId, toId) {
  const presetIds = new Set((preset?.roles ?? []).map(r => r.id));
  const fromSpec = findRoleSpec(preset, fromId);
  const toSpec = findRoleSpec(preset, toId);
  if (!fromSpec || !toSpec) return false;
  const pair = pairRelation(preset, fromId, toId);
  if (pair) return pair.matched;
  return effAfter(fromSpec, presetIds).includes(toSpec.id) || effAfter(toSpec, presetIds).includes(fromSpec.id);
}

async function totalPathBytes(target) {
  const st = await stat(target);
  if (st.isFile()) return st.size;
  if (!st.isDirectory()) return 0;
  let sum = 0;
  for (const name of await readdir(target)) {
    sum += await totalPathBytes(join(target, name));
    if (sum > MAX_ARTIFACT_BYTES) return sum;
  }
  return sum;
}

async function snapshotArtifact(srcPath, destDir, cwd) {
  const resolved = isAbsolute(srcPath) ? srcPath : resolve(cwd, srcPath);
  let st;
  try { st = await stat(resolved); } catch {
    throw new CliError(`Artifact not found: ${resolved}`);
  }
  const bytes = await totalPathBytes(resolved);
  if (bytes === 0) throw new CliError(`Artifact is empty: ${resolved}`);
  if (bytes > MAX_ARTIFACT_BYTES) throw new CliError(`Artifact exceeds 5MB limit (${bytes} bytes): ${resolved}`);
  await mkdir(destDir, { recursive: true });
  const dest = join(destDir, basename(resolved));
  await cp(resolved, dest, { recursive: true });
  return dest;
}

function pickTakerInstance(liveInstances, slices) {
  const activeCount = id => slices.filter(s => s.owner === id && s.state === 'active').length;
  const queuedCount = id => slices.filter(s => s.owner === id && s.state === 'queued').length;
  return [...liveInstances].sort((a, b) =>
    activeCount(a) - activeCount(b) || queuedCount(a) - queuedCount(b) || a.localeCompare(b))[0];
}

function buildSliceHandoffText({ sliceId, summary, accept, runId, runDir, roleSpec, artifact, input, hasTakers }) {
  const parts = [`[parent/handoff ${sliceId}] ${summary}`];
  if (artifact) parts.push(`(artifact: ${artifact})`);
  if (input) parts.push(`| input: ${input}`);
  parts.push(`| accept: ${accept}`);
  const nextAcceptFlag = hasTakers ? ' --next-accept "<downstream check>"' : '';
  if (roleSpec?.readOnly) {
    const outPath = join(runDir, 'slices', sliceId, 'output.md');
    parts.push(`| out: ${outPath} (outside project checkout)`);
    parts.push(`| When done: hc-team ready ${sliceId} "<summary>" --artifact ${outPath}${nextAcceptFlag} --run ${runId} (do not report to parent first)`);
  } else {
    parts.push(`| When done: hc-team ready ${sliceId} "<route & how to verify>"${nextAcceptFlag} --run ${runId} (do not report to parent first)`);
  }
  return parts.join(' ');
}

function formatRoleHint(spec) {
  const parts = [spec?.title ?? ''];
  if (spec?.verify) parts.push('verify');
  if (spec?.readOnly) parts.push('read-only');
  if (spec?.owns?.length) parts.push(`owns ${spec.owns.join(', ')}`);
  const anchor = pairAnchorOf(spec);
  if (anchor) parts.push(`1:1 ↔ ${anchor}`);
  else if (spec?.scalable) parts.push('scalable');
  return parts.filter(Boolean).join(' · ');
}

export function parseDiffNumstat(text = '') {
  let files = 0;
  let insertions = 0;
  let deletions = 0;
  for (const line of String(text).split(/\r?\n/)) {
    if (!line.trim()) continue;
    const parts = line.split('\t');
    if (parts.length < 3) continue;
    files++;
    if (parts[0] !== '-') insertions += Number(parts[0]) || 0;
    if (parts[1] !== '-') deletions += Number(parts[1]) || 0;
  }
  const large = files > 8 || (insertions + deletions) > 300;
  const summary = `${files} ${files === 1 ? 'file' : 'files'}, +${insertions}/-${deletions}`;
  return { files, insertions, deletions, summary, large };
}

function parseGitPatchStat(diffText = '') {
  const files = new Set();
  let insertions = 0;
  let deletions = 0;
  let inHunk = false;
  for (const line of String(diffText).split(/\r?\n/)) {
    if (line.startsWith('diff --git ')) {
      inHunk = false;
      const match = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      if (match) files.add(match[2]);
    } else if (line.startsWith('@@ ')) {
      inHunk = true;
    } else if (inHunk) {
      if (line.startsWith('+') && !line.startsWith('+++')) insertions++;
      else if (line.startsWith('-') && !line.startsWith('---')) deletions++;
    }
  }
  const fileCount = files.size;
  const large = fileCount > 8 || (insertions + deletions) > 300;
  const summary = `${fileCount} ${fileCount === 1 ? 'file' : 'files'}, +${insertions}/-${deletions}`;
  return { files: fileCount, insertions, deletions, summary, large };
}

export function parseHumanOptions(raw) {
  if (raw == null) return [];
  const list = [];
  const normalizeEntry = (entry, idx) => {
    const fallbackId = String.fromCharCode(65 + (idx % 26));
    if (entry && typeof entry === 'object') {
      const label = String(entry.label ?? entry.title ?? entry.name ?? '').trim();
      if (!label) return null;
      const id = String(entry.id ?? fallbackId).trim() || fallbackId;
      const detail = typeof entry.detail === 'string' && entry.detail.trim() ? entry.detail.trim() : null;
      return { id, label, ...(detail ? { detail } : {}) };
    }
    const text = String(entry ?? '').trim();
    if (!text) return null;
    const idMatch = /^([A-Za-z0-9]{1,8})\s*[:)]\s+(.+)$/.exec(text);
    const id = idMatch ? idMatch[1] : fallbackId;
    const body = (idMatch ? idMatch[2] : text).trim();
    const sepMatch = /\s+(?:—|--|::)\s+/.exec(body);
    const label = (sepMatch ? body.slice(0, sepMatch.index) : body).trim();
    const detail = sepMatch ? body.slice(sepMatch.index + sepMatch[0].length).trim() : null;
    if (!label) return null;
    return { id, label, ...(detail ? { detail } : {}) };
  };
  if (Array.isArray(raw)) {
    raw.forEach((entry, idx) => {
      const norm = normalizeEntry(entry, idx);
      if (norm) list.push(norm);
    });
    return list;
  }
  const str = String(raw).trim();
  if (!str) return [];
  if (str.startsWith('[')) {
    let parsed;
    try { parsed = JSON.parse(str); } catch { throw new CliError('Invalid JSON in --options'); }
    if (!Array.isArray(parsed)) throw new CliError('--options JSON must be an array');
    return parseHumanOptions(parsed);
  }
  str.split(/\s*\|\s*/).forEach((chunk, idx) => {
    const norm = normalizeEntry(chunk, idx);
    if (norm) list.push(norm);
  });
  return list;
}

export function deriveHumanItems(events = []) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event !== 'object') continue;
    if (event.kind === 'human-need' && typeof event.humanId === 'string' && humanIdPattern.test(event.humanId)) {
      const sliceVal = typeof event.slice === 'string' && sliceIdPattern.test(event.slice) ? event.slice : null;
      const opts = Array.isArray(event.options) ? parseHumanOptions(event.options) : [];
      const existing = map.get(event.humanId);
      if (existing && !existing.resolved) {
        if (sliceVal && !existing.slices.includes(sliceVal)) existing.slices.push(sliceVal);
        if (!existing.slice && sliceVal) existing.slice = sliceVal;
        if (event.summary) existing.summary = event.summary;
        if (humanCategories.has(event.category) && (event.category !== 'other' || existing.category === 'other')) {
          existing.category = event.category;
        }
        if (event.context) existing.context = event.context;
        if (opts.length) existing.options = opts;
        if (event.recommend) existing.recommend = event.recommend;
        if (event.resume) existing.resume = event.resume;
        if (event.resumeFile) existing.resumeFile = event.resumeFile;
        if (event.action) existing.action = event.action;
        if (event.impact) existing.impact = event.impact;
        if (event.url) existing.url = event.url;
        if (event.artifact) existing.artifact = event.artifact;
        if (Number.isInteger(event.importance)) existing.importance = event.importance;
        if (event.dedupeKey) existing.dedupeKey = event.dedupeKey;
        existing.updatedAt = event.ts ?? existing.updatedAt;
      } else {
        map.set(event.humanId, {
          id: event.humanId,
          category: humanCategories.has(event.category) ? event.category : 'other',
          importance: Number.isInteger(event.importance) ? event.importance : null,
          summary: event.summary ?? '',
          context: event.context ?? null,
          options: opts,
          recommend: event.recommend ?? null,
          resume: event.resume ?? null,
          resumeFile: event.resumeFile ?? null,
          action: event.action ?? null,
          impact: event.impact ?? null,
          from: event.from ?? null,
          slice: sliceVal,
          slices: sliceVal ? [sliceVal] : [],
          dedupeKey: typeof event.dedupeKey === 'string' && event.dedupeKey.trim() ? event.dedupeKey.trim() : null,
          url: event.url ?? null,
          artifact: event.artifact ?? null,
          createdAt: event.ts ?? null,
          updatedAt: event.ts ?? null,
          resolved: false,
          dismissed: false,
          resolvedAt: null,
          resolvedBy: null,
          choice: null,
          resolution: null,
        });
      }
      continue;
    }
    if (event.kind === 'human-resolve' && typeof event.humanId === 'string') {
      const item = map.get(event.humanId);
      if (item && !item.resolved) {
        item.resolved = true;
        item.dismissed = Boolean(event.dismissed);
        item.resolvedAt = event.ts ?? null;
        item.resolvedBy = event.from ?? 'human';
        item.choice = typeof event.choice === 'string' && event.choice.trim() ? event.choice.trim() : null;
        item.resolution = event.summary ?? null;
        item.updatedAt = event.ts ?? item.updatedAt;
      }
    }
  }
  return [...map.values()];
}

function nextHumanId(items) {
  let max = 0;
  for (const item of items) {
    const num = Number(item.id.slice(1));
    if (Number.isInteger(num) && num > max) max = num;
  }
  return `H${max + 1}`;
}

function parseImportance(raw, { required = false } = {}) {
  if (raw === undefined || raw === null || String(raw).trim() === '') {
    if (required) throw new CliError('Decision requires --importance <0-10>');
    return null;
  }
  const text = String(raw).trim();
  if (!/^\d+$/.test(text)) throw new CliError(`Invalid --importance: ${raw}; expected integer 0..10`);
  const n = Number(text);
  if (!Number.isInteger(n) || n < 0 || n > 10) {
    throw new CliError(`Invalid --importance: ${raw}; expected integer 0..10`);
  }
  return n;
}

export function decisionRoutingFor(roles = []) {
  const hasAdvisor = Array.isArray(roles) && roles.some(r => {
    if (!r) return false;
    if (typeof r === 'object') {
      if (r.quotaExhausted) return false;
      if (r.state && r.state !== 'live') return false;
    }
    const id = typeof r === 'string' ? r : (r.templateId ?? r.id);
    return id === 'advisor' || (typeof r === 'object' && r.id === 'advisor');
  });
  return hasAdvisor
    ? { hasAdvisor: true, poMax: 3, advisorMin: 4, advisorMax: 8, userMin: 9, logMin: DECISION_LOG_MIN_IMPORTANCE }
    : { hasAdvisor: false, poMax: 7, advisorMin: null, advisorMax: null, userMin: 8, logMin: DECISION_LOG_MIN_IMPORTANCE };
}

function formatDecisionTierSummary(roles) {
  const r = decisionRoutingFor(roles);
  return r.hasAdvisor
    ? `imp 0–${r.poMax} PO · ${r.advisorMin}–${r.advisorMax} \`advisor\` · ${r.userMin}–10 user`
    : `imp 0–${r.poMax} PO · ${r.userMin}–10 user`;
}

function formatDecisionPolicyLine(roles, runId, { withCommand = true, conditional = false } = {}) {
  const r = decisionRoutingFor(roles);
  const rubric = ' (0–2 trivial/reversible · 3–8 internal tradeoff · 9–10 user-facing/irreversible)';
  if (conditional) {
    return `Decisions${rubric}: with live \`advisor\`, 0–3 PO / 4–8 \`advisor\` / 9–10 user; without \`advisor\`, 0–7 PO / 8–10 user. Settling owner logs every imp ≥3 once (\`hc-team decision log\`; \`human add\` auto-logs user choices → \`decisions.md\`).`;
  }
  const tierPrefix = r.hasAdvisor
    ? `Decisions (advisor live): ${formatDecisionTierSummary(roles)}`
    : `Decisions (no advisor): ${formatDecisionTierSummary(roles)}`;
  const logPart = withCommand
    ? ` Settling owner logs imp ≥3 once via \`hc-team decision log "<topic>" --importance <3-${r.userMin - 1}> --decision "<chosen>" --why "<reason>" --run ${runId}\` (\`decisions.md\`).`
    : ' Settling owner logs imp ≥3 once (`hc-team decision log` → `decisions.md`).';
  return `${tierPrefix} (\`hc-team human add\`).${logPart}`;
}

export function deriveDecisions(events = []) {
  const explicit = [];
  const linkedHumanIds = new Set();
  let seq = 0;
  for (const event of events) {
    if (!event || typeof event !== 'object') continue;
    if (event.kind === 'decision' && typeof event.decisionId === 'string' && decisionIdPattern.test(event.decisionId)) {
      const imp = Number.isInteger(event.importance) ? event.importance : DECISION_LOG_MIN_IMPORTANCE;
      if (imp < DECISION_LOG_MIN_IMPORTANCE) continue;
      const humanId = typeof event.humanId === 'string' && humanIdPattern.test(event.humanId) ? event.humanId : null;
      if (humanId) linkedHumanIds.add(humanId);
      const fromNorm = event.from === 'parent' ? 'po' : (event.from ?? 'po');
      const decidedBy = typeof event.decidedBy === 'string' && event.decidedBy.trim() ? event.decidedBy.trim() : fromNorm;
      explicit.push({
        id: event.decisionId,
        source: 'decision',
        importance: imp,
        decidedBy,
        loggedBy: fromNorm,
        status: 'decided',
        summary: event.summary ?? '',
        decision: event.decision ?? '',
        rationale: event.rationale ?? null,
        options: event.options ?? null,
        slice: typeof event.slice === 'string' && sliceIdPattern.test(event.slice) ? event.slice : null,
        humanId,
        from: event.from ?? null,
        ts: event.ts ?? null,
        _order: seq++,
      });
    }
  }
  const humanItems = deriveHumanItems(events);
  const fromHuman = [];
  for (const item of humanItems) {
    if (linkedHumanIds.has(item.id) && item.dismissed) continue;
    if (item.category !== 'decision') continue;
    if (Number.isInteger(item.importance) && item.importance < DECISION_LOG_MIN_IMPORTANCE) continue;
    const chosenOpt = item.choice && Array.isArray(item.options)
      ? item.options.find(o => o.id.toLowerCase() === String(item.choice).toLowerCase())
      : null;
    const decisionText = !item.resolved
      ? null
      : item.dismissed
        ? (item.resolution ?? null)
        : chosenOpt
          ? `[${chosenOpt.id}] ${chosenOpt.label}${item.resolution && item.resolution !== `${chosenOpt.id}: ${chosenOpt.label}` && item.resolution !== chosenOpt.label ? ` — ${item.resolution}` : ''}`
          : item.choice
            ? `[${item.choice}] ${item.resolution ?? ''}`.trim()
            : (item.resolution ?? null);
    const decidedBy = item.dismissed
      ? (item.resolvedBy === 'parent' ? 'po' : (item.resolvedBy ?? 'po'))
      : (item.resolved && item.resolvedBy === 'parent')
        ? 'human (via po)'
        : 'human';
    const rationaleParts = [
      item.context ? item.context : null,
      item.recommend ? `recommend: ${item.recommend}` : null,
    ].filter(Boolean);
    fromHuman.push({
      id: item.id,
      source: 'human',
      importance: Number.isInteger(item.importance) ? item.importance : null,
      decidedBy,
      loggedBy: item.from === 'parent' ? 'po' : (item.from ?? 'po'),
      status: item.resolved ? (item.dismissed ? 'dismissed' : 'decided') : 'pending',
      summary: item.summary ?? '',
      decision: decisionText,
      rationale: rationaleParts.length ? rationaleParts.join(' · ') : null,
      options: item.options?.length ? item.options.map(o => `${o.id}: ${o.label}${o.detail ? ` — ${o.detail}` : ''}`).join(' | ') : null,
      slice: item.slice ?? null,
      humanId: item.id,
      from: item.from ?? null,
      ts: item.resolvedAt ?? item.createdAt ?? null,
      _order: seq++,
    });
  }
  const parseTs = ts => {
    if (!ts) return 0;
    const ms = Date.parse(ts);
    return Number.isFinite(ms) ? ms : 0;
  };
  return [...explicit, ...fromHuman]
    .sort((a, b) => (parseTs(a.ts) - parseTs(b.ts)) || (a._order - b._order))
    .map(({ _order, ...entry }) => entry);
}

function nextDecisionId(events) {
  let max = 0;
  for (const event of events) {
    if (event?.kind === 'decision' && typeof event.decisionId === 'string' && decisionIdPattern.test(event.decisionId)) {
      const n = Number(event.decisionId.slice(1));
      if (Number.isInteger(n) && n > max) max = n;
    }
  }
  return `D${max + 1}`;
}

export function renderDecisionsMarkdown(decisions, { runId, presetId = null } = {}) {
  const esc = s => oneLine(String(s ?? '')).replaceAll('|', '\\|');
  const shortTime = ts => {
    if (!ts) return '-';
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return String(ts);
    return d.toISOString().slice(0, 16).replace('T', ' ');
  };
  const statusKo = st => (st === 'pending' ? '대기 중' : st === 'dismissed' ? '철회' : '확정');
  const impText = imp => (Number.isInteger(imp) ? `${imp}/10` : '-');
  const actorLabel = d => (d.source === 'decision' && d.loggedBy && d.loggedBy !== d.decidedBy
    ? `${d.decidedBy} (logged by ${d.loggedBy})`
    : d.decidedBy);
  const decisionDisplay = d => {
    if (d.decision) return d.decision;
    if (d.status === 'pending') return '(사용자 결정 대기)';
    if (d.status === 'dismissed') return '철회됨';
    return '확정';
  };
  const lines = [
    `# Decision Log · ${presetId ?? 'team'} · #${runId}`,
    '',
    '> 중요도 3 이상 결정 로그 (단일 원본: `events.jsonl`, UTC)',
    '',
    '| ID | 시각 (UTC) | 중요도 | 결정 주체 | 상태 | 슬라이스 | 안건 | 결정 내용 |',
    '| --- | --- | --- | --- | --- | --- | --- | --- |',
    ...decisions.map(d => `| ${d.id} | ${shortTime(d.ts)} | ${impText(d.importance)} | ${esc(actorLabel(d))} | ${statusKo(d.status)} | ${d.slice ?? '-'} | ${esc(d.summary)} | ${esc(decisionDisplay(d))} |`),
    '',
    '## 상세 내역',
    '',
  ];
  for (const d of decisions) {
    lines.push(`### ${d.id} · [중요도 ${impText(d.importance)} · ${actorLabel(d)} · ${statusKo(d.status)}] ${oneLine(d.summary)}`);
    lines.push(`- **결정**: ${oneLine(decisionDisplay(d))}`);
    if (d.rationale) lines.push(`- **근거/맥락**: ${oneLine(d.rationale)}`);
    if (d.options) lines.push(`- **검토 선택지**: ${oneLine(d.options)}`);
    const metaBits = [
      d.slice ? `**슬라이스**: ${d.slice}` : null,
      d.humanId && d.source !== 'human' ? `**연결 안건**: ${d.humanId}` : null,
      d.ts ? `**시각**: ${d.ts}` : null,
    ].filter(Boolean);
    if (metaBits.length) lines.push(`- ${metaBits.join(' · ')}`);
    lines.push('');
  }
  return `${lines.join('\n')}\n`;
}

async function syncDecisionsMarkdown(runDir, allEvents, { runId, presetId = null, onlyIfMissing = false } = {}) {
  const decisions = deriveDecisions(allEvents);
  if (!decisions.length) return null;
  const logPath = join(runDir, 'decisions.md');
  if (onlyIfMissing && await statFile(logPath).catch(() => null)) return logPath;
  await atomicWrite(logPath, renderDecisionsMarkdown(decisions, { runId, presetId }), { replace: true });
  return logPath;
}

function buildHumanNeedRecord(existingItems, {
  summary, category = 'other', importance = null, context, options, recommend, resume, resumeFile, action, impact, slice, url, artifact, key, from,
}) {
  const cleanSummary = String(summary ?? '').trim();
  if (!cleanSummary) throw new CliError('Human action summary must not be empty');
  const cleanCat = String(category ?? 'other').trim().toLowerCase();
  if (!humanCategories.has(cleanCat)) {
    throw new CliError(`Invalid category: ${cleanCat}; expected one of ${[...humanCategories].join(', ')}`);
  }
  const imp = importance === null || importance === undefined ? null : parseImportance(importance);
  const sliceOpt = slice?.trim();
  if (sliceOpt && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const parsedOptions = parseHumanOptions(options);
  const dedupeKey = key?.trim() || null;
  const openMatch = dedupeKey ? existingItems.find(i => !i.resolved && i.dedupeKey === dedupeKey) : null;
  const humanId = openMatch ? openMatch.id : nextHumanId(existingItems);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'human',
    kind: 'human-need',
    humanId,
    category: cleanCat,
    ...(imp !== null ? { importance: imp } : {}),
    summary: cleanSummary,
    ...(dedupeKey ? { dedupeKey } : {}),
    ...(context?.trim() ? { context: context.trim() } : {}),
    ...(parsedOptions.length ? { options: parsedOptions } : {}),
    ...(recommend?.trim() ? { recommend: recommend.trim() } : {}),
    ...(resume?.trim() ? { resume: resume.trim() } : {}),
    ...(resumeFile?.trim() ? { resumeFile: resolve(resumeFile.trim()) } : {}),
    ...(action?.trim() ? { action: action.trim() } : {}),
    ...(impact?.trim() ? { impact: impact.trim() } : {}),
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(url?.trim() ? { url: url.trim() } : {}),
    ...(artifact?.trim() ? { artifact: resolve(artifact.trim()) } : {}),
  };
  return { event, humanId, merged: Boolean(openMatch) };
}

const PO_GUIDANCE_KINDS = new Set(['handoff', 'review', 'result', 'ask']);

const NON_SLICE_EVENT_KINDS = new Set([
  'human-need', 'human-resolve', 'decision',
  'fact-add', 'fact-clear', 'waive-add', 'waive-clear',
  'po-inbox', 'po-inbox-clear', 'mailbox-put', 'mailbox-clear', 'report',
]);

export function deriveSlices(events = [], { hasParent = null } = {}) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event.slice !== 'string' || !sliceIdPattern.test(event.slice)) continue;
    // Human queue, decision log, and blackboard meta events never alter slice state or clear round-cap blocks.
    if (NON_SLICE_EVENT_KINDS.has(event.kind)) continue;
    const id = event.slice;
    let slice = map.get(id);
    if (event.kind === 'close' && slice) {
      if (!slice.closed) {
        slice.closed = true;
        slice.outcome = 'closed';
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = 'settled';
        slice.closeReason = event.summary ?? null;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (slice?.closed) continue;
    if (event.kind === 'handoff' && event.from === 'parent') {
      if (!slice) {
        const initState = event.waitingDeps ? 'blocked-dep' : event.queued ? 'queued' : 'active';
        slice = {
          id,
          owner: event.to,
          summary: event.summary ?? '',
          accept: event.accept ?? '',
          upstream: event.upstream ?? null,
          input: event.input ?? null,
          dependsOn: Array.isArray(event.dependsOn) ? [...event.dependsOn] : [],
          owns: Array.isArray(event.owns) ? [...event.owns] : [],
          tags: Array.isArray(event.tags) ? [...event.tags] : [],
          changedFiles: [],
          skippedVerifiers: [],
          auto: Boolean(event.auto),
          state: initState,
          phase: initState,
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          closeReason: null,
          baseTree: event.tree ?? null,
          headTree: null,
          url: null,
          diff: null,
          artifact: event.artifact ?? null,
          nextAccept: null,
          stat: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
          createdAt: event.ts ?? null,
          updatedAt: event.ts ?? null,
        };
        map.set(id, slice);
      } else if (event.dequeued) {
        slice.state = event.queued ? 'queued' : 'active';
        if (event.tree) slice.baseTree = event.tree;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      } else {
        // Explicit PO guidance on an existing slice resets the round cap and clears blocked state.
        if (!event.auto) {
          slice.roundsSincePo = 0;
          slice.blocked = false;
          slice.blockedReason = null;
          slice.needsOperator = false;
        }
        if (event.accept) slice.accept = event.accept;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (event.from === 'parent' && !event.auto && PO_GUIDANCE_KINDS.has(event.kind) && slice) {
      slice.roundsSincePo = 0;
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
    }
    if (event.kind === 'blocked' && slice) {
      slice.blocked = true;
      slice.blockedReason = event.reason ?? event.summary ?? 'blocked';
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
    }
    if (event.kind === 'ready') {
      if (!slice) {
        slice = {
          id,
          owner: event.from,
          summary: event.summary ?? '',
          accept: event.accept ?? '',
          upstream: null,
          input: null,
          auto: false,
          state: 'ready',
          phase: 'reviewing',
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          closeReason: null,
          baseTree: null,
          headTree: null,
          url: null,
          diff: null,
          artifact: null,
          nextAccept: null,
          stat: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
          createdAt: event.ts ?? null,
          updatedAt: event.ts ?? null,
        };
        map.set(id, slice);
      }
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : Math.max(1, slice.round);
      if (r > slice.round) {
        slice.round = r;
        slice.roundsSincePo++;
        slice.verifiers = [];
        slice.verdicts = {};
        slice.state = 'ready';
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
      }
      if (event.tree) slice.headTree = event.tree;
      if (event.url !== undefined) slice.url = event.url;
      if (event.diff) slice.diff = event.diff;
      if (event.artifact) slice.artifact = event.artifact;
      if (event.nextAccept) slice.nextAccept = event.nextAccept;
      if (event.stat) slice.stat = event.stat;
      if (Array.isArray(event.changedFiles)) slice.changedFiles = [...event.changedFiles];
      if (Array.isArray(event.skippedVerifiers)) slice.skippedVerifiers = [...event.skippedVerifiers];
      if (event.needsOperator) slice.needsOperator = true;
      if (Array.isArray(event.missingReviewers) && event.missingReviewers.length) {
        slice.missingReviewers = [...event.missingReviewers];
      }
      if (event.handedOff) {
        slice.handedOff = true;
        slice.closed = true;
        slice.outcome = slice.outcome ?? 'delivered';
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = 'settled';
        slice.settledRound = Math.max(slice.settledRound, r);
      }
      slice.large = Boolean(event.large);
      if (event.to && event.to !== 'parent' && !slice.verifiers.includes(event.to)) {
        slice.verifiers.push(event.to);
      }
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
    }
    if (event.verdict && verdictValues.has(event.verdict) && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      if (r === slice.round) {
        slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? '', ts: event.ts ?? null, round: r };
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (event.settled === true && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      slice.settledRound = Math.max(slice.settledRound, r);
      if (slice.settledRound >= slice.round && slice.round > 0) {
        slice.state = 'settled';
        const vals = Object.values(event.verdicts ?? {});
        if (vals.length > 0 && vals.every(v => v === 'pass')) {
          slice.closed = true;
          slice.outcome = 'passed';
        }
      }
      slice.updatedAt = event.ts ?? slice.updatedAt;
    }
  }
  for (const s of map.values()) {
    const verdictList = Object.values(s.verdicts);
    const anyFail = verdictList.some(v => v.verdict === 'fail');
    if (s.closed || s.handedOff) s.phase = 'done';
    else if (s.state === 'blocked-dep') s.phase = 'blocked-dep';
    else if (s.blocked) s.phase = 'needs-human';
    else if (s.state === 'settled') s.phase = anyFail ? 'fixing' : 'done';
    else if (s.state === 'ready') {
      if (anyFail) s.phase = 'fixing';
      else if (s.verifiers.length > 0) s.phase = 'reviewing';
      else if (s.missingReviewers.length > 0) s.phase = 'awaiting-po';
      else if (s.needsOperator || hasParent === false) s.phase = 'needs-human';
      else s.phase = 'done';
    } else if (s.state === 'active') s.phase = 'active';
    else s.phase = 'queued';
  }
  return [...map.values()];
}

export function formatSliceLine(slice) {
  if (slice.outcome === 'closed') {
    return `${slice.id} closed${slice.closeReason ? ` (${oneLine(slice.closeReason)})` : ''}`;
  }
  if (slice.phase === 'awaiting-po') {
    return `${slice.id} r${slice.round} awaiting-po (missing: ${(slice.missingReviewers ?? []).join(', ') || 'reviewer'})`;
  }
  if (slice.state === 'blocked-dep') return `${slice.id} waiting (${slice.owner}; deps: ${(slice.dependsOn ?? []).join(',')})`;
  if (slice.state === 'queued') return `${slice.id} queued (${slice.owner})`;
  if (slice.state === 'active') return `${slice.id} active (${slice.owner})`;
  const checks = slice.verifiers.map(roleId => {
    const v = slice.verdicts?.[roleId]?.verdict;
    return `${roleId} ${v === 'pass' ? '✓' : v === 'fail' ? '✗' : '…'}`;
  });
  const stateLabel = slice.phase === 'fixing'
    ? `fixing (${slice.owner})`
    : slice.phase === 'needs-human'
      ? `needs-human (${slice.owner}${slice.blockedReason ? `: ${oneLine(slice.blockedReason)}` : ''})`
      : slice.state;
  const parts = [
    `${slice.id} r${slice.round} ${stateLabel}`,
    ...checks,
    ...(slice.url ? [slice.url] : []),
    ...(slice.large ? ['large'] : []),
  ];
  return parts.join(' · ');
}

function nextSliceId(slices) {
  let max = 0;
  for (const s of slices) {
    const num = Number(s.id.slice(1));
    if (Number.isInteger(num) && num > max) max = num;
  }
  return `S${max + 1}`;
}

async function readAllEvents(runId) {
  const path = join(runPath(runId), 'events.jsonl');
  const text = await readFile(path, 'utf8').catch(error => {
    if (error.code === 'ENOENT') return '';
    throw error;
  });
  return text.split('\n').filter(Boolean).flatMap(row => {
    try { return [JSON.parse(row)]; } catch { return []; }
  });
}

async function readRunBlackboard(runId, { hasParent = true, persist = true } = {}) {
  return loadBlackboard(runPath(runId), { runId, hasParent, persist });
}

async function appendRunEvents(runId, records, { hasParent = true } = {}) {
  const list = Array.isArray(records) ? records : [records];
  if (!list.length) return;
  const runDir = runPath(runId);
  await appendFile(join(runDir, 'events.jsonl'), list.map(r => `${JSON.stringify(r)}\n`).join(''), { mode: 0o600 });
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

async function isGitCheckout(cwd) {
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
async function captureBaseTreeOrWarn(cwd) {
  const startedAt = Date.now();
  try {
    return await captureTreeSnapshot(cwd);
  } catch (error) {
    process.stderr.write(`Warning: tree snapshot failed in ${cwd} after ${Date.now() - startedAt}ms (${oneLine(messageOf(error)).slice(0, 160)}); the round-1 diff falls back to HEAD\n`);
    return null;
  }
}

async function captureTreeSnapshot(cwd) {
  if (await isGitCheckout(cwd)) {
    const tmpIndex = join(tmpdir(), `hc-team-idx-${process.pid}-${randomBytes(6).toString('hex')}`);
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

async function computeTreeDiff(cwd, baseTree, headTree, pathspecs = [], { includeVendor = false, extraExcludes = [] } = {}) {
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

async function resolvePreviewUrl({ urlOption, noPreview, preset, runId, from, ownerCwd, projectRoot, terminals }) {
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

function buildPoNextHint({ runId, writers = [], verifiers = [], head = null }) {
  const writer = writers[0] ?? '<role>';
  const verifyPart = verifiers.length
    ? `Auto-routes on \`ready\` to ${verifiers.join(', ')} (no relay).`
    : `Inspect \`hc-team status ${runId}\`.`;
  const startPart = head
    ? `send new work to ${head} first (\`hc-team send ${head} "<req>" --accept "<check>" --run ${runId}\`), then \`hc-team send ${writer} "<goal>" --accept "<check>" --upstream S<n> --run ${runId}\``
    : `dispatch slices via \`hc-team send ${writer} "<goal>" --accept "<check>" --run ${runId}\``;
  return `Next (#${runId}): ${startPart}. ${verifyPart}`;
}

// PO rule for the run's live report roles; empty when none is live, so a run without a reporter
// says nothing about reports.
function reportRule(reporters, runId) {
  if (!reporters.length) return '';
  const r = reporters[0];
  return `Reports go to ${reporters.join(', ')} without asking: every finished slice auto-routes to ${r}; include its ready link in your user update. For decision/flow explanations or screenshots, send to ${r} via \`hc-team send ${r} "<goal>" --accept "<check>" --run ${runId}\`.`;
}

// The role the PO's slice examples name: a live non-adhoc preset writer outside the analysis stage,
// falling back to any writable role, or in an all-read-only pipeline its first work role.
function sliceExampleRole(wf, activeRoles) {
  const stage = new Set(wf.intake.flatMap(tid => wf.instancesOf(tid)));
  const byId = new Map(activeRoles.map(r => [r.id, r]));
  const work = [...wf.entryInstances, ...[...byId.keys()].sort()]
    .filter(id => byId.has(id) && !stage.has(id) && !byId.get(id).verify && !isReportRole(byId.get(id)) && (byId.get(id).templateId ?? id) !== 'advisor');
  return work.find(id => !byId.get(id).readOnly && !byId.get(id).adhoc)
    ?? work.find(id => !byId.get(id).readOnly)
    ?? work[0]
    ?? null;
}

async function writePoGuide(runDir, { runId, preset, activeRoles, verifyRoles, servers, otherPresetRoles = [], dynamicModels = false, modelPool = null }) {
  const reporters = activeRoles.filter(isReportRole).map(r => r.id);
  const verifiers = verifyRoles.map(r => r.id);
  const wf = runWorkflow(preset, new Set(activeRoles.map(r => r.id)));
  const writerExample = sliceExampleRole(wf, activeRoles) ?? 'dev';
  const crossPresetBlock = !otherPresetRoles.length
    ? []
    : otherPresetRoles.length <= 6
      ? [
        '',
        '## Other Presets (`hc-team spawn --run ' + runId + ' --from <preset>.<role> --json`)',
        ...otherPresetRoles.map(r => `- \`${r.ref}\`${r.verify ? ' (verify)' : ''}: ${r.title}${r.idConflict ? ` (--id ${r.presetId}-${r.id})` : ''}`),
      ]
      : [
        '',
        '## Other Presets',
        `- ${otherPresetRoles.length} roles across ${[...new Set(otherPresetRoles.map(r => r.presetId))].join(', ')} — run \`hc-team roles\` to inspect and \`hc-team spawn --run ${runId} --from <preset>.<role> --json\` to import.`,
      ];
  const flowLines = workflowLines(wf);
  const startRule = intakeRule(wf, runId, writerExample);
  const poolDesc = [
    modelPool?.allowHarnesses?.length ? `harnesses=${modelPool.allowHarnesses.join(',')}` : null,
    modelPool?.allowModels?.length ? `models=${modelPool.allowModels.join(',')}` : null,
    modelPool?.exhaustedHarnesses?.length ? `exhaustedHarnesses=${modelPool.exhaustedHarnesses.join(',')}` : null,
    modelPool?.exhaustedModels?.length ? `exhaustedModels=${modelPool.exhaustedModels.join(',')}` : null,
  ].filter(Boolean).join(' · ');
  const lines = [
    `# PO Guide · ${preset.name} (${preset.id}) · run #${runId}`,
    '',
    ...(flowLines.length ? ['## Default Workflow', 'Every active role has a stage here; use each without being asked.', ...flowLines, ''] : []),
    ...(preset.po ? ['## Preset PO protocol', preset.po, ''] : []),
    ...(dynamicModels ? [
      '## Dynamic Models (Auto-Fallback)',
      `Enabled${poolDesc ? ` (${poolDesc})` : ''}: on quota/rate limit, run \`hc-team fallback <role> --run ${runId} --json\` (\`--exhausted-harness <h>\` if provider-wide) — preserves worktree/edits/servers and resumes active slices.`,
      '',
    ] : []),
    '## Runtime Mechanics',
    startRule
      ? `1. **New work goes through the workflow**: ${startRule}`
      : `1. **Slices**: dispatch small verifiable slices via \`hc-team send ${writerExample}\` (back-to-back slices queue automatically).`,
    `2. **Auto-routing**: \`hc-team ready\` snapshots diffs/URLs, fans out to live verifiers (${verifiers.join(', ') || 'none'}), and notifies you on \`ready\`/\`settled\` (no manual relay).`,
    `3. **Resident roster**: roles stay alive until \`hc-team stop ${runId}\`. Add via \`launch --run\`, import via \`spawn --from <preset>.<role>\`, or spawn ad-hoc only if no preset role fits.`,
    `4. **Decisions & close**: ${formatDecisionPolicyLine(activeRoles, runId, { conditional: true })} Package user choices (\`--context/--options/--recommend/--resume\`) and dismiss obsolete items; plain messages never close slices (\`hc-team close\`).`,
    ...(reporters.length ? [`5. **Report flow**: ${reportRule(reporters, runId)}`] : []),
    `${reporters.length ? 6 : 5}. **Context & compaction**: \`status\` shows \`context%/turn\` meters; reset polluted/heavy roles with \`hc-team refresh\`. PO role persists across compactions (\`hc-team po-brief\` or re-read this file).`,
    '',
    '## Active Roles',
    ...(activeRoles.length ? activeRoles.map(r => `- \`${r.id}\` (${r.address}): ${formatRoleHint(r) || r.id}`) : ['- (none)']),
    ...crossPresetBlock,
    ...(servers.length ? ['', '## Servers', ...servers.map(s => `- \`${s.id}\`: ${s.urls.join(', ')}`)] : []),
    '',
    '## Commands',
    `- Slice: \`hc-team send ${writerExample} "<goal>" --accept "<check>" --run ${runId}\` · Update: \`--slice S1\` · Close: \`hc-team close S1 "<reason>" --run ${runId}\``,
    `- Context refresh: \`hc-team refresh <role> --run ${runId} --context "<brief>" [--context-file <path>] [--no-resume] --json\``,
    `- Decision log (imp ≥3): \`hc-team decision log "<topic>" --importance <3-${decisionRoutingFor(activeRoles).userMin - 1}> --decision "<chosen>" --why "<reason>" --run ${runId}\` · \`hc-team decision list --run ${runId}\``,
    `- Human queue: \`hc-team human add "<q>" --category decision --importance <${decisionRoutingFor(activeRoles).userMin}-10> --context "<why>" --options "A: ... — ... | B: ... — ..." --recommend "A — ..." --resume "<next step>" --run ${runId}\` · \`human list\` · \`human resolve H1 "<note>" [--choice A|--dismiss]\``,
    ...(dynamicModels ? [`- Fallback: \`hc-team fallback <role> --run ${runId} [--exhausted-harness <h>] --json\``] : []),
    `- State & ops (\`--run ${runId}\`): \`hc-team status\` · \`board\` · \`po-brief\` · \`inbox --pop\` · \`flush-po\` · \`report\` · \`lease\` · \`waive\` · \`meta-audit\` · \`stop\``,
    '',
  ].join('\n');
  const path = join(runDir, 'PO.md');
  await atomicWrite(path, lines, { replace: true });
  return path;
}

async function listAllPresetRoles({ excludePresetId = null, currentPreset = null, liveRoleIds = new Set(), allTerminals = [], projectRoot = '', runId = null } = {}) {
  const { routes } = await loadRoutes().catch(() => ({ routes: {} }));
  const { presets } = await presetViews(projectRoot, routes, Boolean(projectRoot)).catch(() => ({ presets: [] }));
  const currentIds = new Set((currentPreset?.roles ?? []).map(r => r.id));
  const otherQaLive = allTerminals.some(t => t.labels?.[runLabel] && t.labels[runLabel] !== runId
    && typeof t.labels?.[roleLabel] === 'string' && t.labels[roleLabel].includes('qa'));
  const out = [];
  for (const item of presets) {
    if (item.overlay.state === 'broken' || item.id === excludePresetId) continue;
    for (const role of item.preset?.roles ?? []) {
      if (role.adhoc) continue;
      out.push({
        ref: `${item.id}.${role.id}`,
        presetId: item.id,
        presetName: item.name,
        id: role.id,
        title: role.title,
        readOnly: Boolean(role.readOnly),
        verify: Boolean(role.verify),
        scalable: Boolean(role.scalable),
        worktree: Boolean(role.worktree),
        owns: role.owns ?? [],
        skills: role.skills ?? [],
        ...(role.route ? { route: role.route } : {}),
        ...(otherQaLive && isQaRole(role) ? { busyElsewhere: true } : {}),
        ...(currentIds.has(role.id) || liveRoleIds.has(role.id) ? { idConflict: true } : {}),
      });
    }
  }
  return out;
}

function isQaRole(role) {
  return Boolean(role && (role.id.includes('qa') || (role.skills ?? []).some(skill => qaSkills.has(skill))));
}

function isRoleLiveIn(role, liveRoleIds) {
  if (liveRoleIds.has(role.id)) return true;
  if (!role.scalable) return false;
  for (const id of liveRoleIds) {
    if (roleOrdinal(role.id, id) !== null) return true;
  }
  return false;
}

function computeScalableRoles(preset, liveRoleIds, seenRoleIds, runId) {
  if (!preset?.roles) return [];
  const totalRemaining = MAX_TOTAL_ROLES - liveRoleIds.size;
  if (totalRemaining <= 0) return [];
  const out = [];
  const seenBundles = new Set();
  for (const role of preset.roles) {
    if (role.adhoc || !role.scalable || pairAnchorOf(role)) continue;
    const bundle = pairBundleOf(role);
    if (bundle) {
      if (seenBundles.has(bundle)) continue;
      seenBundles.add(bundle);
    }
    const live = [...liveRoleIds]
      .map(id => ({ id, ord: roleOrdinal(role.id, id) }))
      .filter(x => x.ord !== null)
      .sort((a, b) => a.ord - b.ord);
    if (!live.length) continue;
    const pairedChildren = preset.roles.filter(r => !r.adhoc && r.id !== role.id
      && (pairAnchorOf(r) === role.id || (bundle && pairBundleOf(r) === bundle))
      && (r.default || [...liveRoleIds].some(id => roleOrdinal(r.id, id) !== null)));
    const stepSize = 1 + pairedChildren.length;
    const remaining = Math.min(MAX_ROLE_INSTANCES - live.length, Math.floor(totalRemaining / stepSize));
    if (remaining <= 0) continue;
    const seenOrds = [...seenRoleIds].map(id => roleOrdinal(role.id, id)).filter(n => n !== null);
    const maxOrd = seenOrds.length ? Math.max(...seenOrds) : live.at(-1).ord;
    const nextOrd = maxOrd + 1;
    const pairedNext = pairedChildren.map(c => `${c.id}-${nextOrd}`);
    out.push({
      role: role.id,
      live: live.map(x => x.id),
      next: `${role.id}-${nextOrd}`,
      ...(pairedChildren.length ? { pairedRoles: pairedChildren.map(c => c.id), nextPair: [`${role.id}-${nextOrd}`, ...pairedNext] } : {}),
      remaining,
      command: `hc-team launch ${preset.id} --run ${runId} --roles ${role.id} --task "<task>" --json`,
    });
  }
  return out;
}

function computeAvailableRoles(preset, liveRoleIds, allTerminals, runId) {
  if (!preset?.roles) return [];
  const otherQaLive = allTerminals.some(t => t.labels?.[runLabel] && t.labels[runLabel] !== runId
    && typeof t.labels?.[roleLabel] === 'string' && t.labels[roleLabel].includes('qa'));
  return preset.roles
    .filter(role => !role.adhoc && !isRoleLiveIn(role, liveRoleIds))
    .map(role => ({
      id: role.id,
      title: role.title,
      readOnly: Boolean(role.readOnly),
      verify: Boolean(role.verify),
      scalable: Boolean(role.scalable),
      owns: role.owns ?? [],
      skills: role.skills ?? [],
      ...(role.route ? { route: role.route } : {}),
      ...(otherQaLive && isQaRole(role) ? { busyElsewhere: true } : {}),
    }));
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

async function withFileLock(lockPath, fn, busyMessage = 'Operation is already in progress', { waitMs = 0, staleMs = 15000 } = {}) {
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

function formatIdentityLabel(idn) {
  if (!idn) return 'unknown';
  return [idn.model || idn.harness, idn.effort].filter(Boolean).join(' ') || idn.harness || 'unknown';
}

function updateSnapshotRoleCommand(preset, targetRoleId, command) {
  // Only update an exact role ID match in preset.json; scaled instances (e.g. dev-2) record their
  // per-instance command in meta.instanceCommands so sibling instances (dev) keep their own model.
  return {
    ...preset,
    roles: (preset.roles ?? []).map(r => (r.id === targetRoleId ? { ...r, command: [...command] } : r)),
  };
}

async function updateRunStateUnderLock(runDir, locksDir, mutator) {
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

function mergeExhaustedPool(existingPool, { allowHarnesses, allowModels, exhaustedHarnesses = [], exhaustedModels = [] } = {}) {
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

async function launchRolePlan(roleSpec, plan, {
  runId, presetId: id, preset = null, snapshot, meta = null, metaPath = null, routes = {}, models = null,
  projectRoot, parent, task, locksDir, roleServers = [], heldLock = null, usedNames = new Set(),
}) {
  if (plan.reason) {
    if (heldLock) {
      try { await heldLock.lock.close(); } finally {
        await unlink(heldLock.path).catch(error => { if (error.code !== 'ENOENT') throw error; });
      }
    }
    return;
  }
  const lockPath = heldLock?.path ?? join(locksDir, `${plan.id}.lock`);
  const runDir = runPath(runId);
  const runBody = async () => {
    const active = (await listTerminals(runId)).find(t => t.labels?.[roleLabel] === plan.id);
    if (active) {
      plan.address = active.address;
      throw new CliError('Role is already live; stop that terminal before replacing it');
    }
    const maxAttempts = meta?.dynamicModels ? 4 : 1;
    let activeRoleSpec = roleSpec;
    const localExclH = new Set((meta?.modelPool?.exhaustedHarnesses ?? []).map(normalizeHarness).filter(Boolean));
    const localExclM = new Set((meta?.modelPool?.exhaustedModels ?? []).filter(Boolean));
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      try {
        const bbLaunch = await readRunBlackboard(runId, { hasParent: parent !== null, persist: false }).catch(() => null);
        const bbViewsLaunch = bbLaunch ? blackboardViews(bbLaunch.state) : { facts: [], waivers: [] };
        await writeBrief(activeRoleSpec, plan, snapshot, overlayPath(projectRoot, id), task, parent, {
          projectRoot, roleServers, preset, dynamicModels: Boolean(meta?.dynamicModels),
          facts: bbViewsLaunch.facts, waivers: bbViewsLaunch.waivers,
        });
        // Centrally apply per-role / run Hindsight policy for ALL launch paths (launch, ad-hoc spawn, refresh, fallback).
        const hsMode = resolveRoleHindsightMode(activeRoleSpec, meta);
        const hsEnv = hindsightEnvForMode(hsMode);
        if (Object.keys(hsEnv).length) {
          plan.extraEnv = { ...hsEnv, ...(plan.extraEnv ?? {}) };
        }
        // Isolate Cargo build directory for worktree-isolated roles so parallel Rust builds never contend on target/ lock.
        if (plan.worktree && !plan.extraEnv?.CARGO_TARGET_DIR && await projectHasCargo(projectRoot)) {
          plan.extraEnv = { ...worktreeCargoEnv(runDir, plan.id, true, plan.extraEnv), ...(plan.extraEnv ?? {}) };
        }
        await spawnTerminal(plan, parent);
        await waitForRole(plan.address);
        await delay(800);
        const trimmedTask = oneLine(task);
        const kickoff = trimmedTask
          ? ((hsMode === 'read' || hsMode === 'full')
            ? `Task: ${trimmedTask} — Read ${plan.briefPath}.`
            : `Read ${plan.briefPath}. Task: ${trimmedTask}`)
          : `Read ${plan.briefPath}. Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
        Object.assign(plan, await deliver(plan.address, kickoff));
        if (plan.sent && trimmedTask) {
          const labelSummary = [...trimmedTask.replaceAll('|', '/')].slice(0, 120).join('');
          await hc(['label', plan.address, `${taskLabel}=${parent ? 'parent' : 'operator'}|task|${labelSummary}`]).catch(() => {});
        }
        if (snapshot && metaPath && plan.fallback) {
          await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
            if (!latestMeta) return null;
            const nextMeta = {
              ...latestMeta,
              instanceCommands: { ...(latestMeta.instanceCommands ?? {}), [plan.id]: [...activeRoleSpec.command] },
            };
            const updatedSnap = latestPreset
              ? updateSnapshotRoleCommand(latestPreset, plan.id, activeRoleSpec.command)
              : latestPreset;
            return { preset: updatedSnap, meta: nextMeta, writePreset: Boolean(latestPreset), writeMeta: true };
          });
        }
        return;
      } catch (error) {
        const errMsg = messageOf(error);
        if (!meta?.dynamicModels || attempt + 1 >= maxAttempts || !QUOTA_LIMIT_RE.test(errMsg)) throw error;
        if (plan.address) {
          await hc(['kill', plan.address]).catch(() => {});
          await hc(['rm', plan.address]).catch(() => {});
          plan.address = null;
        }
        const curIdn = extractCommandIdentity(activeRoleSpec.command);
        const exhaustedKey = curIdn.model ? modelKeyOf(curIdn.harness, curIdn.model) : null;
        if (exhaustedKey) localExclM.add(exhaustedKey);
        else if (curIdn.harness) localExclH.add(curIdn.harness);
        const freshMeta = metaPath ? await readJson(metaPath, true).catch(() => meta) : meta;
        const freshPool = mergeExhaustedPool(freshMeta?.modelPool ?? meta?.modelPool, {
          exhaustedHarnesses: [...localExclH],
          exhaustedModels: [...localExclM],
        });
        const extraCommands = (preset?.roles ?? []).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
        const nextRes = resolveRoleModel(activeRoleSpec, {
          routes, models, extraCommands,
          allowHarnesses: freshPool.allowHarnesses,
          allowModels: freshPool.allowModels,
          excludeHarnesses: freshPool.exhaustedHarnesses,
          excludeModels: freshPool.exhaustedModels,
        });
        if (nextRes.error || !nextRes.replaced) throw error;
        activeRoleSpec = { ...activeRoleSpec, command: nextRes.command };
        const replan = planTerminal(activeRoleSpec, roleLabel, { runId, id, projectRoot, parent, usedNames }, {
          cwd: plan.cwd, worktree: plan.worktree, resolveCwd: projectRoot,
        });
        if (replan.reason) throw new CliError(replan.reason);
        Object.assign(plan, {
          name: replan.name, command: replan.command, rawExe: replan.rawExe, reason: null,
          briefPath: join(runDir, 'briefs', `${plan.id}-${randomBytes(3).toString('hex')}.md`),
          fallback: { from: curIdn, to: nextRes.to, reason: 'launch-quota' },
        });
        if (snapshot && metaPath) {
          await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
            if (!latestMeta) return null;
            const nextPool = mergeExhaustedPool(latestMeta.modelPool, {
              exhaustedHarnesses: [...localExclH],
              exhaustedModels: [...localExclM],
            });
            const nextMeta = { ...latestMeta, modelPool: nextPool };
            return { preset: latestPreset, meta: nextMeta, writePreset: false, writeMeta: true };
          });
        }
        await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify({
          ts: new Date().toISOString(), from: 'parent', to: plan.id, kind: 'fallback',
          summary: `${formatIdentityLabel(curIdn)} -> ${formatIdentityLabel(nextRes.to)} (launch quota)`,
          fromModel: formatIdentityLabel(curIdn), toModel: formatIdentityLabel(nextRes.to), reason: 'launch-quota',
        })}\n`, { mode: 0o600 }).catch(() => {});
      }
    }
  };
  try {
    if (heldLock) {
      try { await runBody(); } finally {
        try { await heldLock.lock.close(); } finally {
          await unlink(heldLock.path).catch(error => { if (error.code !== 'ENOENT') throw error; });
        }
      }
    } else {
      await withFileLock(lockPath, runBody, 'Role launch is already in progress');
    }
  } catch (error) {
    plan.reason = messageOf(error);
  }
}

async function launch(id, options) {
  assertPresetId(id);
  const existing = options.run;
  let runId = existing;
  if (existing !== undefined) assertRunId(existing);
  else do { runId = randomBytes(3).toString('hex'); } while (await statFile(runPath(runId)));
  const runDir = runPath(runId);
  const snapshot = join(runDir, 'preset.json');
  const metaPath = join(runDir, 'meta.json');
  const allowHarnessesOpt = options['allow-harnesses'] !== undefined ? [...parseCsvSet(options['allow-harnesses'], normalizeHarness)] : null;
  const allowModelsOpt = options['allow-models'] !== undefined ? [...parseCsvSet(options['allow-models'])] : null;
  const dynamicModelsOpt = Boolean(options['dynamic-models']);
  const poNotifyOpt = options['po-notify'] !== undefined ? String(options['po-notify']).trim() : undefined;
  if (poNotifyOpt !== undefined && !['all', 'digest', 'exceptions'].includes(poNotifyOpt)) {
    throw new CliError(`Invalid --po-notify value: ${poNotifyOpt}; expected all, digest, or exceptions`);
  }
  const peerDeliveryOpt = options['peer-delivery'] !== undefined ? String(options['peer-delivery']).trim() : undefined;
  if (peerDeliveryOpt !== undefined && !['direct', 'mailbox'].includes(peerDeliveryOpt)) {
    throw new CliError(`Invalid --peer-delivery value: ${peerDeliveryOpt}; expected direct or mailbox`);
  }
  const hindsightWorkersOpt = options['hindsight-workers'] !== undefined ? String(options['hindsight-workers']).trim() : undefined;
  if (hindsightWorkersOpt !== undefined && !HINDSIGHT_MODES.has(hindsightWorkersOpt)) {
    throw new CliError(`Invalid --hindsight-workers value: ${hindsightWorkersOpt}; expected off, read, or full`);
  }
  const { routes, models } = await loadRoutes().catch(() => ({ routes: {}, models: null }));
  let meta, preset, modelSubstitutions = [], modelPoolErrors = new Map();
  if (existing) {
    meta = await readJson(metaPath);
    if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
      || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
      throw new CliError(`Invalid metadata for run ${runId}`);
    }
    if (meta.presetId !== id) throw new CliError(`Run ${runId} belongs to preset ${meta.presetId}, not ${id}`);
    preset = await readSnapshot(snapshot);
    const pool = meta.modelPool;
    const effAllowH = allowHarnessesOpt ?? pool?.allowHarnesses ?? null;
    const effAllowM = allowModelsOpt ?? pool?.allowModels ?? null;
    const effExclH = pool?.exhaustedHarnesses?.length ? pool.exhaustedHarnesses : null;
    const effExclM = pool?.exhaustedModels?.length ? pool.exhaustedModels : null;
    if (effAllowH || effAllowM || effExclH || effExclM) {
      const applied = applyModelPoolToPreset(preset, {
        routes, models, allowHarnesses: effAllowH, allowModels: effAllowM, excludeHarnesses: effExclH, excludeModels: effExclM,
      });
      preset = applied.preset;
      modelSubstitutions = applied.substitutions;
      modelPoolErrors = applied.errors;
    }
    if (!options['dry-run'] && (allowHarnessesOpt !== null || allowModelsOpt !== null || (dynamicModelsOpt && !meta.dynamicModels))) {
      await mkdir(join(runDir, 'locks'), { recursive: true });
      const synced = await updateRunStateUnderLock(runDir, join(runDir, 'locks'), (latestPreset, latestMeta) => {
        if (!latestMeta) return null;
        const nextMeta = {
          ...latestMeta,
          ...(dynamicModelsOpt ? { dynamicModels: true } : {}),
          modelPool: mergeExhaustedPool(latestMeta.modelPool, {
            ...(allowHarnessesOpt !== null ? { allowHarnesses: allowHarnessesOpt } : {}),
            ...(allowModelsOpt !== null ? { allowModels: allowModelsOpt } : {}),
          }),
        };
        return { preset: latestPreset, meta: nextMeta, writePreset: false, writeMeta: true };
      });
      if (synced.meta) meta = synced.meta;
    }
  } else {
    const projectRoot = await getRoot(options.cwd);
    let parent = options['no-parent'] ? null : options.parent ?? null;
    const caller = process.env.HC_TERMINAL_ID;
    if (!options['no-parent'] && options.parent === undefined && isLocal(caller)) {
      if (isAgent((await listTerminals()).find(t => t.address === caller))) parent = caller;
    }
    const { preset: authored } = await getPreset(id, projectRoot);
    preset = resolveRoutes(authored, routes);
    // Deferred queues (PO digest, peer mailbox) are drained only by hc-teamd's idle-boundary flush,
    // so default to them only when that flusher answers; an explicit option or preset value always wins.
    const queueFlusher = await hasQueueFlusher();
    const effPoNotify = poNotifyOpt ?? preset.poNotify ?? (queueFlusher && parent ? NEW_RUN_DEFAULTS.poNotify : 'all');
    const effPeerDelivery = peerDeliveryOpt ?? preset.peerDelivery ?? (queueFlusher ? NEW_RUN_DEFAULTS.peerDelivery : 'direct');
    const effHindsightWorkers = hindsightWorkersOpt ?? preset.hindsightWorkers ?? NEW_RUN_DEFAULTS.hindsightWorkers;
    if (!queueFlusher && (effPoNotify !== 'all' || effPeerDelivery === 'mailbox')) {
      process.stderr.write('Warning: no hc-teamd queue flusher is reachable; digest/mailbox queues drain only on `hc-team flush-po`, `flush-inbox` or `inbox --pop`\n');
    }
    meta = {
      runId, presetId: id, projectRoot, parent,
      ...(dynamicModelsOpt ? { dynamicModels: true } : {}),
      ...(effPoNotify ? { poNotify: effPoNotify } : {}),
      ...(effPeerDelivery ? { peerDelivery: effPeerDelivery } : {}),
      ...(effHindsightWorkers ? { hindsightWorkers: effHindsightWorkers } : {}),
      ...(allowHarnessesOpt !== null || allowModelsOpt !== null || dynamicModelsOpt ? {
        modelPool: {
          allowHarnesses: allowHarnessesOpt,
          allowModels: allowModelsOpt,
          exhaustedHarnesses: [],
          exhaustedModels: [],
        },
      } : {}),
    };
    if (allowHarnessesOpt !== null || allowModelsOpt !== null) {
      const applied = applyModelPoolToPreset(preset, {
        routes, models, allowHarnesses: allowHarnessesOpt, allowModels: allowModelsOpt,
      });
      preset = applied.preset;
      modelSubstitutions = applied.substitutions;
      modelPoolErrors = applied.errors;
    }
  }
  const { projectRoot, parent } = meta;
  if (preset.id !== id) throw new CliError(`Run ${runId} belongs to preset ${preset.id}, not ${id}`);
  const locksDir = join(runDir, 'locks');
  let prior = [];
  let selected;
  const preLocked = new Map();
  if (existing && !options['dry-run']) {
    await mkdir(locksDir, { recursive: true });
    await withFileLock(join(locksDir, 'scale.lock'), async () => {
      const allPrior = await listTerminals(runId, { includeFinished: true });
      prior = allPrior.filter(t => t.state === 'live');
      if (prior.some(t => t.labels?.[cwdLabel] !== projectRoot)) throw new CliError(`Run ${runId} is already in a different project`);
      const lockFiles = (await readdir(locksDir).catch(() => []))
        .filter(name => name.endsWith('.lock') && name !== 'scale.lock' && name !== 'snapshot.lock')
        .map(name => name.slice(0, -5));
      const liveRoleIds = new Set([...prior.map(t => t.labels?.[roleLabel]).filter(Boolean), ...lockFiles]);
      const seenRoleIds = new Set([...allPrior.map(t => t.labels?.[roleLabel]).filter(Boolean), ...lockFiles]);
      selected = parseRoleSelection(options.roles, preset, id, { allowScaledInstance: true, liveRoleIds, seenRoleIds, noPair: Boolean(options['no-pair']) });
      // Reserve per-role locks before releasing scale.lock so concurrent scale-outs never pick the same ordinal.
      for (const role of selected) {
        const lp = join(locksDir, `${role.id}.lock`);
        const handle = await open(lp, 'wx', 0o600).catch(() => null);
        if (handle) preLocked.set(role.id, { path: lp, lock: handle });
      }
    }, 'Role scaling is already in progress', { waitMs: 5000 });
  } else {
    selected = parseRoleSelection(options.roles, preset, id, { allowScaledInstance: Boolean(existing), noPair: Boolean(options['no-pair']) });
  }
  const releasePreLocks = async () => {
    for (const [key, held] of [...preLocked.entries()]) {
      preLocked.delete(key);
      try { await held.lock.close(); } catch {}
      await unlink(held.path).catch(() => {});
    }
  };
  try {
    const selectedErrors = selected
      .map(role => {
        const err = modelPoolErrors.get(role.templateId ?? role.id) ?? modelPoolErrors.get(role.id);
        return err ? `${role.id}: ${err}` : null;
      })
      .filter(Boolean);
    if (selectedErrors.length) throw new CliError(`No allowed fallback model for selected role(s): ${selectedErrors.join('; ')}`);
    const usedNames = new Set(prior.map(t => t.name).filter(Boolean));
    const context = { runId, id, projectRoot, parent, usedNames };
    const hasCargo = await projectHasCargo(projectRoot);
    if (!options['dry-run']) {
      await gcFinishedCargoTargets(prior, runId).catch(() => {});
      const cargoWorktreeCount = hasCargo ? selected.filter(r => r.worktree).length : 0;
      if (cargoWorktreeCount > 0) {
        await mkdir(runsDir, { recursive: true }).catch(() => {});
        await assertWorktreeCargoDiskSpace(runsDir, cargoWorktreeCount);
      }
    }
    const roles = selected.map(role => {
      const worktree = role.worktree ? join(runDir, 'worktrees', role.id) : null;
      const hsEnv = hindsightEnvForMode(resolveRoleHindsightMode(role, meta));
      const cargoEnv = worktree ? worktreeCargoEnv(runDir, role.id, hasCargo, hsEnv) : {};
      const extraEnv = {
        ...hsEnv,
        ...cargoEnv,
      };
      return {
        ...planTerminal(role, roleLabel, context, {
          cwd: worktree ?? projectRoot, worktree, resolveCwd: projectRoot,
          ...(Object.keys(extraEnv).length ? { extraEnv } : {}),
        }),
        sent: false,
        briefPath: join(runDir, 'briefs', `${role.id}-${randomBytes(3).toString('hex')}.md`),
      };
    });
    const ownServerPairs = options['with-servers']
      ? selected.flatMap((role, idx) => role.ownServer ? preset.servers.map(srv => ({ role, plan: roles[idx], srv })) : [])
      : [];
    const needSharedServers = Boolean(options['with-servers']) && (!ownServerPairs.length || selected.some(role => !role.ownServer));
    const freshOwnCount = ownServerPairs.filter(({ plan: rolePlan, srv }) => !prior.some(t => t.labels?.[serverLabel] === `${srv.id}-${rolePlan.id}`)).length;
    const allocatedPorts = await allocateFreePorts(freshOwnCount);
    let portIdx = 0;
    const servers = [
      ...(needSharedServers ? preset.servers.map(row => ({
        ...planTerminal(row, serverLabel, context), ready: false, urls: [],
      })) : []),
      ...ownServerPairs.map(({ plan: rolePlan, srv }) => {
        const serverIdName = `${srv.id}-${rolePlan.id}`;
        const reused = prior.some(t => t.labels?.[serverLabel] === serverIdName);
        const port = reused ? undefined : allocatedPorts[portIdx++];
        const serverRow = { ...srv, id: serverIdName };
        return {
          ...planTerminal(serverRow, serverLabel, context, {
            cwd: resolve(rolePlan.cwd, srv.cwd ?? '.'),
            resolveCwd: resolve(projectRoot, srv.cwd ?? '.'),
            port,
            forRole: rolePlan.id,
            ...(port ? { extraEnv: { PORT: String(port), HC_TEAM_PORT: String(port) } } : {}),
          }),
          ready: false,
          urls: [],
        };
      }),
    ];
    const selectedTplIds = new Set(selected.flatMap(r => [r.id, r.templateId].filter(Boolean)));
    const activeSubstitutions = modelSubstitutions.filter(s => selectedTplIds.has(s.roleId));
    const result = {
      runId, presetId: id, projectRoot, parent, runDir, servers, roles,
      ...(meta.dynamicModels ? { dynamicModels: true } : {}),
      ...(activeSubstitutions.length ? { modelSubstitutions: activeSubstitutions } : {}),
    };
    if (options['dry-run']) return result;
    if (!existing) {
      await mkdir(runsDir, { recursive: true });
      await mkdir(runDir, { mode: 0o700 });
      await writeFile(snapshot, pretty(preset), { flag: 'wx', mode: 0o600 });
      await atomicWrite(metaPath, pretty(meta));
    }
    await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true })]);
    await Promise.all(roles.map(async plan => {
      if (!plan.worktree || plan.reason) return;
      try {
        await ensureWorktree(projectRoot, runId, plan.id);
      } catch (error) {
        plan.reason = messageOf(error);
        for (const srv of servers) {
          if (srv.forRole === plan.id && !srv.reason) srv.reason = `worktree failed: ${plan.reason}`;
        }
      }
    }));
    // Re-resolve per-role server executables against their actual worktree cwd now that worktrees exist.
    for (const srv of servers) {
      if (!srv.forRole || !srv.rawExe) continue;
      const rolePlan = roles.find(r => r.id === srv.forRole);
      if (rolePlan?.worktree && !rolePlan.reason) {
        try {
          srv.command[0] = resolveExecutable(srv.rawExe, srv.cwd);
          srv.reason = null;
        } catch (error) {
          srv.reason = messageOf(error);
        }
      }
    }
    await Promise.all(servers.map(async plan => {
      const server = prior.find(t => t.labels?.[serverLabel] === plan.id);
      if (server) {
        plan.address = server.address;
        plan.reason = null;
      } else {
        try { await spawnTerminal(plan, parent); } catch (error) { plan.reason = messageOf(error); }
      }
      if (plan.reason) process.stderr.write(`Warning: ${plan.name}: ${oneLine(plan.reason)}\n`);
    }));
    await waitForServers(servers, projectRoot);
    const task = options.task ?? '';
    await Promise.all(roles.map((plan, index) => {
      const heldLock = preLocked.get(plan.id) ?? null;
      preLocked.delete(plan.id);
      return launchRolePlan(selected[index], plan, {
        runId, presetId: id, preset, snapshot, meta, metaPath, routes, models, projectRoot, parent, task, locksDir,
        roleServers: servers.filter(srv => srv.forRole === plan.id),
        heldLock, usedNames,
      });
    }));
    const caller = process.env.HC_TERMINAL_ID;
    const allLiveForGuide = await listTerminals().catch(() => []);
    const liveInRunForGuide = allLiveForGuide.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel]);
    const failedRoleIds = new Set(roles.filter(r => !r.sent).map(r => r.id));
    const activeRoleEntries = new Map();
    for (const t of liveInRunForGuide) {
      const roleIdVal = t.labels[roleLabel];
      if (failedRoleIds.has(roleIdVal)) continue;
      const spec = findRoleSpec(preset, roleIdVal);
      activeRoleEntries.set(roleIdVal, { ...(spec ?? { id: roleIdVal, title: roleIdVal }), id: roleIdVal, address: t.address });
    }
    for (const role of roles.filter(r => r.sent)) {
      const spec = selected.find(r => r.id === role.id) ?? findRoleSpec(preset, role.id);
      activeRoleEntries.set(role.id, { ...(spec ?? { id: role.id, title: role.id }), id: role.id, address: role.address });
    }
    const activeRoleList = [...activeRoleEntries.values()];
    const activeIdsForGuide = new Set(activeRoleEntries.keys());
    const activeWorkflow = runWorkflow(preset, activeIdsForGuide);
    const sliceRole = sliceExampleRole(activeWorkflow, activeRoleList);
    const activeWriters = sliceRole ? [sliceRole] : [];
    const activeVerifiers = activeRoleList.filter(r => r.verify).map(r => r.id);
    const activeReporters = activeRoleList.filter(isReportRole).map(r => r.id);
    const readyServersList = servers.filter(srv => srv.urls?.length);
    const otherPresetRoles = await listAllPresetRoles({
      excludePresetId: id, currentPreset: preset, liveRoleIds: activeIdsForGuide,
      allTerminals: allLiveForGuide, projectRoot, runId,
    });
    const poGuide = await writePoGuide(runDir, {
      runId, preset, activeRoles: activeRoleList,
      verifyRoles: activeRoleList.filter(r => r.verify),
      servers: readyServersList,
      otherPresetRoles,
      dynamicModels: Boolean(meta.dynamicModels),
      modelPool: meta.modelPool ?? null,
    });
    const nextHint = buildPoNextHint({ runId, presetId: id, writers: activeWriters, verifiers: activeVerifiers, head: activeWorkflow.head });
    result.poGuide = poGuide;
    result.next = nextHint;
    if (options['notify-parent'] && parent !== null && caller !== parent) {
      const readyRoles = activeRoleList.map(r => `- ${r.id} (${r.address}): ${formatRoleHint(r) || r.id}`);
      const available = computeAvailableRoles(preset, activeIdsForGuide, allLiveForGuide, runId);
      const scalable = computeScalableRoles(preset, activeIdsForGuide, activeIdsForGuide, runId);
      const failedRoles = roles.filter(role => !role.sent).map(role => `- ${role.id}: failed (${role.reason ?? 'unknown'})`);
      const readyServers = readyServersList.map(srv => `- ${srv.id}: ${srv.urls.join(', ')}`);
      const writerExample = activeWriters[0] ?? '<role>';
      const otherByPreset = new Map();
      for (const r of otherPresetRoles) {
        if (r.idConflict) continue;
        if (!otherByPreset.has(r.presetId)) otherByPreset.set(r.presetId, []);
        otherByPreset.get(r.presetId).push(r.verify ? `${r.id}*` : r.id);
      }
      const otherPresetCompact = [...otherByPreset.entries()]
        .map(([pid, rids]) => rids.length === 1 ? `${pid}.${rids[0]}` : `${pid}.{${rids.join(',')}}`);
      const flowLines = workflowLines(activeWorkflow).map(line => line.slice(2));
      const startRule = intakeRule(activeWorkflow, runId, writerExample);
      const otherNonConflictCount = otherPresetRoles.filter(r => !r.idConflict).length;
      const otherPresetLine = !otherPresetCompact.length
        ? []
        : otherNonConflictCount <= 6
          ? [`Roles in other presets (*=verify; \`hc-team spawn --run ${runId} --from <preset>.<role> --json\`): ${otherPresetCompact.join(', ')}`]
          : [`Roles in other presets: ${otherNonConflictCount} across ${otherByPreset.size} presets (\`hc-team roles\` | \`spawn --from <preset>.<role>\`)`];
      const parentMessage = [
        `[hc-team] ${existing ? 'Added roles to' : 'Launched'} ${preset.name} (${id}) · run #${runId}`,
        ...(flowLines.length ? [`Default workflow (every active role has a stage; use each without being asked): ${flowLines.join(' | ')}`] : []),
        ...(readyRoles.length ? ['Active resident roles:', ...readyRoles] : ['Active resident roles: (none)']),
        ...(activeSubstitutions.length ? [
          `Temporary model overrides: ${activeSubstitutions.map(s => `${s.roleId}: ${formatIdentityLabel(s.from)} -> ${formatIdentityLabel(s.to)}${s.note ? ` (${s.note})` : ''}`).join('; ')}`,
        ] : []),
        ...(scalable.length ? [
          `Scale-out: ${scalable.map(s => `${s.role}${s.pairedRoles?.length ? ` (+${s.pairedRoles.join('+')} 1:1)` : ''} (${s.live.length}/${MAX_ROLE_INSTANCES} -> ${s.nextPair ? s.nextPair.join(' + ') : s.next}) · \`${s.command}\``).join('; ')}`,
        ] : []),
        ...(available.length ? [
          'Available preset roles to add:',
          ...available.map(r => `- ${r.id}: ${formatRoleHint(r)}${r.busyElsewhere ? ' [QA busy in another run]' : ''}`),
        ] : []),
        ...otherPresetLine,
        ...(readyServers.length ? ['Servers:', ...readyServers] : []),
        ...(failedRoles.length ? ['Unavailable:', ...failedRoles] : []),
        `PO guide: ${poGuide}`,
        ...(preset.po ? [`Preset PO protocol: ${preset.po}`] : []),
        `PO dispatch protocol (#${runId}):`,
        startRule
          ? `1. ${startRule} Queue back-to-back as needed.`
          : `1. Dispatch slices via \`hc-team send ${writerExample} "<goal>" --accept "<check>" --run ${runId}\` (back-to-back slices queue automatically).`,
        `2. \`hc-team ready\` auto-routes to verifiers (${activeVerifiers.join(', ') || 'none'}) and notifies you on ready/settled (no relay). Keep roles resident until \`hc-team stop ${runId}\`; close withdrawn slices via \`hc-team close <S#> "<reason>" --run ${runId}\`.`,
        `3. Context & decisions: \`hc-team refresh <role> --run ${runId} --context "<brief>" --json\` for heavy/polluted roles. ${formatDecisionPolicyLine(activeRoleList, runId)} Attach \`--context\`, \`--options\`, \`--recommend\`, \`--resume\` on user choices; dismiss unneeded items via \`--dismiss\`.`,
        ...(activeReporters.length ? [`4. ${reportRule(activeReporters, runId)}`] : []),
        ...(meta.dynamicModels ? [`Auto-fallback: on quota/rate limit run \`hc-team fallback <role> --run ${runId} --json\` (\`--exhausted-harness <h>\` if provider-wide).`] : []),
        `Live meter & compaction recovery: \`hc-team status ${runId}\` · \`hc-team po-brief --run ${runId}\` (full commands in \`PO.md\`).`,
      ].join('\n');
      try {
        await deliver(parent, parentMessage);
        result.parentNotified = true;
      } catch (error) {
        result.parentNotified = false;
        result.parentNoticeError = messageOf(error);
      }
    }
    return {
      ...result,
      servers: servers.map(({ id, address, name, ready, urls, reason, port, forRole }) => ({
        id, address, name, ready, urls, reason,
        ...(port ? { port } : {}),
        ...(forRole ? { forRole } : {}),
      })),
      roles: roles.map(({ id, address, name, sent, started, reason, briefPath, worktree, fallback }) => ({
        id, address, name, sent, started, reason, briefPath,
        ...(worktree ? { worktree } : {}),
        ...(fallback ? { fallback } : {}),
      })),
    };
  } finally {
    await releasePreLocks();
  }
}

async function replaceRoleSession(targetRoleId, options, { mode = 'fallback' } = {}) {
  const isRefresh = mode === 'refresh';
  if (!isId(targetRoleId, roleId)) throw new CliError(`Invalid role ID: ${targetRoleId}`);
  const allTerms = await listTerminals(undefined, { includeFinished: true });
  const liveTerms = allTerms.filter(t => t.state === 'live');
  const self = liveTerms.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run;
  if (runId !== undefined) {
    assertRunId(runId);
  } else {
    const runs = parentLiveRuns(liveTerms, self?.address);
    if (runs.length === 1) runId = runs[0];
    else if (runs.length > 1) throw new CliError(`Multiple live runs for parent (${runs.join(', ')}); pass --run <runId>`);
    else throw new CliError('Cannot infer run; pass --run <runId>');
  }
  const runDir = runPath(runId);
  const metaPath = join(runDir, 'meta.json');
  const snapshot = join(runDir, 'preset.json');
  const meta = await readJson(metaPath);
  if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
    || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
    throw new CliError(`Invalid metadata for run ${runId}`);
  }
  const { presetId: presetIdValue, projectRoot, parent } = meta;
  if (self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]) {
    throw new CliError(`Only the parent (PO) or operator can ${isRefresh ? 'refresh' : 'fallback'} a role`);
  }
  if (self && parent && self.address !== parent) {
    throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
  }
  const preset = await readSnapshot(snapshot);
  const baseSpec = findRoleSpec(preset, targetRoleId);
  if (!baseSpec) throw new CliError(`Unknown role ${targetRoleId} in run ${runId}`);
  const inRunAll = allTerms.filter(t => t.labels?.[runLabel] === runId);
  const inRunLive = inRunAll.filter(t => t.state === 'live');
  const oldTerm = inRunLive.find(t => t.labels?.[roleLabel] === targetRoleId)
    ?? inRunAll.findLast(t => t.labels?.[roleLabel] === targetRoleId)
    ?? null;
  const hasRecordedInstance = Boolean(oldTerm || meta.instanceCommands?.[targetRoleId] || preset.roles.some(r => r.id === targetRoleId));
  if (!hasRecordedInstance) {
    throw new CliError(`Role instance ${targetRoleId} has never been launched in run ${runId}`);
  }
  const currentCommand = meta.instanceCommands?.[targetRoleId] ?? baseSpec.command;
  const roleSpec = { ...baseSpec, id: targetRoleId, templateId: baseSpec.id, command: [...currentCommand] };
  const { routes, models } = await loadRoutes().catch(() => ({ routes: {}, models: null }));
  const extraCommands = [
    ...preset.roles.map(r => r.command),
    ...Object.values(meta.instanceCommands ?? {}),
  ].filter(c => Array.isArray(c) && c.length);
  const catalog = buildModelCatalog(routes, models, extraCommands);
  const currentIdn = extractCommandIdentity(roleSpec.command);
  const pool = meta.modelPool ?? { allowHarnesses: null, allowModels: null, exhaustedHarnesses: [], exhaustedModels: [] };
  const exhaustedHarnesses = new Set((pool.exhaustedHarnesses ?? []).map(normalizeHarness).filter(Boolean));
  const exhaustedModels = new Set((pool.exhaustedModels ?? []).filter(Boolean));
  if (!isRefresh) {
    const knownHarnesses = new Set(['claude', 'pi', 'agy', 'codex', ...Object.values(catalog).map(m => m.harness)]);
    if (options['exhausted-harness']) {
      for (const h of parseCsvSet(options['exhausted-harness'], normalizeHarness)) exhaustedHarnesses.add(h);
    }
    if (options.exhausted) {
      for (const item of parseCsvSet(options.exhausted)) {
        const nh = normalizeHarness(item);
        if (knownHarnesses.has(nh) && !findCatalogEntries(catalog, item).length) exhaustedHarnesses.add(nh);
        else exhaustedModels.add(item);
      }
    } else if (!options['exhausted-harness'] && !options.to) {
      if (currentIdn.model) exhaustedModels.add(modelKeyOf(currentIdn.harness, currentIdn.model));
      else if (currentIdn.harness) exhaustedHarnesses.add(currentIdn.harness);
    }
  }
  const routeSpec = roleSpec.route && Object.hasOwn(routes ?? {}, roleSpec.route) ? routes[roleSpec.route] : null;
  const enforceReadOnly = Boolean(currentIdn.hasReadOnlyFlag || routeSpec?.readOnly);
  const preferReadOnly = Boolean(enforceReadOnly || roleSpec.verify);
  let resolved;
  if (options.to) {
    const rawTo = String(options.to).trim();
    const colon = rawTo.lastIndexOf(':');
    const hasEffort = colon > 0 && EFFORT_ORDER.includes(rawTo.slice(colon + 1).toLowerCase());
    const modelRef = hasEffort ? rawTo.slice(0, colon) : rawTo;
    const reqEffort = hasEffort ? rawTo.slice(colon + 1).toLowerCase() : (currentIdn.effort ?? 'high');
    const matches = findCatalogEntries(catalog, modelRef);
    if (!matches.length) {
      throw new CliError(`Unknown target model ${modelRef}; available: ${Object.keys(catalog).sort().join(', ') || '(none)'}`);
    }
    const allowHSet = pool.allowHarnesses ? new Set(pool.allowHarnesses.map(normalizeHarness).filter(Boolean)) : null;
    const allowMSet = pool.allowModels ? new Set(pool.allowModels.filter(Boolean)) : null;
    const allowedMatches = options.force
      ? matches
      : matches.filter(def => isCandidateAllowed(def.harness, def.id, { allowHarnesses: allowHSet, allowModels: allowMSet }));
    if (!allowedMatches.length) {
      throw new CliError(`Target model ${modelRef} is outside run ${runId}'s allowed model pool; pass --force to override`);
    }
    const def = allowedMatches[0];
    const built = buildCommandFromModel(def, { effort: reqEffort, enforceReadOnly, preferReadOnly });
    if (!built) {
      throw new CliError(`Target model ${def.key} cannot preserve enforced read-only tool restrictions for ${targetRoleId}`);
    }
    resolved = {
      command: built.command,
      replaced: true,
      from: currentIdn,
      to: extractCommandIdentity(built.command),
      reason: isRefresh ? 'context-refresh-switch' : 'manual-fallback',
      note: isReportRole(roleSpec) && def.harness !== 'claude' ? 'Claude Artifact 미지원 · 마크다운 보고' : null,
    };
  } else if (isRefresh) {
    resolved = {
      command: [...roleSpec.command],
      replaced: false,
      from: currentIdn,
      to: currentIdn,
      reason: 'context-refresh',
      note: null,
    };
  } else {
    resolved = resolveRoleModel(roleSpec, {
      routes, models, extraCommands,
      allowHarnesses: pool.allowHarnesses ?? null,
      allowModels: pool.allowModels ?? null,
      excludeHarnesses: [...exhaustedHarnesses],
      excludeModels: [...exhaustedModels],
    });
    if (resolved.error || !resolved.replaced) {
      throw new CliError(`${resolved.error || `No fallback model available for ${targetRoleId}`} (exhausted harnesses: ${[...exhaustedHarnesses].join(', ') || 'none'}; exhausted models: ${[...exhaustedModels].join(', ') || 'none'})`);
    }
  }
  const inlineContext = typeof options.context === 'string' ? options.context.trim() : '';
  let contextFile = null;
  let fileContextText = '';
  if (isRefresh && options['context-file']) {
    contextFile = resolve(options['context-file']);
    const rawFile = await readBytes(contextFile, false);
    fileContextText = rawFile.toString('utf8').trim();
  }
  const curatedContext = [inlineContext, fileContextText].filter(Boolean).join('\n\n') || null;
  const skipResume = Boolean(isRefresh && options['no-resume']);
  const keepTail = isRefresh ? Boolean(options['keep-tail']) : true;
  const allEvents = await readAllEvents(runId);
  const slices = deriveSlices(allEvents, { hasParent: parent !== null });
  const activeSlices = skipResume
    ? []
    : slices.filter(s => s.owner === targetRoleId && !s.closed && ['active', 'fixing', 'needs-human', 'awaiting-po'].includes(s.phase));
  const queuedSlices = skipResume
    ? []
    : slices.filter(s => s.owner === targetRoleId && !s.closed && s.phase === 'queued');
  // Restore ALL unsubmitted reviews for this verifier regardless of whether another verifier already failed.
  const pendingReviews = !skipResume && roleSpec.verify
    ? slices.filter(s => !s.closed && s.round > 0 && s.verifiers.includes(targetRoleId) && !Object.hasOwn(s.verdicts ?? {}, targetRoleId))
    : [];
  const lastDirective = null;
  if (options['dry-run']) {
    return {
      runId, roleId: targetRoleId, mode, dryRun: true,
      oldAddress: oldTerm?.address ?? null,
      ...(Number.isInteger(oldTerm?.turn) ? { oldTurn: oldTerm.turn } : {}),
      from: currentIdn, to: resolved.to, command: resolved.command,
      reason: resolved.reason, ...(resolved.note ? { note: resolved.note } : {}),
      ...(isRefresh ? {
        curatedContext: Boolean(curatedContext),
        ...(contextFile ? { contextFile } : {}),
        keepTail,
      } : {
        exhaustedHarnesses: [...exhaustedHarnesses], exhaustedModels: [...exhaustedModels],
      }),
      resumedSlices: activeSlices.map(s => s.id),
      pendingReviews: pendingReviews.map(s => s.id),
    };
  }
  const locksDir = join(runDir, 'locks');
  const handoffsDir = join(runDir, 'handoffs');
  await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true }), mkdir(handoffsDir, { recursive: true })]);
  let result;
  await withFileLock(join(locksDir, `${targetRoleId}.lock`), async () => {
    const worktreePath = roleSpec.worktree ? join(runDir, 'worktrees', targetRoleId) : null;
    const roleCwd = oldTerm?.cwd || (worktreePath && await statFile(worktreePath) ? worktreePath : projectRoot);
    if (!await statFile(roleCwd)) throw new CliError(`Role working directory not found: ${roleCwd}`);
    const updatedRoleSpec = { ...roleSpec, command: resolved.command };
    const usedNames = new Set(inRunAll.map(t => t.name).filter(Boolean));
    const plan = {
      ...planTerminal(updatedRoleSpec, roleLabel, { runId, id: presetIdValue, projectRoot, parent, usedNames }, {
        cwd: roleCwd, worktree: worktreePath && roleCwd === worktreePath ? worktreePath : null, resolveCwd: projectRoot,
      }),
      sent: false,
      briefPath: join(runDir, 'briefs', `${targetRoleId}-${randomBytes(3).toString('hex')}.md`),
    };
    // Validate executable/plan BEFORE touching the running terminal so failures preserve the old session.
    if (plan.reason) throw new CliError(plan.reason);

    let handoffPath = null;
    if (keepTail && oldTerm?.address) {
      const screen = await hc(['read', oldTerm.address], { timeout: 3000 }).catch(() => '');
      if (screen && screen.trim()) {
        const tailLines = screen.split(/\r?\n/).filter(l => l.trim()).slice(-120).join('\n');
        if (tailLines) {
          handoffPath = join(handoffsDir, `${isRefresh ? 'refresh' : 'fallback'}-${targetRoleId}-${Date.now()}.txt`);
          await writeFile(handoffPath, `${tailLines}\n`, { mode: 0o600 });
        }
      }
    }
    const dirtyFiles = await exec('git', ['status', '--short'], { cwd: roleCwd })
      .then(r => r.stdout.split(/\r?\n/).map(l => l.trimEnd()).filter(Boolean).slice(0, 30))
      .catch(() => []);
    const roleServers = inRunLive
      .filter(t => typeof t.labels?.[serverLabel] === 'string' && t.labels[serverLabel].endsWith(`-${targetRoleId}`))
      .map(t => ({
        id: t.labels[serverLabel],
        urls: [t.labels?.['hj.url']].filter(Boolean),
        cwd: t.cwd ?? roleCwd,
      }));
    const fromLabel = formatIdentityLabel(currentIdn);
    const toLabel = formatIdentityLabel(resolved.to);
    const reasonText = options.reason?.trim() || (isRefresh ? 'context refresh' : 'quota/limit fallback');
    const continuation = {
      mode, fromLabel, toLabel, reason: reasonText, note: resolved.note,
      curatedContext, contextFile,
      handoffPath, dirtyFiles, activeSlices, queuedSlices, pendingReviews, lastDirective,
    };
    const resumeSummary = activeSlices.length
      ? `Continue ${activeSlices.map(s => `${s.id} (${s.summary})`).join('; ')}`
      : pendingReviews.length
        ? `Complete pending review for ${pendingReviews.map(s => `${s.id} r${s.round} from ${s.owner}`).join('; ')}`
        : '';
    const bbRefresh = await readRunBlackboard(runId, { hasParent: parent !== null, persist: false }).catch(() => null);
    const bbRefreshViews = bbRefresh ? blackboardViews(bbRefresh.state) : { facts: [], waivers: [] };
    await writeBrief(updatedRoleSpec, plan, snapshot, overlayPath(projectRoot, presetIdValue), resumeSummary, parent, {
      projectRoot, roleServers, preset, dynamicModels: Boolean(meta.dynamicModels), continuation,
      facts: bbRefreshViews.facts, waivers: bbRefreshViews.waivers,
    });
    const refreshHsEnv = hindsightEnvForMode(resolveRoleHindsightMode(updatedRoleSpec, meta));
    if (Object.keys(refreshHsEnv).length) {
      plan.extraEnv = { ...(plan.extraEnv ?? {}), ...refreshHsEnv };
    }
    if (plan.worktree && !plan.extraEnv?.CARGO_TARGET_DIR && await projectHasCargo(projectRoot)) {
      plan.extraEnv = { ...worktreeCargoEnv(runDir, targetRoleId, true, plan.extraEnv), ...(plan.extraEnv ?? {}) };
    }

    // Stage the replacement terminal and verify readiness BEFORE terminating the old terminal.
    const stagingPlan = {
      ...plan,
      labels: { ...plan.labels, 'hc.team.fallback': `staging:${targetRoleId}` },
    };
    delete stagingPlan.labels[roleLabel];
    try {
      await spawnTerminal(stagingPlan, parent);
      plan.address = stagingPlan.address;
      await waitForRole(plan.address);
    } catch (spawnErr) {
      if (stagingPlan.address) {
        await hc(['kill', stagingPlan.address]).catch(() => {});
        await hc(['rm', stagingPlan.address]).catch(() => {});
      }
      throw spawnErr;
    }

    // Replacement is live and ready — now terminate the old session cleanly (abort if live kill fails).
    if (oldTerm?.address) {
      if (oldTerm.state === 'live') {
        try {
          await hc(['kill', oldTerm.address]);
        } catch (killErr) {
          await hc(['kill', plan.address]).catch(() => {});
          await hc(['rm', plan.address]).catch(() => {});
          throw new CliError(`Could not terminate previous ${targetRoleId} (${oldTerm.address}); kept previous session and aborted ${mode}: ${messageOf(killErr)}`);
        }
      }
      await hc(['rm', oldTerm.address]).catch(() => {});
    }

    // Promote staging terminal to own hc.team.role=<targetRoleId>.
    await hc(['label', plan.address, `${roleLabel}=${targetRoleId}`, `hc.team.${isRefresh ? 'refresh' : 'fallback'}=active`]).catch(() => {});
    await delay(800);
    let kickoff;
    if (isRefresh) {
      const ctxPart = contextFile ? ` (and PO context ${contextFile})` : '';
      kickoff = resumeSummary
        ? `Read ${plan.briefPath}${ctxPart}${handoffPath ? ` (tail ${handoffPath})` : ''}. Clean context refresh (${reasonText}): ${oneLine(resumeSummary)} — follow the PO-curated context in your brief and inspect current workspace files before continuing.`
        : curatedContext
          ? `Read ${plan.briefPath}${ctxPart}. Clean context refresh (${reasonText}) with curated context from ${parent ? `parent (${parent})` : 'the operator'} — follow the brief and stand by for your next slice.`
          : `Read ${plan.briefPath}. Clean context refresh (${reasonText}). Stand by for fresh instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
    } else {
      kickoff = resumeSummary
        ? `Read ${plan.briefPath}${handoffPath ? ` (and previous session tail ${handoffPath})` : ''}. Model fallback from ${fromLabel} to ${toLabel}: ${oneLine(resumeSummary)} — inspect existing workspace changes and continue from where the previous session stopped.`
        : `Read ${plan.briefPath}. Model fallback from ${fromLabel} to ${toLabel}. Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
    }
    Object.assign(plan, await deliver(plan.address, kickoff));
    if (plan.sent && (resumeSummary || (isRefresh && curatedContext))) {
      const rawLabel = resumeSummary || `context refresh: ${reasonText}`;
      const labelSummary = [...oneLine(rawLabel).replaceAll('|', '/')].slice(0, 120).join('');
      await hc(['label', plan.address, `${taskLabel}=parent|${mode}|${labelSummary}`]).catch(() => {});
    }

    // Commit per-instance command (and exhausted pool for fallback only) inside snapshot.lock.
    let updatedPreset = preset;
    let updatedMeta = meta;
    if (!isRefresh || resolved.replaced) {
      const updated = await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
        const basePreset = latestPreset ?? preset;
        const baseMeta = latestMeta ?? meta;
        const nextPreset = updateSnapshotRoleCommand(basePreset, targetRoleId, resolved.command);
        const nextMeta = {
          ...baseMeta,
          instanceCommands: { ...(baseMeta.instanceCommands ?? {}), [targetRoleId]: [...resolved.command] },
          ...(!isRefresh ? {
            modelPool: mergeExhaustedPool(baseMeta.modelPool, {
              exhaustedHarnesses: [...exhaustedHarnesses],
              exhaustedModels: [...exhaustedModels],
            }),
          } : {}),
        };
        return { preset: nextPreset, meta: nextMeta, writePreset: nextPreset !== basePreset, writeMeta: true };
      });
      updatedPreset = updated.preset;
      updatedMeta = updated.meta;
    }

    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify({
      ts: new Date().toISOString(), from: 'parent', to: targetRoleId, kind: mode,
      summary: isRefresh
        ? `${fromLabel === toLabel ? toLabel : `${fromLabel} -> ${toLabel}`} (${reasonText})`
        : `${fromLabel} -> ${toLabel} (${reasonText})`,
      fromModel: fromLabel, toModel: toLabel, reason: reasonText,
      ...(isRefresh ? { curatedContext: Boolean(curatedContext), ...(contextFile ? { contextFile } : {}) } : {}),
      ...(activeSlices.length ? { slices: activeSlices.map(s => s.id) } : {}),
      ...(pendingReviews.length ? { pendingReviews: pendingReviews.map(s => s.id) } : {}),
    })}\n`, { mode: 0o600 });
    const refreshedLive = await listTerminals().catch(() => []);
    const liveRolesMap = new Map();
    for (const t of refreshedLive.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel])) {
      const rid = t.labels[roleLabel];
      const spec = findRoleSpec(updatedPreset, rid);
      const instCmd = updatedMeta?.instanceCommands?.[rid] ?? spec?.command;
      liveRolesMap.set(rid, { ...(spec ?? { id: rid, title: rid }), ...(instCmd ? { command: instCmd } : {}), id: rid, address: t.address });
    }
    liveRolesMap.set(targetRoleId, { ...updatedRoleSpec, address: plan.address });
    const activeRoleList = [...liveRolesMap.values()];
    const otherPresetRoles = await listAllPresetRoles({
      excludePresetId: presetIdValue, currentPreset: updatedPreset, liveRoleIds: new Set(liveRolesMap.keys()),
      allTerminals: refreshedLive, projectRoot, runId,
    }).catch(() => []);
    const poGuide = await writePoGuide(runDir, {
      runId, preset: updatedPreset, activeRoles: activeRoleList,
      verifyRoles: activeRoleList.filter(r => r.verify),
      servers: [], otherPresetRoles,
      dynamicModels: Boolean(updatedMeta?.dynamicModels),
      modelPool: updatedMeta?.modelPool ?? null,
    });
    result = {
      runId, roleId: targetRoleId, mode, oldAddress: oldTerm?.address ?? null,
      address: plan.address, name: plan.name, from: currentIdn, to: resolved.to, command: resolved.command,
      sent: plan.sent, started: plan.started, reason: plan.reason,
      ...(resolved.note ? { note: resolved.note } : {}),
      briefPath: plan.briefPath, handoffPath, poGuide,
      ...(isRefresh ? { curatedContext: Boolean(curatedContext), ...(contextFile ? { contextFile } : {}) } : {}),
      resumedSlices: activeSlices.map(s => s.id),
      pendingReviews: pendingReviews.map(s => s.id),
      ...(!isRefresh ? {
        exhaustedHarnesses: updatedMeta?.modelPool?.exhaustedHarnesses ?? [...exhaustedHarnesses],
        exhaustedModels: updatedMeta?.modelPool?.exhaustedModels ?? [...exhaustedModels],
      } : {}),
    };
  }, `${isRefresh ? 'Refresh' : 'Fallback'} for ${targetRoleId} is already in progress`);
  return result;
}

async function fallbackRole(targetRoleId, options) {
  return replaceRoleSession(targetRoleId, options, { mode: 'fallback' });
}

async function refreshRole(targetRoleId, options) {
  return replaceRoleSession(targetRoleId, options, { mode: 'refresh' });
}

function parentLiveRuns(terminals, address) {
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

async function spawnRole(options) {
  const fromRef = options.from?.trim();
  const terminals = await listTerminals();
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run;
  if (runId !== undefined) {
    assertRunId(runId);
  } else {
    const runs = parentLiveRuns(terminals, self?.address);
    if (runs.length === 1) runId = runs[0];
    else if (runs.length > 1) throw new CliError(`Multiple live runs for parent (${runs.join(', ')}); pass --run <runId>`);
    else throw new CliError('Cannot infer run; pass --run <runId>');
  }
  const runDir = runPath(runId);
  const metaPath = join(runDir, 'meta.json');
  const snapshot = join(runDir, 'preset.json');
  const meta = await readJson(metaPath);
  if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
    || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
    throw new CliError(`Invalid metadata for run ${runId}`);
  }
  const { presetId: presetIdValue, projectRoot, parent } = meta;
  if (self && parent && self.address !== parent) {
    throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
  }
  const preset = await readSnapshot(snapshot);
  const prior = terminals.filter(t => t.labels?.[runLabel] === runId);
  if (prior.some(t => t.labels?.[cwdLabel] !== projectRoot)) throw new CliError(`Run ${runId} is already in a different project`);

  const { routes } = await loadRoutes();
  let id, roleSpec, task;
  if (fromRef) {
    const dot = fromRef.indexOf('.');
    if (dot <= 0 || dot === fromRef.length - 1 || fromRef.indexOf('.', dot + 1) !== -1) {
      throw new CliError(`Invalid --from value: ${fromRef}; expected <presetId>.<roleId>`);
    }
    const sourcePresetId = fromRef.slice(0, dot);
    const sourceRoleId = fromRef.slice(dot + 1);
    assertPresetId(sourcePresetId);
    if (!isId(sourceRoleId, roleId)) throw new CliError(`Invalid source role ID: ${sourceRoleId}`);
    if (sourcePresetId === presetIdValue) {
      const taskFlag = options.task?.trim() ? ` --task "${oneLine(options.task.trim())}"` : '';
      throw new CliError(`Role ${sourceRoleId} belongs to current preset ${presetIdValue}; add it instead with: hc-team launch ${presetIdValue} --run ${runId} --roles ${sourceRoleId}${taskFlag} --json`);
    }
    const { preset: sourceAuthored } = await getPreset(sourcePresetId, projectRoot);
    const sourcePreset = resolveRoutes(sourceAuthored, routes);
    const sourceRole = sourcePreset.roles.find(r => r.id === sourceRoleId);
    if (!sourceRole) {
      const avail = sourcePreset.roles.map(r => r.id).join(', ') || '(none)';
      throw new CliError(`Unknown role ${sourceRoleId} in preset ${sourcePresetId}; available roles: ${avail}`);
    }
    if (sourceRole.routeError || !Array.isArray(sourceRole.command) || !sourceRole.command.length) {
      throw new CliError(sourceRole.routeError ?? `Role ${fromRef} has no resolvable command`);
    }
    id = options.id ?? sourceRole.id;
    if (!isId(id, roleId)) throw new CliError(`Invalid role ID: ${id}; must match ${roleId}`);
    const existingSpec = findRoleSpec(preset, id);
    if ((existingSpec && !existingSpec.adhoc) || prior.some(t => t.labels?.[roleLabel] === id)) {
      throw new CliError(`Role ID ${id} already exists in run ${runId}; pass --id <uniqueId> to import ${fromRef} alongside it`);
    }
    task = options.task?.trim() ?? '';
    const title = (options.title?.trim() || sourceRole.title);
    if (title.length > 60) throw new CliError('Role --title must be at most 60 characters');
    const owns = options.owns ? options.owns.split(',').map(s => s.trim()).filter(Boolean) : [...(sourceRole.owns ?? [])];
    const afterOpt = options.after !== undefined
      ? options.after.split(',').map(s => s.trim()).filter(Boolean)
      : [...(sourceRole.after ?? [])];
    const verify = Boolean(options.verify || sourceRole.verify);
    const readOnly = Boolean(options['read-only'] || verify || sourceRole.readOnly);
    roleSpec = {
      id,
      title,
      ...(sourceRole.route ? { route: sourceRole.route } : {}),
      command: [...sourceRole.command],
      default: false,
      readOnly,
      verify,
      scalable: false,
      worktree: Boolean(sourceRole.worktree),
      ownServer: false,
      adhoc: true,
      sourcePreset: sourcePresetId,
      sourceRole: sourceRole.id,
      skills: [...(sourceRole.skills ?? [])],
      tools: [...(sourceRole.tools ?? [])],
      owns,
      after: afterOpt,
      talksTo: [],
      checkpoints: [...(sourceRole.checkpoints ?? [])],
      instructions: sourceRole.instructions,
    };
  } else {
    id = options.id;
    if (!isId(id, roleId)) throw new CliError(`Invalid role ID: ${id ?? '(missing)'}; must match ${roleId}`);
    task = options.task?.trim();
    if (!task) throw new CliError('spawn requires a non-empty --task (or use --from <preset>.<role>)');
    const agent = options.agent?.trim();
    if (!agent) throw new CliError('spawn requires --agent <route> (or --from <preset>.<role>)');
    const title = (options.title?.trim() || id);
    if (title.length > 60) throw new CliError('Role --title must be at most 60 characters');
    if (!Object.hasOwn(routes, agent)) {
      const available = Object.keys(routes).sort().join(', ') || '(none)';
      throw new CliError(`Unknown route ${agent}; available routes: ${available}`);
    }
    const existingSpec = findRoleSpec(preset, id);
    if (existingSpec && !existingSpec.adhoc) {
      throw new CliError(`Role ${id} is defined in preset ${presetIdValue}; add it instead with: hc-team launch ${presetIdValue} --run ${runId} --roles ${id} --task "${oneLine(task)}" --json`);
    }
    if (prior.some(t => t.labels?.[roleLabel] === id)) {
      throw new CliError(`Role ${id} is already live in run ${runId}; send to it with: hc-team send ${id} "<summary>" --run ${runId} --kind handoff`);
    }
    const owns = options.owns ? options.owns.split(',').map(s => s.trim()).filter(Boolean) : [];
    const afterOpt = options.after !== undefined
      ? options.after.split(',').map(s => s.trim()).filter(Boolean)
      : [];
    const readOnly = Boolean(options['read-only'] || options.verify);
    const verify = Boolean(options.verify);
    roleSpec = {
      id,
      title,
      route: agent,
      command: [...routes[agent].command],
      default: false,
      readOnly,
      verify,
      scalable: false,
      worktree: false,
      ownServer: false,
      adhoc: true,
      skills: [],
      tools: [],
      owns,
      after: afterOpt,
      talksTo: [],
      checkpoints: [],
      instructions: verify
        ? `Ad-hoc verifier spawned by PO for run ${runId}. Verify each ready slice independently and reply via \`hc-team send <author> "<verdict>" --run ${runId} --slice <S#> --verdict pass|fail\`.`
        : `Ad-hoc specialist spawned by PO for run ${runId}. Complete the assigned task within your scope and report concise evidence via \`hc-team send parent "<summary>" --run ${runId} --kind result\`.`,
    };
  }

  // Inherit the run's active modelPool so spawned roles obey the same harness/model restrictions and exhausted set.
  const spawnPool = meta.modelPool ?? null;
  if (spawnPool && (spawnPool.allowHarnesses || spawnPool.allowModels || spawnPool.exhaustedHarnesses?.length || spawnPool.exhaustedModels?.length)) {
    const { routes: spawnRoutes, models: spawnModels } = await loadRoutes().catch(() => ({ routes: {}, models: null }));
    const poolRes = resolveRoleModel(roleSpec, {
      routes: spawnRoutes,
      models: spawnModels,
      extraCommands: [...preset.roles.map(r => r.command), roleSpec.command].filter(c => Array.isArray(c) && c.length),
      allowHarnesses: spawnPool.allowHarnesses ?? null,
      allowModels: spawnPool.allowModels ?? null,
      excludeHarnesses: spawnPool.exhaustedHarnesses?.length ? spawnPool.exhaustedHarnesses : null,
      excludeModels: spawnPool.exhaustedModels?.length ? spawnPool.exhaustedModels : null,
    });
    if (poolRes.error) throw new CliError(`No allowed fallback model for spawned role ${id}: ${poolRes.error}`);
    if (poolRes.replaced) roleSpec = { ...roleSpec, command: poolRes.command };
  }

  const usedNames = new Set(prior.map(t => t.name).filter(Boolean));
  const context = { runId, id: presetIdValue, projectRoot, parent, usedNames };
  const worktree = roleSpec.worktree ? join(runDir, 'worktrees', id) : null;
  const plan = {
    ...planTerminal(roleSpec, roleLabel, context, { cwd: worktree ?? projectRoot, worktree, resolveCwd: projectRoot }),
    sent: false,
    briefPath: join(runDir, 'briefs', `${id}-${randomBytes(3).toString('hex')}.md`),
  };
  if (options['dry-run']) {
    return {
      runId, presetId: presetIdValue, projectRoot, parent, runDir,
      role: {
        ...plan,
        ...(roleSpec.route ? { route: roleSpec.route } : {}),
        ...(roleSpec.sourcePreset ? { sourcePreset: roleSpec.sourcePreset, sourceRole: roleSpec.sourceRole } : {}),
        verify: roleSpec.verify,
        readOnly: roleSpec.readOnly,
        adhoc: true,
      },
    };
  }
  const locksDir = join(runDir, 'locks');
  await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true })]);
  if (plan.worktree && !plan.reason) {
    try { await ensureWorktree(projectRoot, runId, plan.id); } catch (error) { plan.reason = messageOf(error); }
  }
  const { preset: updatedPreset } = await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
    const latest = latestPreset ?? preset;
    const conflict = findRoleSpec(latest, id);
    if (conflict && !conflict.adhoc) {
      throw new CliError(`Role ${id} is defined in preset ${presetIdValue}; add it instead with: hc-team launch ${presetIdValue} --run ${runId} --roles ${id} --task "${oneLine(task)}" --json`);
    }
    const nextRoles = [...latest.roles.filter(r => r.id !== id), roleSpec];
    const nextMeta = latestMeta
      ? { ...latestMeta, instanceCommands: { ...(latestMeta.instanceCommands ?? {}), [id]: [...roleSpec.command] } }
      : latestMeta;
    return { preset: { ...latest, roles: nextRoles }, meta: nextMeta, writePreset: true, writeMeta: Boolean(nextMeta) };
  });
  const { routes: launchRoutes, models: launchModels } = await loadRoutes().catch(() => ({ routes: {}, models: null }));
  await launchRolePlan(roleSpec, plan, { runId, presetId: presetIdValue, preset: updatedPreset, snapshot, meta, metaPath: join(runDir, 'meta.json'), routes: launchRoutes, models: launchModels, projectRoot, parent, task, locksDir });
  const snapIds = new Set(updatedPreset.roles.map(r => r.id));
  const effectiveAfter = effAfter(roleSpec, snapIds);
  const droppedAfter = (roleSpec.after ?? []).filter(x => !snapIds.has(x));
  // The new role joins the run's default workflow: rewrite PO.md and name its stage.
  const allLive = await listTerminals().catch(() => []);
  const activeRoles = new Map(allLive.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel]).map(t => {
    const liveId = t.labels[roleLabel];
    return [liveId, { ...(findRoleSpec(updatedPreset, liveId) ?? { title: liveId }), id: liveId, address: t.address }];
  }));
  if (plan.sent) activeRoles.set(id, { ...roleSpec, address: plan.address });
  const activeList = [...activeRoles.values()];
  const poGuide = await writePoGuide(runDir, {
    runId, preset: updatedPreset, activeRoles: activeList, verifyRoles: activeList.filter(r => r.verify), servers: [],
    otherPresetRoles: await listAllPresetRoles({
      excludePresetId: presetIdValue, currentPreset: updatedPreset, liveRoleIds: new Set(activeRoles.keys()),
      allTerminals: allLive, projectRoot, runId,
    }),
  });
  const workflow = runWorkflow(updatedPreset, new Set(activeRoles.keys()));
  const flowNote = workflowLines(workflow).map(line => line.slice(2)).join(' | ');
  const routeNote = roleSpec.verify
    ? (effectiveAfter.length
      ? `reviews ${effectiveAfter.join(', ')}`
      : `${droppedAfter.length ? `after [${droppedAfter.join(', ')}] not in run → ` : ''}reviews all writable roles`)
    : isReportRole(roleSpec)
      ? 'auto report: every finished slice now reaches it as a report slice'
      : effectiveAfter.length
        ? `auto-takes over after ${effectiveAfter.join(', ')}`
        : workflow.head ? `takes slices you split from the ${workflow.intake.join(' → ')} analysis` : 'takes PO slices';
  const from = fromRef ? ` from ${fromRef}` : '';
  const next = [
    roleSpec.verify
      ? `Imported/spawned ${id} (verify · ${routeNote})${from}. Next \`hc-team ready\` will fan out automatically.`
      : isReportRole(roleSpec)
        ? `Imported/spawned ${id} (${routeNote})${from}. Relay its report link; do not send it slices.`
        : `Imported/spawned ${id} (${routeNote})${from}. Send slices via \`hc-team send ${id} "<goal>" --accept "<observable check>"${workflow.head && !effectiveAfter.length ? ' --upstream S<n>' : ''} --run ${runId}\`.`,
    ...(flowNote ? [`Default workflow: ${flowNote}`] : []),
  ].join(' ');
  return {
    runId, presetId: presetIdValue, projectRoot, parent, runDir, poGuide,
    role: {
      id: plan.id, address: plan.address, name: plan.name, sent: plan.sent,
      started: plan.started, reason: plan.reason, briefPath: plan.briefPath,
      ...(roleSpec.route ? { route: roleSpec.route } : {}),
      ...(roleSpec.sourcePreset ? { sourcePreset: roleSpec.sourcePreset, sourceRole: roleSpec.sourceRole } : {}),
      ...(plan.worktree ? { worktree: plan.worktree } : {}),
      after: effectiveAfter,
      verify: roleSpec.verify,
      readOnly: roleSpec.readOnly,
      adhoc: true,
    },
    next,
  };
}

// The report slice a finished slice hands to the run's report role(s).
function reportSliceText(slice, round, verdicts) {
  const checked = verdicts ? `verified r${round}: ${verdicts}` : `r${round}, no reviewer`;
  const preview = slice.url ? ` | preview: ${slice.url}` : '';
  return {
    summary: `Report finished ${slice.id} from ${slice.owner} (${checked}): ${slice.summary}${preview} | Update this run's single report artifact (create it on the first report) and put its link in your ready summary.`,
    accept: `The report says in plain words what ${slice.id} changed and its current state, shows on-screen evidence for UI changes, and lists unverified items with their source`,
  };
}

async function planDownstreamSlices({ preset, upstreamSlice, liveTakers, slices, inRun, runId, runDir, projectRoot, text = null }) {
  const created = [];
  const eventsToAppend = [];
  const liveMap = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const liveIds = new Set(liveMap.keys());
  const inputRef = upstreamSlice.artifact ?? upstreamSlice.diff ?? null;
  const childAccept = text?.accept || upstreamSlice.nextAccept || upstreamSlice.accept || 'Complete downstream verification';
  const childSummary = text?.summary || `Take over approved ${upstreamSlice.id} from ${upstreamSlice.owner} (execute per input below): ${upstreamSlice.summary}`;
  for (const { spec, liveInstances } of liveTakers) {
    // Idempotency: at most one auto child per (upstream, taker template).
    const alreadyExists = slices.some(s => s.upstream === upstreamSlice.id
      && (s.owner === spec.id || findRoleSpec(preset, s.owner)?.id === spec.id));
    if (alreadyExists) continue;
    const takerId = pickTakerInstance(liveInstances, slices);
    const takerTerm = liveMap.get(takerId);
    const childId = nextSliceId(slices);
    const activeForTaker = slices.find(s => s.owner === takerId && s.state === 'active');
    const takerCwd = takerTerm?.cwd || projectRoot;
    const baseTree = activeForTaker || spec.readOnly ? null : await captureBaseTreeOrWarn(takerCwd);
    const event = {
      ts: new Date().toISOString(),
      from: 'parent',
      to: takerId,
      kind: 'handoff',
      slice: childId,
      upstream: upstreamSlice.id,
      summary: childSummary,
      accept: childAccept,
      ...(inputRef ? { input: inputRef } : {}),
      ...(baseTree ? { tree: baseTree } : {}),
      ...(activeForTaker ? { queued: true } : {}),
      auto: true,
    };
    eventsToAppend.push(event);
    slices.push({
      id: childId,
      owner: takerId,
      summary: childSummary,
      accept: childAccept,
      upstream: upstreamSlice.id,
      input: inputRef,
      auto: true,
      state: activeForTaker ? 'queued' : 'active',
      round: 0,
    });
    const downstreamOfTaker = routeTargets(preset, takerId, liveIds);
    created.push({
      slice: childId,
      owner: takerId,
      address: takerTerm?.address ?? null,
      queued: Boolean(activeForTaker),
      queuedBehind: activeForTaker?.id ?? null,
      event,
      roleSpec: spec,
      hasTakers: downstreamOfTaker.liveTakers.length + downstreamOfTaker.missingTakers.length > 0,
    });
  }
  return { created, eventsToAppend };
}

async function deliverCreatedChildren(created, { runId, runDir }) {
  await Promise.all(created.map(async child => {
    if (child.queued || !child.address) return;
    const text = buildSliceHandoffText({
      sliceId: child.slice,
      summary: child.event.summary,
      accept: child.event.accept,
      runId, runDir,
      roleSpec: child.roleSpec,
      input: child.event.input ?? null,
      hasTakers: child.hasTakers,
    });
    await deliver(child.address, text).catch(() => {});
    const labelSummary = [...oneLine(`${child.slice}: ${child.event.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', child.address, `${taskLabel}=parent|handoff|${labelSummary}`]).catch(() => {});
  }));
}

function effectivePoNotify(meta, preset) {
  return meta?.poNotify ?? preset?.poNotify ?? 'all';
}

function effectivePeerDelivery(meta, preset) {
  return meta?.peerDelivery ?? preset?.peerDelivery ?? 'direct';
}

async function resolveTextInput(positionalText, options, label = 'Summary') {
  const fromFile = options.file !== undefined ? await readFile(resolve(options.file), 'utf8') : null;
  const fromStdin = options.stdin ? await readOptionalStdinText() : null;
  const sources = [positionalText !== undefined, fromFile !== null, Boolean(options.stdin)].filter(Boolean).length;
  if (sources > 1) throw new CliError(`Provide only one of positional ${label}, --file, or --stdin`);
  const raw = fromFile ?? fromStdin ?? positionalText ?? '';
  if (!String(raw).trim()) throw new CliError(`${label} must not be empty`);
  return String(raw).trim();
}

async function planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot }) {
  const unblocked = findUnblockedDepSlices(slices);
  if (!unblocked.length) return { promoted: [], eventsToAppend: [] };
  const liveMap = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const liveIds = new Set(liveMap.keys());
  const promoted = [];
  const eventsToAppend = [];
  for (const s of unblocked) {
    const ownerTerm = liveMap.get(s.owner);
    const ownerRole = preset ? findRoleSpec(preset, s.owner) : null;
    const ownerActive = slices.find(x => x.owner === s.owner && x.state === 'active' && x.id !== s.id);
    const queued = Boolean(ownerActive);
    const ownerCwd = ownerTerm?.cwd || projectRoot;
    const tree = !queued && ownerRole && !ownerRole.readOnly ? await captureBaseTreeOrWarn(ownerCwd) : null;
    const ev = {
      ts: new Date().toISOString(),
      from: 'parent',
      to: s.owner,
      kind: 'handoff',
      slice: s.id,
      summary: s.summary,
      accept: s.accept,
      ...(s.upstream ? { upstream: s.upstream } : {}),
      ...(s.input ? { input: s.input } : {}),
      ...(s.owns?.length ? { owns: s.owns } : {}),
      ...(s.tags?.length ? { tags: s.tags } : {}),
      ...(tree ? { tree } : {}),
      ...(queued ? { queued: true } : {}),
      dequeued: true,
      auto: true,
    };
    eventsToAppend.push(ev);
    s.state = queued ? 'queued' : 'active';
    s.phase = s.state;
    if (tree) s.baseTree = tree;
    const routes = preset && ownerRole ? routeTargets(preset, s.owner, liveIds) : { liveTakers: [], missingTakers: [] };
    promoted.push({
      slice: s.id,
      owner: s.owner,
      address: ownerTerm?.address ?? null,
      queued,
      queuedBehind: ownerActive?.id ?? null,
      event: ev,
      roleSpec: ownerRole,
      hasTakers: routes.liveTakers.length + routes.missingTakers.length > 0,
    });
  }
  return { promoted, eventsToAppend };
}

async function send(to, summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Summary');
  const verdict = options.verdict;
  if (verdict !== undefined && !verdictValues.has(verdict)) {
    throw new CliError(`Invalid verdict: ${verdict}; expected pass or fail`);
  }
  const sliceOpt = options.slice;
  if (sliceOpt !== undefined && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const upstreamOpt = options.upstream;
  if (upstreamOpt !== undefined && !sliceIdPattern.test(upstreamOpt)) {
    throw new CliError(`Invalid upstream slice ID: ${upstreamOpt}; expected S1, S2, ...`);
  }
  if (verdict !== undefined && !sliceOpt) {
    throw new CliError('--verdict requires --slice <S#>');
  }
  const kind = options.kind ?? (verdict !== undefined ? 'review' : 'handoff');
  if (!kinds.has(kind)) throw new CliError(`Invalid message kind: ${kind}`);
  if (options.run !== undefined) assertRunId(options.run);
  const terminals = await listTerminals();
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run ?? self?.labels?.[runLabel];
  if (!runId && self) {
    const ownedRuns = parentLiveRuns(terminals, self.address);
    if (ownedRuns.length === 1) {
      runId = ownedRuns[0];
    } else if (ownedRuns.length > 1) {
      const matching = ownedRuns.filter(rid => terminals.some(t => t.labels?.[runLabel] === rid && t.labels?.[roleLabel] === to));
      if (matching.length === 1) runId = matching[0];
      else throw new CliError(`Multiple live runs for parent (${ownedRuns.join(', ')}); pass --run <runId>`);
    }
  }
  if (!runId) throw new CliError('Cannot infer run and sender; pass --run <runId> (and --from <role|parent>)');
  assertRunId(runId);
  const runDir = runPath(runId);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  const runParent = meta?.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  const projectRoot = meta?.projectRoot ?? inRun[0]?.labels?.[cwdLabel] ?? process.cwd();
  const selfIsRoleInRun = Boolean(self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]);
  const selfIsParentOfRun = Boolean(self && runParent && self.address === runParent);
  const from = options.from ?? (selfIsRoleInRun ? self.labels[roleLabel] : selfIsParentOfRun ? 'parent' : null);
  if (!from) throw new CliError(`Cannot infer sender for run ${runId}; pass --from <role|parent>`);
  const preset = await readSnapshot(join(runDir, 'preset.json'));
  const isParentSender = from === 'parent';
  let sender = null;
  let role = null;
  if (isParentSender) {
    if (self && !selfIsParentOfRun) throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
    if (to === 'parent') throw new CliError('Parent cannot send a message to parent');
  } else {
    if (selfIsParentOfRun && !selfIsRoleInRun) {
      throw new CliError(`Parent terminal ${self.address} must send as --from parent (or omit --from), not ${from}`);
    }
    sender = inRun.find(t => t.labels[roleLabel] === from);
    if (!sender) throw new CliError(`No live sender role ${from} in run ${runId}`);
    role = findRoleSpec(preset, from);
    if (!role) throw new CliError(`Unknown sender role ${from} in run ${runId}`);
  }
  const targetRole = to === 'parent' ? null : findRoleSpec(preset, to);
  let targetTerminal = null;
  let target = null;
  if (to === 'parent') {
    const parentAddr = sender.labels[parentLabel] ?? runParent;
    targetTerminal = terminals.find(t => t.address === parentAddr) ?? null;
    target = isAgent(targetTerminal) ? parentAddr : null;
  } else {
    targetTerminal = inRun.find(t => t.labels[roleLabel] === to) ?? null;
    target = targetTerminal?.address ?? null;
    if (!target) {
      const scaledLive = inRun
        .map(t => t.labels[roleLabel])
        .filter(rid => rid && rid.startsWith(`${to}-`) && /^\d+$/.test(rid.slice(to.length + 1)));
      if (scaledLive.length) {
        throw new CliError(`Role ${to} is running as scaled instances (${scaledLive.join(', ')}); send to a specific instance ID`);
      }
      if (targetRole && !targetRole.adhoc) {
        throw new CliError(`Role ${to} is not live in run ${runId}; add it with: hc-team launch ${preset.id} --run ${runId} --roles ${to} --task "${oneLine(summary)}" --json`);
      }
      const activeIds = inRun.map(t => t.labels[roleLabel]).filter(Boolean);
      const availIds = computeAvailableRoles(preset, new Set(activeIds), terminals, runId).map(r => r.id);
      const otherRoles = await listAllPresetRoles({
        excludePresetId: preset.id, currentPreset: preset, liveRoleIds: new Set(activeIds),
        allTerminals: terminals, projectRoot, runId,
      });
      const crossMatches = otherRoles.filter(r => r.id === to);
      if (crossMatches.length) {
        throw new CliError(`Role ${to} is not in preset ${preset.id}, but exists in other preset(s) (${crossMatches.map(m => m.ref).join(', ')}); import it into this run with: hc-team spawn --run ${runId} --from ${crossMatches[0].ref} --task "${oneLine(summary)}" --json`);
      }
      throw new CliError(`Unknown target role ${to} in run ${runId}. Active: ${activeIds.join(', ') || '(none)'}; Available in preset: ${availIds.join(', ') || '(none)'}; Or import from another preset (\`hc-team roles\`) or spawn an ad-hoc specialist: hc-team spawn --run ${runId} --id ${to} --title "${to}" --agent <route> --task "${oneLine(summary)}" --json`);
    }
    if (!isParentSender && verdict === undefined && !role.adhoc && !targetRole?.adhoc && !isAfterConnected(preset, from, to)) {
      const pair = pairRelation(preset, from, to);
      const siblingScalable = targetRole && role.scalable && role.id === targetRole.id && from !== to;
      if (pair && !pair.matched) {
        process.stderr.write(`Warning: ${from} is paired 1:1 with ${pair.expectedForA}, not ${to}\n`);
      } else if (!siblingScalable && !role.talksTo.includes(to) && !role.talksTo.includes(targetRole?.id)) {
        process.stderr.write(`Warning: ${from}.talksTo does not include ${to}\n`);
      }
    }
  }
  const locksDir = join(runDir, 'locks');
  const eventsLock = join(locksDir, 'events.lock');
  const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
  const targetRoutes = targetRole ? routeTargets(preset, to, liveIds) : { reviewers: [], liveTakers: [], missingTakers: [] };
  const targetHasDownstream = targetRoutes.liveTakers.length + targetRoutes.missingTakers.length > 0;
  const isWritableSlice = isParentSender && kind === 'handoff' && targetRole && !targetRole.readOnly && sliceOpt === undefined;
  const isReadOnlyArtifactSlice = isParentSender && kind === 'handoff' && targetRole && targetRole.readOnly && !targetRole.verify && sliceOpt === undefined && Boolean(options.accept?.trim());
  if (isParentSender && kind === 'handoff' && targetRole && targetRole.readOnly && !targetRole.verify && sliceOpt === undefined && !options.accept?.trim() && targetHasDownstream) {
    const downstreamNames = [...targetRoutes.liveTakers.map(t => t.spec.id), ...targetRoutes.missingTakers].join(', ');
    throw new CliError(`Role ${to} feeds downstream stage(s) (${downstreamNames}); pass --accept "<observable check>" to open a tracked slice (or use --kind ask for a plain question)`);
  }
  const isNewSlice = isWritableSlice || isReadOnlyArtifactSlice;
  // A new slice with no upstream that skips the run's analysis head is new work entering mid-flow.
  const workflow = runWorkflow(preset, liveIds);
  const workflowHint = isNewSlice && workflow.head && !upstreamOpt && !workflow.intake.includes(targetRole.id) && !isReportRole(targetRole)
    ? `this run's default workflow starts new work at ${workflow.head}: send the request there first with \`hc-team send ${workflow.head} "<request>" --accept "<what the analysis must settle>" --run ${runId}\` and split its result with \`--upstream S<n>\`; skip it only for follow-up work that analysis already covers.`
    : null;
  if (workflowHint) process.stderr.write(`Warning: ${workflowHint}\n`);
  if (isNewSlice) {
    const accept = options.accept?.trim();
    if (!accept) {
      throw new CliError('Slice needs --accept "<observable check>" (or pass --slice <S#> to update an existing slice)');
    }
    const dependsOn = options['depends-on']
      ? [...new Set(String(options['depends-on']).split(',').map(s => s.trim()).filter(Boolean))]
      : [];
    for (const depId of dependsOn) {
      if (!sliceIdPattern.test(depId)) throw new CliError(`Invalid --depends-on slice ID: ${depId}; expected S1, S2, ...`);
    }
    const owns = options.owns
      ? [...new Set(String(options.owns).split(',').map(s => s.trim()).filter(Boolean))]
      : [];
    const tags = options.tags
      ? [...new Set(String(options.tags).split(',').map(s => s.trim().toLowerCase()).filter(Boolean))]
      : [];
    await mkdir(locksDir, { recursive: true });
    let event, queuedBehind = null, upstreamInput = null, openUnclosed = [], unmetDeps = [], writeSetConflicts = [];
    await withFileLock(eventsLock, async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const { slices } = blackboardViews(bb);
      const sliceId = nextSliceId(slices);
      if (upstreamOpt) {
        const up = slices.find(s => s.id === upstreamOpt);
        upstreamInput = up?.artifact ?? up?.diff ?? null;
      }
      if (dependsOn.length) {
        unmetDeps = dependsOn.filter(depId => {
          const dep = slices.find(s => s.id === depId);
          return !(dep && (dep.closed || dep.phase === 'done'));
        });
      }
      if (owns.length && !targetRole.worktree) {
        writeSetConflicts = findWriteSetConflicts(slices, owns, { excludeOwner: to });
        if (writeSetConflicts.length && options['strict-owns']) {
          const desc = writeSetConflicts.map(c => `${c.slice}(${c.owner}): ${c.overlaps.map(o => `${o.requested}↔${o.existing}`).join(', ')}`).join('; ');
          throw new CliError(`Write-Set conflict on non-worktree role ${to}: ${desc}`);
        }
      }
      openUnclosed = slices
        .filter(s => s.owner === to && !s.closed && ['fixing', 'needs-human', 'awaiting-po'].includes(s.phase))
        .map(s => ({ slice: s.id, phase: s.phase }));
      const activeForTarget = slices.find(s => s.owner === to && s.state === 'active');
      const targetCwd = targetTerminal?.cwd || projectRoot;
      const deferLaunch = unmetDeps.length > 0 || Boolean(activeForTarget);
      const baseTree = deferLaunch || targetRole.readOnly ? null : await captureBaseTreeOrWarn(targetCwd);
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceId, accept,
        ...(upstreamOpt ? { upstream: upstreamOpt } : {}),
        ...(upstreamInput ? { input: upstreamInput } : {}),
        ...(dependsOn.length ? { dependsOn } : {}),
        ...(unmetDeps.length ? { waitingDeps: true } : {}),
        ...(owns.length ? { owns } : {}),
        ...(tags.length ? { tags } : {}),
        ...(baseTree ? { tree: baseTree } : {}),
        ...(!unmetDeps.length && activeForTarget ? { queued: true } : {}),
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      queuedBehind = !unmetDeps.length ? (activeForTarget?.id ?? null) : null;
      await appendRunEvents(runId, [event], { hasParent: runParent !== null });
    }, 'Run event log is busy', { waitMs: 5000 });
    const autoTargets = [...targetRoutes.reviewers, ...targetRoutes.liveTakers.map(t => t.spec.id)];
    const unclosedHint = openUnclosed.length
      ? `Open unclosed slice(s) on ${to}: ${openUnclosed.map(s => `${s.slice} (${s.phase})`).join(', ')}. If withdrawn/superseded, run: hc-team close ${openUnclosed[0].slice} "<reason>" --run ${runId}`
      : null;
    if (unclosedHint) process.stderr.write(`Warning: ${unclosedHint}\n`);
    if (writeSetConflicts.length) {
      const conflictDesc = writeSetConflicts.map(c => `${c.slice}(${c.owner})`).join(', ');
      process.stderr.write(`Warning: Write-Set overlap with active slice(s): ${conflictDesc} — consider --depends-on ${writeSetConflicts.map(c => c.slice).join(',')} or worktree isolation\n`);
    }
    const dispatchState = unmetDeps.length
      ? `Waiting ${event.slice} → ${to} (depends on ${unmetDeps.join(', ')}).`
      : queuedBehind
        ? `Queued ${event.slice} → ${to} (after ${queuedBehind}).`
        : `Sent ${event.slice} → ${to}.`;
    const nextBase = autoTargets.length
      ? `${dispatchState} Auto-routes on ready: ${autoTargets.join(', ')}.`
      : dispatchState;
    const next = unclosedHint ? `${nextBase} ${unclosedHint}` : nextBase;
    const hint = {
      ...(workflowHint ? { workflowHint } : {}),
      ...(openUnclosed.length ? { openUnclosedSlices: openUnclosed } : {}),
      ...(writeSetConflicts.length ? { writeSetConflicts } : {}),
    };
    if (unmetDeps.length) {
      return { runId, ...event, address: target, sent: false, waitingDeps: true, unmetDeps, next, ...hint };
    }
    if (queuedBehind) {
      return { runId, ...event, address: target, sent: false, queued: true, queuedBehind, next, ...hint };
    }
    const text = buildSliceHandoffText({
      sliceId: event.slice,
      summary: owns.length ? `${summary} [owns: ${owns.join(', ')}]` : summary,
      accept: event.accept, runId, runDir,
      roleSpec: targetRole,
      artifact: event.artifact,
      input: event.input,
      hasTakers: targetHasDownstream,
    });
    const delivery = await deliver(target, text);
    const labelSummary = [...oneLine(`${event.slice}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
    return { runId, ...event, address: target, ...delivery, next, ...hint };
  }

  if (verdict !== undefined) {
    await mkdir(locksDir, { recursive: true });
    let event, settledLine = null, settledSummary = null;
    let round = 1;
    let createdChildren = [];
    let unblockedSlices = [];
    let missingTakersNotice = null;
    let queuedHuman = null;
    let suppressParentWake = false;
    let promotedStage2 = [];
    const poNotify = effectivePoNotify(meta, preset);
    await withFileLock(eventsLock, async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const { slices, humanItems } = blackboardViews(bb);
      const sliceObj = slices.find(s => s.id === sliceOpt);
      if (sliceObj?.closed) {
        throw new CliError(`Slice ${sliceOpt} is already closed; ignoring late verdict`);
      }
      round = sliceObj?.round || 1;
      if (options.round !== undefined) {
        const reqRound = Number.parseInt(String(options.round), 10);
        if (!Number.isInteger(reqRound) || reqRound < 1) {
          throw new CliError(`Invalid --round value: ${options.round}; expected positive integer`);
        }
        if (reqRound !== round) {
          throw new CliError(`Stale verdict for ${sliceOpt} r${reqRound}; current round is r${round}`);
        }
      }
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceOpt, round, verdict,
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      const toWrite = [event];
      if (options.human?.trim()) {
        const builtH = buildHumanNeedRecord(humanItems, {
          summary: options.human,
          category: options['human-category'] ?? 'other',
          action: options['human-action'],
          impact: options['human-impact'],
          slice: sliceOpt,
          url: options['human-url'],
          key: options['human-key'],
          from,
        });
        toWrite.push(builtH.event);
        queuedHuman = { id: builtH.humanId, merged: builtH.merged, summary: builtH.event.summary, category: builtH.event.category };
      }
      const fanned = sliceObj?.verifiers ?? [];
      const liveFanned = fanned.filter(id => inRun.some(t => t.labels?.[roleLabel] === id));
      const verdicts = { ...(sliceObj?.verdicts ?? {}), [from]: { verdict, summary, ts: event.ts, round } };
      // P1-4 safety invariant: NEVER drop recorded verdicts (especially FAIL!) when a verifier exits before settle.
      const recordedFanned = fanned.filter(id => Object.hasOwn(verdicts, id));
      const countedFanned = [...new Set([...liveFanned, ...recordedFanned])];
      if (liveFanned.length > 0 && liveFanned.every(id => Object.hasOwn(verdicts, id)) && (sliceObj?.settledRound ?? 0) < round) {
        const anyFail = countedFanned.some(id => verdicts[id].verdict === 'fail');
        // Early-Fail 2-Stage Verification: promote pending Stage-2 verifiers ONLY when Stage-1 passes!
        const pendingS2 = (!anyFail && Array.isArray(sliceObj?.pendingStage2Verifiers))
          ? sliceObj.pendingStage2Verifiers
            .map(id => ({ id, address: inRun.find(t => t.labels?.[roleLabel] === id)?.address }))
            .filter(v => v.address && !fanned.includes(v.id))
          : [];
        const deadS2 = (!anyFail && Array.isArray(sliceObj?.pendingStage2Verifiers))
          ? sliceObj.pendingStage2Verifiers.filter(id => !fanned.includes(id) && !inRun.some(t => t.labels?.[roleLabel] === id))
          : [];
        if (pendingS2.length > 0) {
          promotedStage2 = pendingS2.map(v => ({
            ...v,
            owner: sliceObj.owner,
            round,
            meta: sliceObj.stage2Meta ?? {
              summary: sliceObj.summary ?? '',
              accept: sliceObj.accept ?? '',
              url: sliceObj.url ?? null,
              diff: sliceObj.diff ?? null,
              artifact: sliceObj.artifact ?? null,
              stat: sliceObj.stat ?? null,
            },
          }));
          const s2Ts = new Date().toISOString();
          for (const v of promotedStage2) {
            toWrite.push({
              ts: s2Ts,
              from: sliceObj.owner,
              to: v.id,
              kind: 'ready',
              stage2Promoted: true,
              slice: sliceOpt,
              round,
              summary: v.meta.summary,
              ...(v.meta.accept ? { accept: v.meta.accept } : {}),
              url: v.meta.url,
              ...(v.meta.diff ? { diff: v.meta.diff } : {}),
              ...(v.meta.artifact ? { artifact: v.meta.artifact } : {}),
              ...(v.meta.stat ? { stat: v.meta.stat } : {}),
            });
          }
        } else {
        settledSummary = countedFanned.map(id => `${id} ${verdicts[id].verdict === 'pass' ? '✓' : '✗'}`).join(' · ');
        const failHighlights = anyFail ? formatVerdictHighlights(verdicts, countedFanned) : '';
        const passOutcome = deadS2.length > 0 ? 'passed-s2-skipped' : 'passed';
        const settledEvent = {
          ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'result',
          slice: sliceOpt, round, settled: true, summary: settledSummary,
          ...(failHighlights ? { failHighlights } : {}),
          ...(deadS2.length ? { skippedStage2Verifiers: deadS2, outcome: passOutcome } : {}),
          verdicts: Object.fromEntries(countedFanned.map(id => [id, verdicts[id].verdict])),
        };
        toWrite.push(settledEvent);
        let handoffPart = '';
        if (!anyFail && sliceObj) {
          sliceObj.closed = true;
          sliceObj.outcome = passOutcome;
          sliceObj.phase = 'done';
          const routes = routeTargets(preset, sliceObj.owner, liveIds);
          if (routes.liveTakers.length) {
            const planned = await planDownstreamSlices({
              preset, upstreamSlice: sliceObj, liveTakers: routes.liveTakers,
              slices, inRun, runId, runDir, projectRoot,
            });
            createdChildren = planned.created;
            toWrite.push(...planned.eventsToAppend);
            if (createdChildren.length) {
              handoffPart = ` → handed off: ${createdChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}.`;
            }
          }
          if (routes.missingTakers.length) {
            missingTakersNotice = routes.missingTakers
              .map(tid => `hc-team launch ${preset.id} --run ${runId} --roles ${tid} --json && hc-team send ${tid} "Continue from ${sliceOpt}" --accept "${oneLine(sliceObj.nextAccept || sliceObj.accept || 'Verify output')}" --upstream ${sliceOpt} --run ${runId}`)
              .join(' ; ');
            handoffPart += ` → Downstream not live (${routes.missingTakers.join(', ')}): ${missingTakersNotice}`;
          } else if (!routes.liveTakers.length && routes.reporters.length) {
            const report = await planDownstreamSlices({
              preset, upstreamSlice: sliceObj, liveTakers: routes.reporters,
              slices, inRun, runId, runDir, projectRoot,
              text: reportSliceText(sliceObj, round, settledSummary),
            });
            createdChildren.push(...report.created);
            toWrite.push(...report.eventsToAppend);
            if (report.created.length) {
              handoffPart += ` → report: ${report.created.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}; relay its link to the user when it readies.`;
            }
          }
          // Wave DAG: auto-promote any blocked-dep slices whose dependencies are now satisfied.
          const depPlan = await planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot });
          unblockedSlices = depPlan.promoted;
          toWrite.push(...depPlan.eventsToAppend);
          if (unblockedSlices.length) {
            handoffPart += ` → unblocked: ${unblockedSlices.map(u => `${u.slice}→${u.owner}${u.queued ? ' (queued)' : ''}`).join(', ')}.`;
          }
        }
        if (deadS2.length) {
          handoffPart += ` ⚠️ Stage-2 verifier(s) not live (${deadS2.join(', ')}) — Stage-2 verification skipped.`;
        }
        const lineagePrefix = sliceObj?.upstream ? `${sliceObj.upstream}→${sliceOpt}` : sliceOpt;
        const failDetailPart = failHighlights ? ` | ${failHighlights}` : '';
        settledLine = `[${lineagePrefix} r${round} settled] ${settledSummary}${anyFail ? `${failDetailPart} → author fixing; wait for next round (or \`hc-team close ${sliceOpt} "<reason>" --run ${runId}\` if withdrawing/superseding).` : (handoffPart || ' → All checks passed.')}`;

        // Interrupt budget: suppress routine PTY wakeups into PO coalesced inbox when poNotify !== 'all'.
        const routinePass = !anyFail && !missingTakersNotice && deadS2.length === 0;
        const routineFirstRoundFail = anyFail && round === 1 && poNotify === 'exceptions';
        if (poNotify !== 'all' && (routinePass || routineFirstRoundFail)) {
          suppressParentWake = true;
          toWrite.push({
            ts: new Date().toISOString(),
            from: 'system',
            to: 'parent',
            kind: 'po-inbox',
            item: {
              id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
              ts: new Date().toISOString(),
              kind: anyFail ? 'settled-fail' : 'settled-pass',
              slice: sliceOpt,
              round,
              from: 'system',
              summary: anyFail ? `${settledSummary} | ${failHighlights}` : `${settledSummary}${handoffPart || ' — All checks passed.'}`,
            },
          });
        }
        }
      }
      await appendRunEvents(runId, toWrite, { hasParent: runParent !== null });
    }, 'Run event log is busy', { waitMs: 5000 });
    const artifactPart = event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`;
    const retryPart = verdict === 'fail' ? ` | Fix & re-ready: hc-team ready ${sliceOpt} "<what changed>" --run ${runId}` : '';
    const delivery = target
      ? await deliver(target, `[${kind} ${sliceOpt} ${verdict} ← ${from}] ${summary}${artifactPart}${retryPart}`)
      : { sent: false };
    if (promotedStage2.length) {
      await Promise.all(promotedStage2.map(async v => {
        const acceptPart = v.meta.accept ? ` | accept: ${v.meta.accept}` : '';
        const previewPart = v.meta.url ? v.meta.url : 'none';
        const diffPart = v.meta.diff ? ` | diff: ${v.meta.diff}${v.meta.stat ? ` (${v.meta.stat})` : ''}` : '';
        const artPart = v.meta.artifact ? ` | artifact: ${v.meta.artifact}` : '';
        const text = `[${sliceOpt} r${round} Stage-2 ← ${v.owner}] (Stage-1 PASS) ${v.meta.summary}${acceptPart} | preview: ${previewPart}${diffPart}${artPart} | Reply: hc-team send ${v.owner} "<verdict + evidence>" --run ${runId} --slice ${sliceOpt} --round ${round} --verdict pass|fail`;
        await deliver(v.address, text).catch(() => {});
      }));
    }
    const toDeliver = [...createdChildren, ...unblockedSlices];
    if (toDeliver.length) {
      await deliverCreatedChildren(toDeliver, { runId, runDir });
    }
    let parentSettled = false;
    if (settledLine && !suppressParentWake && runParent && isAgent(terminals.find(t => t.address === runParent))) {
      await deliver(runParent, settledLine).then(() => { parentSettled = true; }).catch(() => {});
    }
    const labelSummary = [...oneLine(`${sliceOpt} ${verdict}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    if (!isParentSender && sender) {
      await hc(['label', sender.address, `${lastLabel}=${kind}|${to}|${labelSummary}`]);
    }
    if (target && to !== 'parent') {
      await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
    }
    return {
      runId, ...event, address: target ?? null, ...delivery,
      ...(settledSummary ? { settled: settledSummary, parentSettled, ...(suppressParentWake ? { queuedInPoInbox: true } : {}) } : {}),
      ...(promotedStage2.length ? { promotedStage2: promotedStage2.map(v => v.id) } : {}),
      ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceOpt, queued: c.queued })) } : {}),
      ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
      ...(queuedHuman ? { humanItem: queuedHuman } : {}),
    };
  }

  const poNotify = effectivePoNotify(meta, preset);
  const peerDelivery = effectivePeerDelivery(meta, preset);
  const targetState = typeof targetTerminal?.status === 'string' ? targetTerminal.status : targetTerminal?.status?.state;
  // Never defer urgent `ask` or `blocked` peer alerts into mailbox (mirrors PO interrupt policy).
  const deferToPeerMailbox = !isParentSender && to !== 'parent' && !options.urgent
    && !['blocked', 'ask'].includes(kind)
    && (Boolean(options.defer) || peerDelivery === 'mailbox')
    && targetState === 'working';
  const deferToPoInbox = !isParentSender && to === 'parent' && !options.urgent
    && poNotify !== 'all'
    && !['blocked', 'ask'].includes(kind);

  const event = {
    ts: new Date().toISOString(), from, to, kind, summary,
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(options.accept?.trim() ? { accept: options.accept.trim() } : {}),
    ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
    ...(deferToPeerMailbox ? { deferredMailbox: true } : {}),
    ...(deferToPoInbox ? { queuedPoInbox: true } : {}),
  };
  let delivery = { sent: false };
  const extraEvents = [];
  if (deferToPeerMailbox) {
    extraEvents.push({
      ts: event.ts, from, to, kind: 'mailbox-put',
      item: {
        id: `mb-${Date.now()}-${randomBytes(4).toString('hex')}`,
        ts: event.ts, from, kind,
        ...(sliceOpt ? { slice: sliceOpt } : {}),
        summary,
        ...(event.artifact !== undefined ? { artifact: event.artifact } : {}),
      },
    });
  } else if (deferToPoInbox) {
    extraEvents.push({
      ts: event.ts, from, to: 'parent', kind: 'po-inbox',
      item: {
        id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
        ts: event.ts, from, kind,
        ...(sliceOpt ? { slice: sliceOpt } : {}),
        summary,
        ...(event.artifact !== undefined ? { artifact: event.artifact } : {}),
      },
    });
  } else if (target) {
    const tag = isParentSender
      ? (sliceOpt ? `[parent/${kind} ${sliceOpt}]` : `[parent/${kind}]`)
      : (sliceOpt ? `[${kind} ${sliceOpt}]` : `[${kind}]`);
    delivery = await deliver(target, `${tag} ${summary}${event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`}`);
  }
  await mkdir(locksDir, { recursive: true });
  await withFileLock(
    eventsLock,
    () => appendRunEvents(runId, [event, ...extraEvents], { hasParent: runParent !== null }),
    'Run event log is busy',
    { waitMs: 5000 },
  ).catch(error => {
    // Authoritative event append MUST succeed for deferred queues (no PTY delivery occurred)!
    if (!target || deferToPeerMailbox || deferToPoInbox) throw error;
    process.stderr.write(`Warning: could not append event: ${oneLine(messageOf(error))}\n`);
  });
  const labelSummary = [...oneLine(summary).replaceAll('|', '/')].slice(0, 120).join('');
  if (!isParentSender && sender) {
    await hc(['label', sender.address, `${lastLabel}=${kind}|${to}|${labelSummary}`]);
  }
  if (target && to !== 'parent' && !deferToPeerMailbox) {
    await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
  }
  let next;
  if (isParentSender && sliceOpt) {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null }).catch(() => ({ state: null }));
    const targetSlice = bb ? blackboardViews(bb).slices.find(s => s.id === sliceOpt) : null;
    if (targetSlice && !targetSlice.closed && targetSlice.phase !== 'done') {
      next = `Note: ${sliceOpt} stays open (${targetSlice.phase}); plain messages do not close a slice — run \`hc-team close ${sliceOpt} "<reason>" --run ${runId}\` if closing it.`;
    }
  }
  return {
    runId, ...event, address: target ?? null, ...delivery,
    ...(deferToPeerMailbox ? { queuedInMailbox: true } : {}),
    ...(deferToPoInbox ? { queuedInPoInbox: true } : {}),
    ...(next ? { next } : {}),
  };
}

async function ready(sliceId, summaryArg, pathspecs, options) {
  if (!sliceIdPattern.test(sliceId)) throw new CliError(`Invalid slice ID: ${sliceId}; expected S1, S2, ...`);
  const summary = await resolveTextInput(summaryArg, options, 'Ready summary');
  if (options.run !== undefined) assertRunId(options.run);
  const terminals = await listTerminals();
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID);
  const runId = options.run ?? self?.labels?.[runLabel];
  if (!runId) throw new CliError('Cannot infer run; pass --run <runId>');
  assertRunId(runId);
  const runDir = runPath(runId);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  const runParent = meta?.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  const projectRoot = meta?.projectRoot ?? inRun[0]?.labels?.[cwdLabel] ?? process.cwd();
  const selfRole = self && self.labels?.[runLabel] === runId ? self.labels?.[roleLabel] : null;
  const from = options.from ?? selfRole;
  if (!from || from === 'parent') throw new CliError(`Cannot infer author role for ready in run ${runId}; pass --from <role>`);
  const sender = inRun.find(t => t.labels?.[roleLabel] === from);
  if (!sender) throw new CliError(`No live role ${from} in run ${runId}`);
  const preset = await readSnapshot(join(runDir, 'preset.json'));
  const roleSpec = findRoleSpec(preset, from);
  if (!roleSpec) throw new CliError(`Unknown role ${from} in run ${runId}`);
  if (roleSpec.verify) throw new CliError(`Verify role ${from} does not call ready; reply via hc-team send <author> "<note>" --slice ${sliceId} --verdict pass|fail`);
  const ownerCwd = sender.cwd || projectRoot;

  const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
  const routes = routeTargets(preset, from, liveIds);
  const hasTakers = routes.liveTakers.length + routes.missingTakers.length > 0;
  // The analysis stage's last result is where the PO splits work for the writers.
  const workflow = runWorkflow(preset, liveIds);
  const writer = workflow.entryInstances.find(id => !findRoleSpec(preset, id)?.readOnly) ?? workflow.entryInstances[0];
  const nextStage = workflow.head && workflow.intake.at(-1) === roleSpec.id && writer
    ? `Next stage: split it into slices for ${workflow.entryInstances.join(', ')} with \`hc-team send ${writer} "<slice goal>" --accept "<observable check>" --upstream ${sliceId} --run ${runId}\`.`
    : null;
  const nextAccept = options['next-accept']?.trim() || null;
  if (hasTakers && !nextAccept) {
    const takerNames = [...routes.liveTakers.map(t => t.spec.id), ...routes.missingTakers].join(', ');
    throw new CliError(`Downstream role(s) (${takerNames}) take over after ${from}; pass --next-accept "<downstream observable check>"`);
  }
  if (roleSpec.readOnly && !options.artifact?.trim()) {
    throw new CliError(`Read-only role ${from} requires --artifact <file|dir> when calling ready`);
  }

  // Read-only artifact roles automatically skip preview URL lookup.
  const previewUrl = roleSpec.readOnly
    ? null
    : await resolvePreviewUrl({
      urlOption: options.url,
      noPreview: Boolean(options['no-preview']),
      preset, runId, from, ownerCwd, projectRoot, terminals,
    });

  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const eventsLock = join(locksDir, 'events.lock');

  const liveByRole = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const allLiveReviewers = routes.reviewers
    .map(id => ({ id, address: liveByRole.get(id)?.address, spec: findRoleSpec(preset, id) }))
    .filter(v => v.address);
  const explicitVerifiers = options.verifiers !== undefined
    ? [...new Set(String(options.verifiers).split(',').map(s => s.trim()).filter(Boolean))]
    : null;
  const skipAllVerify = Boolean(options['skip-verify']);
  const poNotify = effectivePoNotify(meta, preset);

  let verifierEntries = allLiveReviewers;
  let pendingStage2Verifiers = [];
  let skippedVerifiers = [];
  let changedFiles = [];
  let waivedBy = [];
  let inboxMessages = [];
  let unblockedSlices = [];
  let round, accept, diffPath = null, artifactSnapshot = null, stat = null, headTree = null, nextSlice = null;
  let createdChildren = [];
  let reportChildren = [];
  let capBlockedLine = null;
  let deliveredToParent = false;
  // Run optional slow Stage-0 `readyGate` command OUTSIDE events.lock so concurrent writers never stall!
  if (!roleSpec.readOnly && !options['no-gate'] && preset.readyGate) {
    const preBb = await readRunBlackboard(runId, { hasParent: runParent !== null, persist: false }).catch(() => null);
    const preWaivers = preBb ? blackboardViews(preBb.state).waivers : [];
    try {
      await exec('/bin/sh', ['-lc', preset.readyGate], { cwd: ownerCwd, timeout: 60000, maxBuffer: 4 * 1024 * 1024 });
    } catch (gateErr) {
      const combined = `${gateErr.stdout ?? ''}\n${gateErr.stderr ?? ''}`;
      const waiverRes = matchWaivers(combined, preWaivers);
      if (waiverRes.allKnown && waiverRes.matched.length) {
        waivedBy = waiverRes.matched.map(w => `${w.id}${w.ownerSlice ? ` (${w.ownerSlice})` : ''}: ${w.pattern}`);
      } else {
        const tail = oneLine(combined).slice(-280) || messageOf(gateErr);
        throw new CliError(`Stage-0 readyGate failed for ${sliceId} (0 verifier tokens spent): ${tail}`);
      }
    }
  }

  let queuedHuman = null;
  let suppressParentReadyWake = false;
  const parentIsAgent = Boolean(runParent && isAgent(terminals.find(t => t.address === runParent)));
  const safeFromLock = from.replace(/[^a-zA-Z0-9._-]/g, '_');
  // Snapshot before taking the run locks: it can take seconds on a large checkout, and every other
  // send/ready waits at most 5s for events.lock.
  if (!roleSpec.readOnly) {
    headTree = await captureTreeSnapshot(ownerCwd).catch(error => {
      throw new CliError(`Tree snapshot failed in ${ownerCwd}: ${oneLine(messageOf(error)).slice(0, 200)}. Nothing was recorded; retry \`hc-team ready ${sliceId}\`.`);
    });
  }
  await withFileLock(join(locksDir, `flush-inbox-${safeFromLock}.lock`), async () => {
  await withFileLock(eventsLock, async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const { slices, humanItems, waivers: activeWaivers } = blackboardViews(bb);
    const sliceObj = slices.find(s => s.id === sliceId);
    // Ownership guard: prevent a non-owner role from advancing someone else's slice!
    if (sliceObj?.owner && sliceObj.owner !== from) {
      throw new CliError(`Slice ${sliceId} is owned by ${sliceObj.owner}, not ${from}`);
    }
    // R1: Closed slices cannot be re-readied.
    if (sliceObj?.closed) {
      throw new CliError(`${sliceId} is closed (${sliceObj.outcome === 'closed' ? 'withdrawn/closed' : 'already passed'}) — open a new slice instead`);
    }
    // R2: Round cap (3 rounds since last PO guidance).
    if ((sliceObj?.roundsSincePo ?? 0) >= ROUND_CAP) {
      const blockedEvent = {
        ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'blocked',
        slice: sliceId, reason: 'round-cap',
        summary: `${sliceId} reached ${ROUND_CAP}-round cap without passing; send guidance via hc-team send ${from} "<guidance>" --slice ${sliceId} --run ${runId}`,
      };
      await appendRunEvents(runId, [blockedEvent], { hasParent: runParent !== null });
      capBlockedLine = `[${sliceId} blocked: round-cap] ${blockedEvent.summary}`;
      return;
    }
    round = (sliceObj?.round ?? 0) + 1;
    accept = sliceObj?.accept ?? '';
    const sliceDir = join(runDir, 'slices', sliceId);
    await mkdir(sliceDir, { recursive: true });

    if (options.artifact?.trim()) {
      artifactSnapshot = await snapshotArtifact(options.artifact.trim(), join(sliceDir, `r${round}`), ownerCwd);
    }

    if (!roleSpec.readOnly) {
      const baseTree = round === 1 ? (sliceObj?.baseTree ?? null) : (sliceObj?.headTree ?? sliceObj?.baseTree ?? null);
      const computed = await computeTreeDiff(ownerCwd, baseTree, headTree, pathspecs, {
        includeVendor: Boolean(options['include-vendor']),
        extraExcludes: preset.diffExcludes ?? [],
      });
      stat = computed.stat;
      changedFiles = computed.changedFiles ?? [];

      // Stage-0 Deterministic Pre-Gate (0 LLM tokens): Write-Set boundary enforcement
      if (!options['no-gate'] && sliceObj?.owns?.length && changedFiles.length) {
        const outOfScope = findOutOfScopeFiles(changedFiles, sliceObj.owns);
        if (outOfScope.length) {
          throw new CliError(`Stage-0 Write-Set gate rejected ${sliceId}: edited file(s) outside declared --owns (${sliceObj.owns.join(', ')}): ${outOfScope.slice(0, 8).join(', ')}${outOfScope.length > 8 ? ` (+${outOfScope.length - 8} more)` : ''}. Pass -- <pathspec>... to scope diff or --no-gate to bypass.`);
        }
      }

      diffPath = join(sliceDir, `r${round}.diff`);
      await writeFile(diffPath, computed.diffText, { mode: 0o600 });

      // Mode B: isolated worktree without dedicated server applies slice diff to main checkout cleanly.
      if (roleSpec.worktree && !roleSpec.ownServer && ownerCwd !== projectRoot && computed.diffText.trim() && await isGitCheckout(projectRoot)) {
        await withFileLock(join(locksDir, 'apply.lock'), async () => {
          try {
            await exec('git', ['-C', projectRoot, 'apply', '--3way', diffPath], { timeout: 15000 });
          } catch (error) {
            throw new CliError(`Could not apply ${sliceId} diff to main checkout (${projectRoot}): ${oneLine(error.stderr || messageOf(error))}`);
          }
        }, 'Main checkout slice apply is already in progress', { waitMs: 5000 });
      }
    }

    // Sparse Verifier Routing (SMoA / AgentPrune): filter verifiers by --skip-verify, --verifiers, or role.verifyWhen.
    if (skipAllVerify) {
      skippedVerifiers = allLiveReviewers.map(v => ({ id: v.id, reason: '--skip-verify' }));
      verifierEntries = [];
      pendingStage2Verifiers = [];
    } else if (explicitVerifiers) {
      const liveSet = new Set(allLiveReviewers.map(v => v.id));
      const unknown = explicitVerifiers.filter(id => !liveSet.has(id));
      if (unknown.length) {
        throw new CliError(`Unknown or non-live verifier(s) in --verifiers: ${unknown.join(', ')} (live verifiers: ${[...liveSet].join(', ') || 'none'}; pass --skip-verify to bypass verification intentionally)`);
      }
      const want = new Set(explicitVerifiers);
      verifierEntries = allLiveReviewers.filter(v => want.has(v.id));
      skippedVerifiers = allLiveReviewers.filter(v => !want.has(v.id)).map(v => ({ id: v.id, reason: 'excluded by --verifiers' }));
      pendingStage2Verifiers = [];
    } else {
      const selected = [];
      const skipped = [];
      const priorFails = new Set([
        ...(sliceObj?.priorFailedVerifiers ?? []),
        ...Object.entries(sliceObj?.verdicts ?? {}).filter(([, ver]) => ver?.verdict === 'fail').map(([k]) => k),
      ]);
      const cumulativeFiles = [...new Set([...(sliceObj?.cumulativeChangedFiles ?? []), ...(sliceObj?.changedFiles ?? []), ...changedFiles])];
      for (const v of allLiveReviewers) {
        if (priorFails.has(v.id)) {
          selected.push(v);
          continue;
        }
        const check = matchVerifyWhen(v.spec, {
          changedFiles: cumulativeFiles,
          tags: sliceObj?.tags ?? [],
          diffStat: stat,
          hasArtifact: Boolean(artifactSnapshot),
        });
        if (check.matched) selected.push(v);
        else skipped.push({ id: v.id, reason: check.reason });
      }
      // Early-Fail 2-Stage Verifier: when both Stage-1 and Stage-2 verifiers match,
      // launch fast Stage-1 first and defer heavy Stage-2 until Stage-1 passes!
      const s1 = selected.filter(v => (v.spec?.verifyStage ?? 1) <= 1);
      const s2 = selected.filter(v => (v.spec?.verifyStage ?? 1) >= 2);
      if (s1.length > 0 && s2.length > 0) {
        verifierEntries = s1;
        pendingStage2Verifiers = s2.map(v => v.id);
      } else {
        verifierEntries = selected;
        pendingStage2Verifiers = [];
      }
      skippedVerifiers = skipped;
    }
    const explicitlySkippedAll = skipAllVerify && allLiveReviewers.length > 0;

    // Immediate downstream handoff only when there are NO live OR missing paired reviewers for this author.
    const immediateHandoff = verifierEntries.length === 0 && (routes.missingReviewers?.length ?? 0) === 0 && routes.liveTakers.length > 0;
    const missingReviewersList = verifierEntries.length === 0 && !explicitlySkippedAll
      ? [...new Set([...(routes.missingReviewers ?? []), ...(routes.absentReviewers ?? [])])]
      : [];
    // No role in the preset reviews or continues this author (an advisor, a reporter, or sparse-skipped verifiers),
    // so the parent agent that receives the result is its last stop.
    deliveredToParent = parentIsAgent && !hasTakers && verifierEntries.length === 0 && missingReviewersList.length === 0;
    const effectiveSliceObj = {
      ...(sliceObj ?? { id: sliceId, owner: from, summary, accept }),
      id: sliceId,
      owner: from,
      summary: sliceObj?.summary || summary,
      accept,
      nextAccept: nextAccept ?? sliceObj?.nextAccept ?? null,
      artifact: artifactSnapshot ?? sliceObj?.artifact ?? null,
      diff: diffPath ?? sliceObj?.diff ?? null,
    };

    const ts = new Date().toISOString();
    const sharedFields = {
      ts, from, kind: 'ready', slice: sliceId, round, summary,
      ...(accept ? { accept } : {}),
      ...(nextAccept ? { nextAccept } : {}),
      url: previewUrl,
      ...(diffPath ? { diff: diffPath } : {}),
      ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
      ...(stat ? { stat: stat.summary } : {}),
      ...(stat?.large ? { large: true } : {}),
      ...(changedFiles.length ? { changedFiles } : {}),
      ...(skippedVerifiers.length ? { skippedVerifiers: skippedVerifiers.map(s => s.id) } : {}),
      ...(pendingStage2Verifiers.length ? { pendingStage2Verifiers } : {}),
      ...(waivedBy.length ? { waivedBy } : {}),
      ...(headTree ? { tree: headTree } : {}),
      ...(immediateHandoff ? { handedOff: true } : {}),
      ...(parentIsAgent && missingReviewersList.length > 0 ? { missingReviewers: missingReviewersList } : {}),
      ...(!parentIsAgent && !immediateHandoff && verifierEntries.length === 0 ? { needsOperator: true } : {}),
    };
    const records = verifierEntries.length
      ? [
        ...verifierEntries.map(v => ({ ...sharedFields, to: v.id })),
        {
          ts, from, to: 'parent', kind: 'result', slice: sliceId, round, summary,
          url: previewUrl,
          ...(diffPath ? { diff: diffPath } : {}),
          ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
          ...(stat ? { stat: stat.summary } : {}),
          ...(stat?.large ? { large: true } : {}),
          ...(changedFiles.length ? { changedFiles } : {}),
          ...(skippedVerifiers.length ? { skippedVerifiers: skippedVerifiers.map(s => s.id) } : {}),
          ...(waivedBy.length ? { waivedBy } : {}),
          ...(headTree ? { tree: headTree } : {}),
          verifiers: verifierEntries.map(v => v.id),
        },
      ]
      : [{ ...sharedFields, to: 'parent' }];

    // Interrupt budget: suppress routine PO ready notification into coalesced PO inbox when verifiers are handling it.
    if (parentIsAgent && verifierEntries.length > 0 && poNotify !== 'all') {
      suppressParentReadyWake = true;
      records.push({
        ts, from, to: 'parent', kind: 'po-inbox',
        item: {
          id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
          ts, kind: 'ready-fyi', slice: sliceId, round, from,
          summary: `${stat?.summary ?? 'ready'} · verifying: ${verifierEntries.map(v => v.id).join(', ')}${pendingStage2Verifiers.length ? ` (stage-2 after pass: ${pendingStage2Verifiers.join(', ')})` : ''}${skippedVerifiers.length ? ` (skipped: ${skippedVerifiers.map(s => s.id).join(', ')})` : ''}`,
        },
      });
    }

    if (options.human?.trim()) {
      const builtH = buildHumanNeedRecord(humanItems, {
        summary: options.human,
        category: options['human-category'] ?? 'other',
        action: options['human-action'],
        impact: options['human-impact'],
        slice: sliceId,
        url: options['human-url'],
        key: options['human-key'],
        from,
      });
      records.push(builtH.event);
      queuedHuman = { id: builtH.humanId, merged: builtH.merged, summary: builtH.event.summary, category: builtH.event.category };
    }

    // Children are numbered after the slices on the board, so a slice readied without a handoff counts too.
    if (!sliceObj) slices.push(effectiveSliceObj);
    if (immediateHandoff) {
      const planned = await planDownstreamSlices({
        preset, upstreamSlice: effectiveSliceObj, liveTakers: routes.liveTakers,
        slices, inRun, runId, runDir, projectRoot,
      });
      createdChildren = planned.created;
      records.push(...planned.eventsToAppend);
    }
    // Writer output nobody reviews or continues is finished work; read-only notes (triage, advice) are not.
    if (deliveredToParent && !roleSpec.readOnly && routes.reporters.length) {
      const report = await planDownstreamSlices({
        preset, upstreamSlice: { ...effectiveSliceObj, url: previewUrl }, liveTakers: routes.reporters,
        slices, inRun, runId, runDir, projectRoot,
        text: reportSliceText({ ...effectiveSliceObj, url: previewUrl }, round, null),
      });
      reportChildren = report.created;
      records.push(...report.eventsToAppend);
    }

    // Drain any deferred peer mailbox messages for this worker cleanly using immutable item IDs!
    const pendingMail = bb.inboxes?.[from] ?? [];
    if (pendingMail.length) {
      inboxMessages = [...pendingMail];
      const mailIds = pendingMail.map(m => m?.id).filter(Boolean);
      records.push({
        ts, from: 'system', to: from, kind: 'mailbox-clear', role: from,
        ...(mailIds.length === pendingMail.length ? { ids: mailIds } : { count: pendingMail.length }),
      });
    }

    const queuedNext = slices.find(s => s.owner === from && s.state === 'queued' && s.id !== sliceId);
    if (queuedNext) {
      nextSlice = { slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept };
      records.push({
        ts: new Date().toISOString(), from: 'parent', to: from, kind: 'handoff',
        slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept,
        ...(queuedNext.upstream ? { upstream: queuedNext.upstream } : {}),
        ...(queuedNext.input ? { input: queuedNext.input } : {}),
        ...(queuedNext.owns?.length ? { owns: queuedNext.owns } : {}),
        ...(queuedNext.tags?.length ? { tags: queuedNext.tags } : {}),
        ...(headTree ? { tree: headTree } : {}),
        dequeued: true,
      });
    }
    await appendRunEvents(runId, records, { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  }, `${from} mailbox is busy`, { waitMs: 8000 });

  if (capBlockedLine) {
    if (parentIsAgent) {
      await deliver(runParent, capBlockedLine).catch(() => {});
    }
    throw new CliError(`${sliceId} reached ${ROUND_CAP}-round cap; escalated to parent (send PO guidance with --slice ${sliceId} to reset)`);
  }

  const acceptPart = accept ? ` | accept: ${accept}` : '';
  const previewPart = previewUrl ? previewUrl : 'none';
  const diffPart = diffPath ? ` | diff: ${diffPath} (${stat.summary})` : '';
  const artifactPart = artifactSnapshot ? ` | artifact: ${artifactSnapshot}` : '';
  const fanoutText = `[${sliceId} r${round} ← ${from}] ${summary}${acceptPart} | preview: ${previewPart}${diffPart}${artifactPart} | Reply: hc-team send ${from} "<verdict + evidence>" --run ${runId} --slice ${sliceId} --round ${round} --verdict pass|fail`;
  const fanoutLabel = [...oneLine(`${sliceId} r${round}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');

  const verifierResults = await Promise.all(verifierEntries.map(async v => {
    try {
      const delivery = await deliver(v.address, fanoutText);
      await hc(['label', v.address, `${taskLabel}=${from}|ready|${fanoutLabel}`]).catch(() => {});
      return { id: v.id, address: v.address, ...delivery };
    } catch (error) {
      return { id: v.id, address: v.address, sent: false, reason: messageOf(error) };
    }
  }));

  if (createdChildren.length || reportChildren.length) {
    await deliverCreatedChildren([...createdChildren, ...reportChildren], { runId, runDir });
  }

  let parentNotified = false;
  if (parentIsAgent && !suppressParentReadyWake) {
    const outputDesc = [
      previewUrl ? `preview: ${previewUrl}` : null,
      diffPath ? `diff: ${stat.summary} (${diffPath})` : null,
      artifactSnapshot ? `artifact: ${artifactSnapshot}` : null,
    ].filter(Boolean).join(' · ') || 'preview: none';
    const largeNote = stat?.large ? ' [large diff — split smaller]' : '';
    let actionNote;
    if (verifierEntries.length) {
      actionNote = `verifying: ${verifierEntries.map(v => v.id).join(', ')} → Share URL/artifact with operator; do not relay to verifiers. Next slice: hc-team send ${from} "<goal>" --accept "<check>" --run ${runId}`;
    } else if (routes.missingReviewers?.length) {
      actionNote = `paired reviewer not live (${routes.missingReviewers.join(', ')}) → hc-team launch ${preset.id} --run ${runId} --roles ${routes.missingReviewers[0]} --json`;
    } else if (createdChildren.length) {
      actionNote = `handed off: ${createdChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}`;
    } else if (routes.missingTakers.length) {
      actionNote = `downstream not live (${routes.missingTakers.join(', ')}) → hc-team launch ${preset.id} --run ${runId} --roles ${routes.missingTakers[0]} --json`;
    } else if (deliveredToParent) {
      const reportPart = reportChildren.length
        ? ` Report: ${reportChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}; relay its link to the user when it readies.`
        : '';
      // A delivered slice ends with you, so its summary (a report's link, a triage verdict) is the payload.
      actionNote = `no role reviews or continues ${from} → delivered to you: ${oneLine(summary)}; ${sliceId} closed.${reportPart}${nextStage ? ` ${nextStage}` : ''}`;
    } else if (routes.absentReviewers.length) {
      actionNote = `reviewer not live (${routes.absentReviewers.join(', ')}) → review it yourself or hc-team launch ${preset.id} --run ${runId} --roles ${routes.absentReviewers[0]} --json`;
    } else {
      actionNote = 'no live verify/downstream roles.';
    }
    const parentLine = `[${sliceId} r${round} ready] ${outputDesc}${largeNote} · ${actionNote}`;
    await deliver(runParent, parentLine).then(() => { parentNotified = true; }).catch(() => {});
    // Confirm handedOff ONLY after parent delivery actually succeeded so undelivered slices do not close silently.
    if (deliveredToParent && parentNotified) {
      await withFileLock(eventsLock, async () => {
        const handedOffEv = {
          ts: new Date().toISOString(), from, to: 'parent', kind: 'ready', slice: sliceId, round,
          summary, handedOff: true,
        };
        const { state: bbNow } = await readRunBlackboard(runId, { hasParent: runParent !== null });
        const { slices: curSlices } = blackboardViews(bbNow);
        const curSlice = curSlices.find(s => s.id === sliceId);
        if (curSlice) { curSlice.closed = true; curSlice.outcome = 'delivered'; curSlice.phase = 'done'; }
        const depPlan = await planUnblockedDepSlices({ slices: curSlices, preset, inRun, runId, runDir, projectRoot });
        unblockedSlices = depPlan.promoted;
        await appendRunEvents(runId, [handedOffEv, ...depPlan.eventsToAppend], { hasParent: runParent !== null });
      }, 'Run event log is busy', { waitMs: 5000 }).catch(() => {});
      if (unblockedSlices.length) {
        await deliverCreatedChildren(unblockedSlices, { runId, runDir });
      }
    }
  }

  const lastTargets = verifierEntries.length
    ? verifierEntries.map(v => v.id).join(',')
    : createdChildren.length
      ? createdChildren.map(c => c.owner).join(',')
      : 'parent';
  await hc(['label', sender.address, `${lastLabel}=ready|${lastTargets}|${fanoutLabel}`]).catch(() => {});
  if (nextSlice) {
    const nextLabel = [...oneLine(`${nextSlice.slice}: ${nextSlice.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', sender.address, `${taskLabel}=parent|handoff|${nextLabel}`]).catch(() => {});
  }

  return {
    runId, slice: sliceId, round, from, url: previewUrl,
    ...(diffPath ? { diff: diffPath } : {}),
    ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
    ...(nextAccept ? { nextAccept } : {}),
    stat: stat?.summary ?? null,
    files: stat?.files ?? 0,
    insertions: stat?.insertions ?? 0,
    deletions: stat?.deletions ?? 0,
    large: Boolean(stat?.large),
    ...(changedFiles.length ? { changedFiles } : {}),
    verifiers: verifierResults,
    ...(pendingStage2Verifiers.length ? { pendingStage2Verifiers } : {}),
    ...(skippedVerifiers.length ? { skippedVerifiers } : {}),
    ...(waivedBy.length ? { waivedBy } : {}),
    ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(reportChildren.length ? { reportSlices: reportChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
    ...(deliveredToParent && nextStage ? { nextStage } : {}),
    ...(queuedHuman ? { humanItem: queuedHuman } : {}),
    ...(inboxMessages.length ? { inboxMessages } : {}),
    ...(suppressParentReadyWake ? { queuedInPoInbox: true } : {}),
    parentNotified,
    nextSlice,
  };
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

async function resolveRunContextForEvent(options, { allowHumanFrom = false } = {}) {
  const terminals = await listTerminals().catch(() => []);
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run ?? self?.labels?.[runLabel];
  if (!runId && self) {
    const ownedRuns = parentLiveRuns(terminals, self.address);
    if (ownedRuns.length === 1) runId = ownedRuns[0];
    else if (ownedRuns.length > 1) throw new CliError(`Multiple live runs for parent (${ownedRuns.join(', ')}); pass --run <runId>`);
  }
  if (!runId) throw new CliError('Cannot infer run; pass --run <runId>');
  assertRunId(runId);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  if (!meta) throw new CliError(`Run not found: ${runId}`);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const runParent = meta.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  const selfIsRole = Boolean(self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]);
  const selfIsParent = Boolean(self && runParent && self.address === runParent);
  const from = options.from ?? (selfIsRole ? self.labels[roleLabel] : selfIsParent ? 'parent' : (allowHumanFrom ? 'human' : 'parent'));
  return { runId, runDir, meta, terminals, inRun, runParent, self, selfIsRole, selfIsParent, from };
}

async function closeSlice(sliceId, reason, options) {
  if (!sliceIdPattern.test(sliceId)) throw new CliError(`Invalid slice ID: ${sliceId}; expected S1, S2, ...`);
  const summary = String(reason ?? '').trim() || 'closed by parent';
  const { runId, runDir, meta, inRun, runParent, selfIsRole, selfIsParent } = await resolveRunContextForEvent(options);
  if (selfIsRole) {
    throw new CliError('Only the parent (PO) or operator can close a slice');
  }
  const from = options.from ?? (selfIsParent ? 'parent' : 'operator');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let closedOwner = null;
  let alreadyClosed = false;
  let closedOutcome = 'closed';
  let dequeuedSlice = null;
  let unblockedSlices = [];
  let queuedHuman = null;
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const { slices, humanItems } = blackboardViews(bb);
    const slice = slices.find(s => s.id === sliceId);
    if (!slice) throw new CliError(`Unknown slice ${sliceId} in run ${runId}`);
    closedOwner = slice.owner;
    const records = [];
    if (slice.closed) {
      alreadyClosed = true;
      closedOutcome = slice.outcome ?? 'closed';
    } else {
      records.push({
        ts: new Date().toISOString(),
        from,
        to: slice.owner || 'parent',
        kind: 'close',
        slice: sliceId,
        summary,
      });
    }
    if (options.human?.trim()) {
      const builtH = buildHumanNeedRecord(humanItems, {
        summary: options.human,
        category: options['human-category'] ?? 'other',
        action: options['human-action'],
        impact: options['human-impact'],
        slice: sliceId,
        url: options['human-url'],
        key: options['human-key'],
        from,
      });
      records.push(builtH.event);
      queuedHuman = { id: builtH.humanId, merged: builtH.merged, summary: builtH.event.summary, category: builtH.event.category };
    }
    // If we just closed an active slice, promote the next queued slice on the same owner so it isn't orphaned.
    if (!slice.closed && slice.state === 'active' && slice.owner) {
      const nextQueued = slices.find(s => s.owner === slice.owner && s.state === 'queued' && s.id !== sliceId);
      if (nextQueued) {
        const ownerTerm = inRun.find(t => t.labels?.[roleLabel] === slice.owner);
        const ownerCwd = ownerTerm?.cwd || meta?.projectRoot || process.cwd();
        const ownerRole = preset ? findRoleSpec(preset, slice.owner) : null;
        const tree = ownerRole && !ownerRole.readOnly ? await captureBaseTreeOrWarn(ownerCwd) : null;
        dequeuedSlice = {
          slice: nextQueued.id,
          owner: slice.owner,
          summary: nextQueued.summary,
          accept: nextQueued.accept,
          artifact: nextQueued.artifact,
          input: nextQueued.input,
          address: ownerTerm?.address ?? null,
        };
        nextQueued.state = 'active';
        nextQueued.phase = 'active';
        records.push({
          ts: new Date().toISOString(),
          from: 'parent',
          to: slice.owner,
          kind: 'handoff',
          slice: nextQueued.id,
          summary: nextQueued.summary,
          accept: nextQueued.accept,
          ...(nextQueued.upstream ? { upstream: nextQueued.upstream } : {}),
          ...(nextQueued.input ? { input: nextQueued.input } : {}),
          ...(tree ? { tree } : {}),
          dequeued: true,
        });
      }
    }
    if (!slice.closed) {
      slice.closed = true;
      slice.outcome = 'closed';
      slice.phase = 'done';
      const depPlan = await planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot: meta?.projectRoot || process.cwd() });
      unblockedSlices = depPlan.promoted;
      records.push(...depPlan.eventsToAppend);
    }
    if (records.length) {
      await appendRunEvents(runId, records, { hasParent: runParent !== null });
    }
  }, 'Run event log is busy', { waitMs: 5000 });
  if (unblockedSlices.length) {
    await deliverCreatedChildren(unblockedSlices, { runId, runDir });
  }
  let nextSlice = null;
  if (dequeuedSlice) {
    let sent = false;
    if (dequeuedSlice.address) {
      const targetRole = preset ? findRoleSpec(preset, dequeuedSlice.owner) : null;
      const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
      const targetHasDownstream = Boolean(preset && targetRole && (routeTargets(preset, dequeuedSlice.owner, liveIds).liveTakers.length + routeTargets(preset, dequeuedSlice.owner, liveIds).missingTakers.length > 0));
      const text = buildSliceHandoffText({
        sliceId: dequeuedSlice.slice,
        summary: dequeuedSlice.summary,
        accept: dequeuedSlice.accept,
        runId, runDir,
        roleSpec: targetRole,
        artifact: dequeuedSlice.artifact,
        input: dequeuedSlice.input,
        hasTakers: targetHasDownstream,
      });
      await deliver(dequeuedSlice.address, text).then(d => { sent = Boolean(d?.sent); }).catch(() => {});
      const labelSummary = [...oneLine(`${dequeuedSlice.slice}: ${dequeuedSlice.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
      await hc(['label', dequeuedSlice.address, `${taskLabel}=parent|handoff|${labelSummary}`]).catch(() => {});
    }
    nextSlice = { slice: dequeuedSlice.slice, owner: dequeuedSlice.owner, summary: dequeuedSlice.summary, accept: dequeuedSlice.accept, sent };
  }
  return {
    runId, slice: sliceId, owner: closedOwner, closed: true, outcome: closedOutcome, summary,
    ...(alreadyClosed ? { alreadyClosed: true } : {}),
    ...(nextSlice ? { nextSlice } : {}),
    ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
    ...(queuedHuman ? { humanItem: queuedHuman } : {}),
  };
}

async function humanAdd(summaryText, options) {
  const { runId, runDir, meta, terminals, runParent, from } = await resolveRunContextForEvent(options);
  let resumeFile = null;
  if (typeof options['resume-file'] === 'string' && options['resume-file'].trim()) {
    resumeFile = resolve(options['resume-file'].trim());
    if (!await statFile(resumeFile)) throw new CliError(`Resume file not found: ${resumeFile}`);
  }
  const imp = parseImportance(options.importance);
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  const liveRunRoles = terminals
    .filter(t => t.state === 'live' && t.labels?.[runLabel] === runId && t.labels?.[roleLabel])
    .map(t => {
      const rid = t.labels[roleLabel];
      const spec = preset ? findRoleSpec(preset, rid) : null;
      return { id: rid, templateId: spec?.id ?? rid, state: t.state };
    });
  const routing = decisionRoutingFor(liveRunRoles);
  const effectiveCat = typeof options.category === 'string' && options.category.trim()
    ? options.category.trim().toLowerCase()
    : (imp !== null ? 'decision' : 'other');
  if (effectiveCat === 'decision' && imp !== null && imp < routing.userMin) {
    const ownerHint = routing.hasAdvisor && imp >= routing.advisorMin
      ? 'routing to `advisor`'
      : (from === 'parent' ? 'handling directly as PO' : 'escalating to PO via `hc-team send parent --kind ask`');
    process.stderr.write(`Warning: importance ${imp} is below the user threshold (${routing.userMin}–10 ${routing.hasAdvisor ? 'with advisor' : 'without advisor'}); consider ${ownerHint} and logging via \`hc-team decision log\`.\n`);
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let created, merged = false, logPath = null;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    const existingItems = deriveHumanItems(allEvents);
    const built = buildHumanNeedRecord(existingItems, {
      summary: summaryText,
      category: effectiveCat,
      importance: imp,
      context: options.context,
      options: options.options,
      recommend: options.recommend,
      resume: options.resume,
      resumeFile,
      action: options.action,
      impact: options.impact,
      slice: options.slice,
      url: options.url,
      artifact: options.artifact,
      key: options.key,
      from,
    });
    merged = built.merged;
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(built.event)}\n`, { mode: 0o600 });
    const nextEvents = [...allEvents, built.event];
    const updated = deriveHumanItems(nextEvents).find(i => i.id === built.humanId) ?? deriveHumanItems([built.event])[0];
    if (updated?.category === 'decision') {
      logPath = await syncDecisionsMarkdown(runDir, nextEvents, { runId, presetId: meta?.presetId ?? null })
        .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); return null; });
    }
    created = { runId, ...updated };
  }, 'Run event log is busy', { waitMs: 5000 });
  let parentNotified = false;
  const parentTerm = runParent ? terminals.find(t => t.address === runParent) : null;
  if (from !== 'parent' && isAgent(parentTerm)) {
    const tierTail = created.category === 'decision'
      ? ` (vet against decision tiers — if PO/advisor owns it, dismiss via \`hc-team human resolve ${created.id} "<reason>" --dismiss --run ${runId}\`)`
      : '';
    const note = `[human ${created.id} · ${created.category}${created.importance != null ? ` · imp ${created.importance}/10` : ''} ← ${from}${created.slice ? ` · ${created.slice}` : ''}] ${oneLine(created.summary)}${created.impact ? ` | skipped/impact: ${oneLine(created.impact)}` : ''}${tierTail}`;
    await deliver(runParent, note).then(() => { parentNotified = true; }).catch(() => {});
  }
  return { ...created, merged, parentNotified, ...(logPath ? { logPath } : {}) };
}

async function humanResolve(humanId, noteText, options) {
  if (!humanIdPattern.test(humanId)) throw new CliError(`Invalid human item ID: ${humanId}; expected H1, H2, ...`);
  const dismissed = Boolean(options.dismiss);
  const choice = typeof options.choice === 'string' && options.choice.trim() ? options.choice.trim() : null;
  const { runId, runDir, meta, terminals, runParent, self, selfIsRole, selfIsParent } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
  if (selfIsRole) {
    throw new CliError('Only the human operator or parent (PO) can resolve or dismiss human action items');
  }
  const from = options.from ?? (selfIsParent ? 'parent' : 'human');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let resolvedItem, alreadyResolved = false, effectiveSummary = '';
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    const items = deriveHumanItems(allEvents);
    const target = items.find(i => i.id === humanId);
    if (!target) throw new CliError(`Unknown human item ${humanId} in run ${runId}`);
    if (target.resolved) {
      resolvedItem = target;
      alreadyResolved = true;
      return;
    }
    const matchedOpt = choice && Array.isArray(target.options)
      ? target.options.find(o => o.id.toLowerCase() === choice.toLowerCase())
      : null;
    if (choice && Array.isArray(target.options) && target.options.length > 0 && !matchedOpt) {
      throw new CliError(`Invalid --choice ${choice} for ${humanId}; expected one of ${target.options.map(o => o.id).join(', ')}`);
    }
    effectiveSummary = String(noteText ?? '').trim()
      || (matchedOpt ? `${matchedOpt.id}: ${matchedOpt.label}` : null)
      || (choice ? `Selected ${choice}` : null)
      || (dismissed ? 'dismissed' : 'resolved by user');
    const event = {
      ts: new Date().toISOString(),
      from,
      to: 'parent',
      kind: 'human-resolve',
      humanId,
      ...(dismissed ? { dismissed: true } : {}),
      ...(choice ? { choice: matchedOpt?.id ?? choice } : {}),
      summary: effectiveSummary,
    };
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 });
    if (target.category === 'decision') {
      await syncDecisionsMarkdown(runDir, [...allEvents, event], { runId, presetId: meta?.presetId ?? null })
        .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); });
    }
    resolvedItem = {
      ...target,
      resolved: true,
      dismissed,
      resolvedAt: event.ts,
      resolvedBy: from,
      choice: event.choice ?? null,
      resolution: effectiveSummary,
    };
  }, 'Run event log is busy', { waitMs: 5000 });
  let parentNotified = false;
  const parentTerm = runParent ? terminals.find(t => t.address === runParent) : null;
  if (!alreadyResolved && options['notify-parent'] && !dismissed && isAgent(parentTerm) && self?.address !== runParent) {
    const chosenOpt = resolvedItem.choice && Array.isArray(resolvedItem.options)
      ? resolvedItem.options.find(o => o.id.toLowerCase() === String(resolvedItem.choice).toLowerCase())
      : null;
    const decisionText = chosenOpt
      ? `[${chosenOpt.id}] ${chosenOpt.label}${effectiveSummary && effectiveSummary !== `${chosenOpt.id}: ${chosenOpt.label}` && effectiveSummary !== chosenOpt.label ? ` — ${oneLine(effectiveSummary)}` : ''}`
      : resolvedItem.choice
        ? `[${resolvedItem.choice}] ${oneLine(effectiveSummary)}`
        : oneLine(effectiveSummary);
    const noteLines = [
      `[human ${humanId} decided · ${resolvedItem.category}${resolvedItem.slice ? ` · ${resolvedItem.slice}` : ''}] ${oneLine(resolvedItem.summary)}`,
      `- User decision: ${decisionText}`,
      ...(resolvedItem.context ? [`- Original context: ${oneLine(resolvedItem.context)}`] : []),
      ...(resolvedItem.impact ? [`- Deferred scope/impact: ${oneLine(resolvedItem.impact)}`] : []),
      ...(resolvedItem.resume ? [`- Resume packet: ${oneLine(resolvedItem.resume)}`] : []),
      ...(resolvedItem.resumeFile ? [`- Resume file: ${resolvedItem.resumeFile}`] : []),
      ...(resolvedItem.artifact ? [`- Artifact: ${resolvedItem.artifact}`] : []),
      ...(resolvedItem.url ? [`- URL: ${resolvedItem.url}`] : []),
      `→ Act immediately on the user's decision using the saved context and resume packet (dispatch/update the unlocked work without re-asking settled questions).`,
    ];
    await deliver(runParent, noteLines.join('\n')).then(() => { parentNotified = true; }).catch(() => {});
  }
  return { runId, item: resolvedItem, ...(alreadyResolved ? { alreadyResolved: true } : {}), parentNotified };
}

async function humanList(options) {
  const scanAcrossRuns = Boolean(options['all-runs'] || options.cwd) && !options.run;
  if (!scanAcrossRuns) {
    try {
      const { runId, meta } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
      const allEvents = await readAllEvents(runId);
      const all = deriveHumanItems(allEvents).map(i => ({ ...i, runId, presetId: meta?.presetId ?? null }));
      const items = options.all ? all : all.filter(i => !i.resolved);
      return { runId, openCount: all.filter(i => !i.resolved).length, resolvedCount: all.filter(i => i.resolved).length, items };
    } catch (err) {
      if (options.run) throw err;
    }
  }
  // Cross-run scan (includes ended runs with unresolved human action items).
  const filterRoot = options.cwd ? await getRoot(options.cwd).catch(() => resolve(options.cwd)) : null;
  const liveTerms = await listTerminals().catch(() => []);
  const liveRunIds = new Set(liveTerms.map(t => t.labels?.[runLabel]).filter(Boolean));
  const dirs = (await readdir(runsDir).catch(() => [])).filter(name => runIdPattern.test(name)).sort();
  const items = [];
  let openCount = 0, resolvedCount = 0;
  for (const rid of dirs) {
    const meta = await readJson(join(runPath(rid), 'meta.json'), true).catch(() => null);
    if (!meta) continue;
    if (filterRoot && meta.projectRoot !== filterRoot) continue;
    const allEvents = await readAllEvents(rid);
    const derived = deriveHumanItems(allEvents);
    for (const item of derived) {
      if (item.resolved) resolvedCount++;
      else openCount++;
      if (options.all || !item.resolved) {
        items.push({
          ...item,
          runId: rid,
          presetId: meta.presetId ?? null,
          projectRoot: meta.projectRoot ?? null,
          parent: meta.parent ?? null,
          live: liveRunIds.has(rid),
        });
      }
    }
  }
  return { ...(filterRoot ? { projectRoot: filterRoot } : {}), openCount, resolvedCount, items };
}

async function decisionLog(topicText, options) {
  const cleanTopic = String(topicText ?? '').trim();
  if (!cleanTopic) throw new CliError('Decision topic must not be empty');
  const importance = parseImportance(options.importance, { required: true });
  const cleanDecision = String(options.decision ?? '').trim();
  if (!cleanDecision) throw new CliError('Decision requires --decision "<chosen outcome>"');
  const { runId, runDir, meta, terminals, from } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
  if (importance < DECISION_LOG_MIN_IMPORTANCE) {
    return {
      runId,
      logged: false,
      skipped: true,
      importance,
      minLogged: DECISION_LOG_MIN_IMPORTANCE,
      reason: `Importance ${importance} < ${DECISION_LOG_MIN_IMPORTANCE}; only importance >= ${DECISION_LOG_MIN_IMPORTANCE} decisions are logged`,
    };
  }
  const sliceOpt = typeof options.slice === 'string' && options.slice.trim() ? options.slice.trim() : null;
  if (sliceOpt && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const humanOpt = typeof options.human === 'string' && options.human.trim() ? options.human.trim() : null;
  if (humanOpt && !humanIdPattern.test(humanOpt)) {
    throw new CliError(`Invalid human item ID: ${humanOpt}; expected H1, H2, ...`);
  }
  const fromNorm = from === 'parent' ? 'po' : from;
  const decidedBy = typeof options.by === 'string' && options.by.trim() ? options.by.trim() : fromNorm;
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  const liveRunRoles = terminals
    .filter(t => t.state === 'live' && t.labels?.[runLabel] === runId && t.labels?.[roleLabel])
    .map(t => {
      const rid = t.labels[roleLabel];
      const spec = preset ? findRoleSpec(preset, rid) : null;
      return { id: rid, templateId: spec?.id ?? rid, state: t.state };
    });
  const routing = decisionRoutingFor(liveRunRoles);
  const actorLower = decidedBy.toLowerCase();
  if (['po', 'parent', 'advisor'].includes(actorLower) && importance >= routing.userMin && !options.force) {
    throw new CliError(`Importance ${importance}/10 requires user decision (${routing.userMin}–10 ${routing.hasAdvisor ? 'with advisor' : 'without advisor'}); use \`hc-team human add "<topic>" --category decision --importance ${importance} --run ${runId}\` (or pass --force to override)`);
  }
  if (routing.hasAdvisor && actorLower === 'po' && importance >= routing.advisorMin && importance <= routing.advisorMax && !options.force) {
    process.stderr.write(`Warning: importance ${importance}/10 is in advisor's tier (${routing.advisorMin}–${routing.advisorMax}) while advisor is live; consider consulting advisor.\n`);
  }
  const rationale = typeof options.why === 'string' && options.why.trim() ? options.why.trim() : null;
  const alternatives = typeof options.options === 'string' && options.options.trim() ? options.options.trim() : null;
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let record, logPath = null;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    if (humanOpt && !deriveHumanItems(allEvents).some(i => i.id === humanOpt)) {
      throw new CliError(`Unknown human item ${humanOpt} in run ${runId}`);
    }
    const decisionId = nextDecisionId(allEvents);
    const event = {
      ts: new Date().toISOString(),
      from,
      to: 'log',
      kind: 'decision',
      decisionId,
      importance,
      decidedBy,
      summary: cleanTopic,
      decision: cleanDecision,
      ...(rationale ? { rationale } : {}),
      ...(alternatives ? { options: alternatives } : {}),
      ...(sliceOpt ? { slice: sliceOpt } : {}),
      ...(humanOpt ? { humanId: humanOpt } : {}),
    };
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 });
    logPath = await syncDecisionsMarkdown(runDir, [...allEvents, event], { runId, presetId: meta?.presetId ?? null })
      .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); return null; });
    record = {
      runId,
      logged: true,
      id: decisionId,
      importance,
      decidedBy,
      loggedBy: fromNorm,
      status: 'decided',
      summary: cleanTopic,
      decision: cleanDecision,
      rationale,
      options: alternatives,
      slice: sliceOpt,
      humanId: humanOpt,
      ts: event.ts,
      logPath,
    };
  }, 'Run event log is busy', { waitMs: 5000 });
  return record;
}

async function decisionList(options) {
  const minImp = options['min-importance'] !== undefined ? parseImportance(options['min-importance']) : DECISION_LOG_MIN_IMPORTANCE;
  const byFilter = typeof options.by === 'string' && options.by.trim() ? options.by.trim().toLowerCase() : null;
  const match = d => (d.importance == null ? minImp <= DECISION_LOG_MIN_IMPORTANCE : d.importance >= minImp)
    && (!byFilter || String(d.decidedBy ?? '').toLowerCase() === byFilter);
  const scanAcrossRuns = Boolean(options['all-runs'] || options.cwd) && !options.run;
  if (!scanAcrossRuns) {
    try {
      const { runId, runDir, meta } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
      const allEvents = await readAllEvents(runId);
      const allDerived = deriveDecisions(allEvents);
      const logPath = allDerived.length
        ? await syncDecisionsMarkdown(runDir, allEvents, { runId, presetId: meta?.presetId ?? null, onlyIfMissing: true }).catch(() => null)
        : null;
      const items = allDerived.filter(match).map(d => ({ ...d, runId, presetId: meta?.presetId ?? null }));
      return { runId, count: items.length, ...(logPath ? { logPath } : {}), items };
    } catch (err) {
      if (options.run) throw err;
    }
  }
  const filterRoot = options.cwd ? await getRoot(options.cwd).catch(() => resolve(options.cwd)) : null;
  const dirs = (await readdir(runsDir).catch(() => [])).filter(name => runIdPattern.test(name)).sort();
  const items = [];
  for (const rid of dirs) {
    const meta = await readJson(join(runPath(rid), 'meta.json'), true).catch(() => null);
    if (!meta) continue;
    if (filterRoot && meta.projectRoot !== filterRoot) continue;
    const allEvents = await readAllEvents(rid);
    const derived = deriveDecisions(allEvents);
    const logPath = derived.length
      ? await syncDecisionsMarkdown(runPath(rid), allEvents, { runId: rid, presetId: meta?.presetId ?? null, onlyIfMissing: true }).catch(() => null)
      : null;
    for (const d of derived.filter(match)) {
      items.push({
        ...d,
        runId: rid,
        presetId: meta.presetId ?? null,
        projectRoot: meta.projectRoot ?? null,
        ...(logPath ? { logPath } : {}),
      });
    }
  }
  return { ...(filterRoot ? { projectRoot: filterRoot } : {}), multiRun: true, count: items.length, items };
}

async function status(runId, { light = false, openOnly = false } = {}) {
  if (runId !== undefined) assertRunId(runId);
  // Use ultra-fast broker RAM mirror for live terminals; only query finished terminals lazily if dynamicModels needs them!
  const queried = await listTerminals(runId);
  let queriedAll = null;
  const caller = process.env.HC_TERMINAL_ID;
  const callerRuns = runId === undefined && caller ? parentLiveRuns(queried, caller) : [];
  const filterRunIds = runId !== undefined ? new Set([runId]) : callerRuns.length ? new Set(callerRuns) : null;
  const runs = new Map();
  for (const t of queried) {
    const labels = t.labels ?? {};
    const id = labels[runLabel];
    if (!runIdPattern.test(id)) continue;
    if (filterRunIds && !filterRunIds.has(id)) continue;
    if (!runs.has(id)) runs.set(id, {
      runId: id, presetId: labels[presetLabel] ?? null, projectRoot: labels[cwdLabel] ?? null,
      parent: labels[parentLabel] ?? null, live: true, roles: [], availableRoles: [], otherPresetRoles: [], scalableRoles: [], servers: [], slices: [], humanItems: [], events: [],
    });
    const info = {
      address: t.address, name: t.name, state: t.state, status: t.status ?? null,
      ...(Number.isInteger(t.turn) ? { turn: t.turn } : {}),
    };
    if (labels[roleLabel]) runs.get(id).roles.push({ id: labels[roleLabel], ...info, last: labels[lastLabel] ?? null });
    else if (labels[serverLabel]) runs.get(id).servers.push({ id: labels[serverLabel], ...info });
  }
  // Explicit `hc-team status <runId>` still surfaces ended runs (meta + slices + unresolved humanItems).
  if (runId !== undefined && !runs.has(runId)) {
    const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
    if (meta) {
      runs.set(runId, {
        runId, presetId: meta.presetId ?? null, projectRoot: meta.projectRoot ?? null,
        parent: meta.parent ?? null, live: false, roles: [], availableRoles: [], otherPresetRoles: [], scalableRoles: [], servers: [], slices: [], humanItems: [], events: [],
      });
    }
  }
  const snapshots = new Map();
  const metas = new Map();
  await Promise.all([...runs.values()].map(async run => {
    const [preset, meta] = await Promise.all([
      readSnapshot(join(runPath(run.runId), 'preset.json')).catch(() => null),
      readJson(join(runPath(run.runId), 'meta.json'), true).catch(() => null),
    ]);
    if (!run.projectRoot && meta?.projectRoot) run.projectRoot = meta.projectRoot;
    const { state: bb } = await readRunBlackboard(run.runId, { hasParent: (meta?.parent ?? run.parent) !== null });
    const views = blackboardViews(bb);
    run.events = (bb.lastEvents ?? []).slice(-20);
    run.slices = openOnly ? views.slices.filter(s => s.phase !== 'done') : views.slices;
    if (openOnly) {
      run.openSliceCount = run.slices.length;
      run.doneSliceCount = views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length;
      run.closedSliceCount = views.slices.filter(s => s.outcome === 'closed').length;
    }
    run.humanItems = views.humanItems.filter(item => !item.resolved);
    run.decisionCount = views.decisions.length;
    if (views.facts.length) run.facts = views.facts;
    if (views.waivers.length) run.waivers = views.waivers;
    if (views.poInbox.items.length) run.poInboxCount = views.poInbox.items.length;
    if (views.decisions.length) {
      const decPath = join(runPath(run.runId), 'decisions.md');
      run.decisionsLog = (await statFile(decPath).catch(() => null))
        ? decPath
        : await syncDecisionsMarkdown(runPath(run.runId), await readAllEvents(run.runId), {
          runId: run.runId, presetId: meta?.presetId ?? null, onlyIfMissing: true,
        }).catch(() => decPath);
    }
    snapshots.set(run.runId, preset);
    metas.set(run.runId, meta);
  }));
  const needsGlobalQaScan = !light && runId !== undefined && [...runs.values()].some(run => {
    const preset = snapshots.get(run.runId);
    const liveIds = new Set(run.roles.map(r => r.id));
    return preset?.roles?.some(r => !r.adhoc && !isRoleLiveIn(r, liveIds) && isQaRole(r));
  });
  const allLive = needsGlobalQaScan ? await listTerminals() : queried;
  for (const run of runs.values()) {
    const preset = snapshots.get(run.runId);
    const meta = metas.get(run.runId);
    if (meta?.dynamicModels) run.dynamicModels = true;
    const liveIds = new Set(run.roles.map(r => r.id));
    await Promise.all(run.roles.map(async role => {
      const spec = preset ? findRoleSpec(preset, role.id) : null;
      if (spec) {
        role.templateId = spec.id;
        role.title = spec.title;
        role.readOnly = Boolean(spec.readOnly);
        role.verify = Boolean(spec.verify);
        role.owns = spec.owns ?? [];
        if (isReportRole(spec)) role.report = true;
        if (spec.adhoc) role.adhoc = true;
        if (spec.sourcePreset) {
          role.sourcePreset = spec.sourcePreset;
          role.sourceRole = spec.sourceRole ?? role.id;
        }
      }
      role.latestEvent = run.events.findLast(event => event?.from === role.id) ?? null;
      role.latestIncoming = run.events.findLast(event => event?.to === role.id) ?? null;
      const statusState = typeof role.status === 'string' ? role.status : role.status?.state;
      const needQuotaCheck = Boolean(meta?.dynamicModels && (statusState === 'blocked' || statusState === 'error'));
      // Check context usage for ALL live roles (not just turn >= 5) so low-turn multi-tool harnesses like pi-bolt (0..4t at 70-85% ctx) are never missed.
      const needContextCheck = role.state === 'live';
      if (needQuotaCheck || needContextCheck) {
        const screen = await readTerminalScreen(role.address);
        if (screen) {
          const pct = parseContextUsage(screen);
          if (pct !== null) role.contextPct = pct;
          if (needQuotaCheck) {
            const tail = summarizeScreenTail(screen);
            if (tail && QUOTA_LIMIT_RE.test(tail)) {
              role.quotaExhausted = true;
              role.quotaDetail = tail;
              role.fallbackCommand = `hc-team fallback ${role.id} --run ${run.runId} --json`;
            }
          }
        }
      }
      if ((role.contextPct != null && role.contextPct >= 65) || (Number.isInteger(role.turn) && role.turn >= 25)) {
        role.contextHeavy = true;
        role.refreshCommand = `hc-team refresh ${role.id} --run ${run.runId} --context "<curated brief>" --json`;
      }
    }));
    // Also detect finished/exited roles in dynamicModels runs that exited due to quota exhaustion.
    if (meta?.dynamicModels) {
      queriedAll ??= await listTerminals(runId, { includeFinished: true });
      const finishedRoles = queriedAll.filter(t => t.state !== 'live' && t.labels?.[runLabel] === run.runId && t.labels?.[roleLabel] && !liveIds.has(t.labels[roleLabel]));
      const exitedQuota = [];
      await Promise.all(finishedRoles.map(async term => {
        const rid = term.labels[roleLabel];
        const tail = await readTerminalTail(term.address);
        if (tail && QUOTA_LIMIT_RE.test(tail)) {
          exitedQuota.push({
            id: rid, address: term.address, state: term.state,
            quotaExhausted: true, quotaDetail: tail,
            fallbackCommand: `hc-team fallback ${rid} --run ${run.runId} --json`,
          });
        }
      }));
      if (exitedQuota.length) run.exitedQuotaRoles = exitedQuota;
    }
    if (!light) {
      run.availableRoles = computeAvailableRoles(preset, liveIds, allLive, run.runId);
      run.otherPresetRoles = await listAllPresetRoles({
        excludePresetId: run.presetId, currentPreset: preset, liveRoleIds: liveIds,
        allTerminals: allLive, projectRoot: run.projectRoot ?? '', runId: run.runId,
      });
      run.scalableRoles = computeScalableRoles(preset, liveIds, liveIds, run.runId);
    }
    if (preset) {
      const wf = runWorkflow(preset, liveIds);
      run.workflow = { lines: workflowLines(wf).map(line => line.slice(2)), head: wf.head, intake: wf.intake, sliceRole: sliceExampleRole(wf, run.roles.map(r => ({ ...(findRoleSpec(preset, r.id) ?? {}), id: r.id }))) };
      if (preset.po) run.poProtocol = preset.po;
    }
  }
  return [...runs.values()];
}

async function findOwnedRunIdsFast(parentAddr) {
  if (!parentAddr) return [];
  const entries = await readdir(runsDir, { withFileTypes: true }).catch(() => []);
  const owned = [];
  await Promise.all(entries.map(async entry => {
    if (!entry.isDirectory() || !runIdPattern.test(entry.name)) return;
    const meta = await readJson(join(runsDir, entry.name, 'meta.json'), true).catch(() => null);
    if (meta?.parent === parentAddr) owned.push(entry.name);
  }));
  return owned.sort();
}

export function formatPoBrief(liveRuns, parentAddr = null) {
  if (!Array.isArray(liveRuns) || !liveRuns.length) return '';
  const runList = liveRuns.map(r => `#${r.runId} (${r.presetId ?? 'team'})`).join(', ');
  const runFlag = liveRuns.length === 1 ? liveRuns[0].runId : '<runId>';
  const lines = [
    `[Herdr Teams PO Anchor${parentAddr ? ` · parent ${parentAddr}` : ''}]`,
    `Active PO for live run(s): ${runList} (role persists across compactions).`,
  ];
  for (const run of liveRuns) {
    const poGuidePath = join(runPath(run.runId), 'PO.md');
    lines.push('', `### Run #${run.runId} (${run.presetId ?? 'team'}) · PO.md: ${poGuidePath}`);
    if (run.workflow?.lines?.length) lines.push(`- Workflow: ${run.workflow.lines.join(' | ')}`);
    if (run.poProtocol) {
      const proto = oneLine(run.poProtocol);
      lines.push(`- Preset PO protocol: ${proto.length > 260 ? `${proto.slice(0, 240)}… (full protocol in PO.md)` : proto}`);
    }
    const roleSummary = run.roles.map(r => {
      const st = typeof r.status === 'string' ? r.status : (r.status?.state ?? r.state);
      const ctxBits = [
        r.contextPct != null ? `${r.contextPct}%` : null,
        Number.isInteger(r.turn) ? `${r.turn}t` : null,
      ].filter(Boolean).join('/');
      return `${r.id}(${r.address}, ${st}${ctxBits ? `, ${ctxBits}` : ''}${r.contextHeavy ? ' heavy' : ''})`;
    }).join(', ');
    lines.push(`- Live roles: ${roleSummary || '(none)'}`);
    const openSlices = (run.slices ?? []).filter(s => s.phase !== 'done');
    if (openSlices.length) {
      lines.push(`- Open slices: ${openSlices.map(s => `${s.id} ${s.phase} (${s.owner})`).join(' · ')}`);
    }
    if (run.humanItems?.length) {
      lines.push(`- Open human items (dismiss obsolete via \`hc-team human resolve <H#> --dismiss --run ${run.runId}\`): ${run.humanItems.map(h => `${h.id} [${h.category}] ${oneLine(h.summary)}`).join(' · ')}`);
    }
    const heavyRoles = run.roles.filter(r => r.contextHeavy);
    if (heavyRoles.length) {
      const desc = heavyRoles.map(r => `${r.id}(${[r.contextPct != null ? `${r.contextPct}%` : null, Number.isInteger(r.turn) ? `${r.turn}t` : null].filter(Boolean).join('/')})`).join(', ');
      lines.push(`- Heavy context: ${desc} → \`hc-team refresh <role> --run ${run.runId} --context "<brief>" --json\``);
    }
    if (run.facts?.length) {
      lines.push(`- Verified facts: ${run.facts.map(f => `${f.id}${f.key ? `[${f.key}]` : ''}: ${oneLine(f.summary)}`).join(' · ')}`);
    }
    if (run.waivers?.length) {
      lines.push(`- Active gate waivers: ${run.waivers.map(w => `${w.id}(${w.ownerSlice ?? 'run'}): ${w.pattern}`).join(' · ')}`);
    }
    if (run.poInboxCount > 0) {
      lines.push(`- Coalesced PO inbox: ${run.poInboxCount} item(s) → \`hc-team inbox --pop --run ${run.runId}\``);
    }
    if (run.metaAlert) {
      lines.push(run.metaAlert);
    }
    if (run.decisionCount > 0 && run.decisionsLog) {
      lines.push(`- Decisions logged: ${run.decisionCount} (${run.decisionsLog})`);
    }
    const quotaRoles = [...run.roles.filter(r => r.quotaExhausted), ...(run.exitedQuotaRoles ?? [])];
    if (quotaRoles.length) {
      lines.push(`- Quota hit: ${quotaRoles.map(r => `${r.id} → ${r.fallbackCommand}`).join(' | ')}`);
    }
  }
  const tierHint = liveRuns.length === 1
    ? formatDecisionTierSummary(liveRuns[0].roles)
    : 'with `advisor`: 0–3 PO / 4–8 advisor / 9–10 user; without: 0–7 PO / 8–10 user';
  const maxLogImp = liveRuns.length === 1 ? decisionRoutingFor(liveRuns[0].roles).userMin - 1 : 8;
  lines.push(
    '',
    '### PO Mechanics',
    `- Dispatch: \`hc-team send <role> "<goal>" --accept "<check>" --run ${runFlag}\` (auto-routes on \`ready\`, no manual relay; keep roles resident).`,
    `- Close & hygiene: \`hc-team close <S#> "<reason>" --run ${runFlag}\` (plain text won't close) · \`hc-team refresh <role> --run ${runFlag} --context "<brief>" --json\` when context-heavy.`,
    `- Decisions (${tierHint}): settling owner logs imp ≥3 once via \`hc-team decision log "<topic>" --importance <3-${maxLogImp}> --decision "<chosen>" --why "<reason>" --run ${runFlag}\`; queue user choices via \`hc-team human add\` (\`--importance\`, \`--context\`, \`--options\`, \`--recommend\`, \`--resume\`).`,
    `- Meter & docs: \`hc-team status\` · \`PO.md\` · re-run \`po-brief\` after compaction.`,
  );
  return lines.join('\n');
}

async function readOptionalStdinText() {
  if (process.stdin.isTTY) return '';
  let text = '';
  process.stdin.setEncoding('utf8');
  for await (const chunk of process.stdin) text += chunk;
  return text;
}

async function countTranscriptCompactions(transcriptPath) {
  if (typeof transcriptPath !== 'string' || !transcriptPath) return 0;
  try {
    const text = await readFile(transcriptPath, 'utf8');
    let count = 0;
    for (const line of text.split('\n')) {
      if (!line) continue;
      if (line.includes('CONTEXT_SUMMARY') || line.includes('"compaction"') || line.includes('CORTEX_STEP_TYPE_CHECKPOINT')) {
        count++;
      }
    }
    return count;
  } catch { return 0; }
}

async function poBrief(options) {
  const hook = options.hook ? String(options.hook).trim().toLowerCase() : 'plain';
  if (!['plain', 'claude', 'codex', 'agy'].includes(hook)) {
    throw new CliError(`Invalid --hook value: ${hook}; expected plain, claude, codex, or agy`);
  }
  const agyPayload = hook === 'agy' ? await readOptionalStdinText().then(t => {
    if (!t.trim()) return {};
    try { return JSON.parse(t); } catch { return {}; }
  }) : null;
  if (options.run !== undefined) assertRunId(options.run);
  const parentAddr = options.parent?.trim() || process.env.HC_TERMINAL_ID || null;
  if (!options.run) {
    if (!parentAddr) return { active: false, parent: null, runs: [], brief: '', hook };
    const owned = await findOwnedRunIdsFast(parentAddr);
    if (!owned.length) return { active: false, parent: parentAddr, runs: [], brief: '', hook };
  }
  const all = await status(options.run, { light: true, openOnly: true }).catch(() => []);
  const liveRuns = all.filter(r => r.live && (options.run ? r.runId === options.run : r.parent === parentAddr));
  if (!liveRuns.length) {
    return { active: false, parent: parentAddr, runs: [], brief: '', hook };
  }
  for (const run of liveRuns) {
    const runDir = runPath(run.runId);
    const [runMeta, runPreset] = await Promise.all([
      run.projectRoot ? Promise.resolve(null) : readJson(join(runDir, 'meta.json'), true).catch(() => null),
      readSnapshot(join(runDir, 'preset.json')).catch(() => null),
    ]);
    const projectRoot = run.projectRoot ?? runMeta?.projectRoot ?? null;
    const audit = await auditRunMeta(runDir, {
      runId: run.runId,
      meta: { runId: run.runId, presetId: run.presetId, parent: run.parent, ...(projectRoot ? { projectRoot } : {}) },
      preset: runPreset,
      includeHindsight: true,
      maxStaleMs: 30_000,
    }).catch(() => null);
    if (audit && audit.score < 75) {
      const topIds = [...(audit.findings ?? []), ...(audit.hindsight?.findings ?? [])]
        .filter(f => f.severity === 'critical' || f.severity === 'high')
        .map(f => f.id)
        .slice(0, 3);
      if (topIds.length) {
        run.metaAlert = `- Meta: ${audit.score}/100 (${audit.grade}; ${topIds.join(',')}) → \`hc-team meta-audit ${run.runId}\``;
      }
    }
  }
  const brief = formatPoBrief(liveRuns, parentAddr ?? liveRuns[0].parent ?? null);
  let skipped = false;
  if (hook === 'agy' && agyPayload?.hookEventName === 'PreInvocation' && agyPayload?.conversationId) {
    const safeId = String(agyPayload.conversationId).replace(/[^a-zA-Z0-9._-]/g, '_').slice(0, 96);
    const markerPath = join(tmpdir(), `hc-team-po-agy-${safeId}.json`);
    const runKey = liveRuns.map(r => r.runId).sort().join(',');
    const compactCount = await countTranscriptCompactions(agyPayload.transcriptPath);
    const prev = await readJson(markerPath, true).catch(() => null);
    if (prev && prev.runKey === runKey && prev.compactCount === compactCount) {
      skipped = true;
    } else {
      await atomicWrite(markerPath, JSON.stringify({ runKey, compactCount, updatedAt: Date.now() }), { replace: true }).catch(() => {});
    }
  }
  return {
    active: true,
    parent: parentAddr ?? liveRuns[0].parent ?? null,
    runs: liveRuns.map(r => ({
      runId: r.runId,
      presetId: r.presetId,
      poGuide: join(runPath(r.runId), 'PO.md'),
      roles: r.roles.map(x => ({ id: x.id, address: x.address, turn: x.turn ?? null, contextPct: x.contextPct ?? null, contextHeavy: Boolean(x.contextHeavy) })),
      openSlices: (r.slices ?? []).filter(s => s.phase !== 'done').map(s => ({ id: s.id, phase: s.phase, owner: s.owner })),
      humanItems: (r.humanItems ?? []).map(h => ({ id: h.id, category: h.category, summary: h.summary })),
    })),
    brief,
    hook,
    ...(skipped ? { skipped: true } : {}),
  };
}

// ---------- Blackboard & Interrupt-Budget Commands ----------

async function resolveBoardRunId(runIdArg, options) {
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

async function boardCommand(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  if (!meta && !await statFile(join(runDir, 'events.jsonl')).catch(() => null)) {
    throw new CliError(`Unknown run ${runId}`);
  }
  const loaded = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const views = blackboardViews(loaded.state);
  if (options.slice) {
    if (!sliceIdPattern.test(options.slice)) throw new CliError(`Invalid --slice: ${options.slice}`);
    const slice = views.slices.find(s => s.id === options.slice);
    if (!slice) throw new CliError(`Unknown slice ${options.slice} in run ${runId}`);
    return {
      runId,
      mode: loaded.mode,
      slice,
      activeWaivers: views.waivers,
      activeFacts: views.facts,
    };
  }
  const slices = options.all ? views.slices : views.slices.filter(s => s.phase !== 'done');
  return {
    runId,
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
    slices,
    facts: views.facts,
    waivers: views.waivers,
    poInbox: views.poInbox,
    peerInboxes: Object.fromEntries(
      Object.entries(loaded.state.inboxes ?? {}).filter(([, arr]) => Array.isArray(arr) && arr.length > 0),
    ),
    openHumanItems: views.humanItems.filter(h => !h.resolved),
    decisionCount: views.decisions.length,
  };
}

async function inboxCommand(options) {
  const { runId, runDir, runParent, selfIsRole, selfIsParent, self } = await resolveRunContextForEvent(options);
  const targetRole = options.role?.trim() || (selfIsRole ? self?.labels?.[roleLabel] : selfIsParent ? 'parent' : 'parent');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const consumerLock = targetRole === 'parent'
    ? join(locksDir, 'flush-po.lock')
    : join(locksDir, `flush-inbox-${targetRole.replace(/[^a-zA-Z0-9._-]/g, '_')}.lock`);
  const runRead = async () => {
    let result;
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const views = blackboardViews(bb);
      if (targetRole === 'parent') {
        const coalesced = views.poInbox;
        const batch = formatPoDigestBatch(coalesced, { runId });
        if (options.pop && (bb.poInbox?.length ?? 0) > 0) {
          const allIds = (bb.poInbox ?? []).map(i => i?.id).filter(Boolean);
          const ackIds = batch.deliveredIds.length ? batch.deliveredIds : allIds;
          const ev = ackIds.length
            ? { ts: new Date().toISOString(), from: 'parent', to: 'parent', kind: 'po-inbox-clear', ids: ackIds }
            : { ts: new Date().toISOString(), from: 'parent', to: 'parent', kind: 'po-inbox-clear', count: bb.poInbox.length };
          await appendRunEvents(runId, [ev], { hasParent: runParent !== null });
        }
        result = { runId, role: 'parent', popped: Boolean(options.pop), ...coalesced, digest: batch.digest, remainingCount: batch.remainingCount };
      } else {
        const items = [...(bb.inboxes?.[targetRole] ?? [])];
        if (options.pop && items.length > 0) {
          const itemIds = items.map(m => m?.id).filter(Boolean);
          const ev = itemIds.length === items.length
            ? { ts: new Date().toISOString(), from: targetRole, to: targetRole, kind: 'mailbox-clear', role: targetRole, ids: itemIds }
            : { ts: new Date().toISOString(), from: targetRole, to: targetRole, kind: 'mailbox-clear', role: targetRole, count: items.length };
          await appendRunEvents(runId, [ev], { hasParent: runParent !== null });
        }
        result = { runId, role: targetRole, popped: Boolean(options.pop), items, count: items.length };
      }
    }, 'Run event log is busy', { waitMs: 5000 });
    return result;
  };
  return options.pop
    ? withFileLock(consumerLock, runRead, `${targetRole} inbox consumer is busy`, { waitMs: 8000 })
    : runRead();
}

async function flushPoCommand(options) {
  const { runId, runDir, meta, terminals, runParent } = await resolveRunContextForEvent(options);
  if (!runParent) throw new CliError(`Run ${runId} has no live parent terminal`);
  const parentTerm = terminals.find(t => t.address === runParent);
  if (!parentTerm || !isAgent(parentTerm)) throw new CliError(`Parent terminal ${runParent} is not a live agent`);
  const preset = meta?.poNotify == null ? await readSnapshot(join(runDir, 'preset.json')).catch(() => null) : null;
  const poNotify = effectivePoNotify(meta, preset);
  const parentState = typeof parentTerm.status === 'string' ? parentTerm.status : parentTerm.status?.state;
  if (!options.force && parentState === 'working') {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: true });
    const coalesced = blackboardViews(bb).poInbox;
    return { runId, flushed: false, skippedReason: 'parent is working (pass --force to deliver now)', pending: coalesced.items.length, rawCount: coalesced.rawCount };
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  // Dedicated flush-po.lock serializes read -> deliver -> ID-scoped ACK across ALL consumers!
  return withFileLock(join(locksDir, 'flush-po.lock'), async () => {
    let coalesced = null, batch = { digest: '', deliveredIds: [], remainingCount: 0, deliveredItems: [], actionableCount: 0, updateCount: 0, fyiCount: 0, hasWakeupWork: false }, rawCount = 0, legacyRawIds = [], deferredFyiOnly = false;
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: true });
      rawCount = bb.poInbox?.length ?? 0;
      legacyRawIds = (bb.poInbox ?? []).map(i => i?.id).filter(Boolean);
      const views = blackboardViews(bb);
      coalesced = views.poInbox;
      batch = formatPoDigestBatch(coalesced, { runId });
      // Clear superseded-only stale items even when digest is empty to prevent infinite idle flush loops.
      if (!batch.digest && rawCount > 0) {
        const ackEv = batch.deliveredIds.length
          ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: batch.deliveredIds }
          : { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', count: rawCount };
        await appendRunEvents(runId, [ackEv], { hasParent: true });
      } else if (!options.force && batch.digest && !poInboxNeedsWakeup(coalesced, views.slices, { poNotify })) {
        deferredFyiOnly = true;
        // Drop any stale/superseded IDs already folded out while retaining active FYIs to piggyback on the next real wakeup.
        if (coalesced.droppedIds?.length) {
          await appendRunEvents(runId, [{ ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: coalesced.droppedIds }], { hasParent: true });
        }
      }
    }, 'Run event log is busy', { waitMs: 5000 });
    if (!batch.digest) return { runId, flushed: false, pending: 0, rawCount, clearedStale: rawCount > 0, digest: '' };
    if (deferredFyiOnly) {
      return {
        runId, flushed: false, skippedReason: 'fyi-only deferred until actionable/update or idle writer (pass --force to deliver now)',
        pending: coalesced.items.length, fyiCount: batch.fyiCount, rawCount, clearedStale: (coalesced.droppedIds?.length ?? 0) > 0, digest: '',
      };
    }
    const delivery = await deliver(runParent, batch.digest);
    // P1-5: ACK only when delivery both sent AND entered working state (never drop inbox items into a stuck modal!).
    const acked = Boolean(delivery.sent && delivery.started !== false);
    if (acked) {
      await withFileLock(join(locksDir, 'events.lock'), async () => {
        // ACK ONLY the exact item IDs delivered in this batch (never delete undelivered overflow or concurrent arrivals!).
        const ackEv = batch.deliveredIds.length
          ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: batch.deliveredIds }
          : legacyRawIds.length
            ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: legacyRawIds }
            : { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', count: rawCount };
        await appendRunEvents(runId, [ackEv], { hasParent: true });
      }, 'Run event log is busy', { waitMs: 5000 });
      if (batch.remainingCount > 0) {
        brokerRpcFast('po.schedule_flush', { runId }, 250).catch(() => {});
      }
    }
    return { runId, flushed: acked, address: runParent, ...coalesced, digest: batch.digest, remainingCount: batch.remainingCount, ...delivery };
  }, 'PO flush is already in progress', { waitMs: 8000 });
}

// Worker idle-boundary peer mailbox auto-flush (prevents stranded messages on dev/designer/verifiers).
async function flushInboxCommand(options) {
  const { runId, runDir, inRun, runParent } = await resolveRunContextForEvent(options);
  const role = options.role?.trim();
  if (!role) throw new CliError('Usage: hc-team flush-inbox --role <role> --run <runId>');
  const targetTerm = inRun.find(t => t.labels?.[roleLabel] === role);
  if (!targetTerm) throw new CliError(`No live role ${role} in run ${runId}`);
  const st = typeof targetTerm.status === 'string' ? targetTerm.status : targetTerm.status?.state;
  if (!options.force && st === 'working') {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    return { runId, role, flushed: false, skippedReason: `${role} is working (pass --force to deliver now)`, pending: bb.inboxes?.[role]?.length ?? 0 };
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const safeRole = role.replace(/[^a-zA-Z0-9._-]/g, '_');
  return withFileLock(join(locksDir, `flush-inbox-${safeRole}.lock`), async () => {
    let items = [];
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      items = [...(bb.inboxes?.[role] ?? [])];
    }, 'Run event log is busy', { waitMs: 5000 });
    if (!items.length) return { runId, role, flushed: false, count: 0 };
    const text = [
      `[Peer Mailbox #${runId} · ${items.length} deferred message(s) for ${role}]`,
      ...items.map(m => `- [${m.from}${m.slice ? ` ${m.slice}` : ''} ${m.kind}] ${oneLine(m.summary).slice(0, 1200)}${m.artifact ? ` [artifact: ${m.artifact}]` : ''}`),
    ].join('\n');
    const delivery = await deliver(targetTerm.address, text);
    const acked = Boolean(delivery.sent && delivery.started !== false);
    if (acked) {
      const itemIds = items.map(m => m?.id).filter(Boolean);
      const ackEv = itemIds.length === items.length
        ? { ts: new Date().toISOString(), from: 'system', to: role, kind: 'mailbox-clear', role, ids: itemIds }
        : { ts: new Date().toISOString(), from: 'system', to: role, kind: 'mailbox-clear', role, count: items.length };
      await withFileLock(join(locksDir, 'events.lock'), async () => {
        await appendRunEvents(runId, [ackEv], { hasParent: runParent !== null });
      }, 'Run event log is busy', { waitMs: 5000 });
    }
    return { runId, role, flushed: acked, address: targetTerm.address, count: items.length, ...delivery };
  }, `${role} mailbox flush is already in progress`, { waitMs: 8000 });
}

// Tier-0 silent state update: writes to Blackboard + events.jsonl with ZERO PTY interrupts.
async function reportProgress(summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Report summary');
  const { runId, runDir, runParent, from, self, inRun } = await resolveRunContextForEvent(options);
  const sliceOpt = options.slice;
  if (sliceOpt !== undefined && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const ts = new Date().toISOString();
  const event = {
    ts, from, to: 'board', kind: 'report', summary,
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  const senderTerm = self && self.labels?.[runLabel] === runId ? self : inRun.find(t => t.labels?.[roleLabel] === from);
  if (senderTerm) {
    const labelSummary = [...oneLine(`${sliceOpt ? `${sliceOpt}: ` : ''}${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', senderTerm.address, `${lastLabel}=report|board|${labelSummary}`]).catch(() => {});
  }
  return { runId, ...event, interrupts: 0 };
}

async function factAdd(summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Fact summary');
  const { runId, runDir, runParent, from } = await resolveRunContextForEvent(options);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let event;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const existingIds = Object.keys(bb.facts ?? {});
    const maxNum = existingIds.reduce((m, id) => Math.max(m, Number(id.slice(1)) || 0), 0);
    const factId = `F${maxNum + 1}`;
    event = {
      ts: new Date().toISOString(),
      from,
      to: 'board',
      kind: 'fact-add',
      factId,
      summary,
      ...(options.key?.trim() ? { key: options.key.trim() } : {}),
      ...(options.scope?.trim() ? { scope: options.scope.trim() } : {}),
    };
    await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  return { runId, ...event };
}

async function factList(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const items = options.all ? Object.values(bb.facts ?? {}) : blackboardViews(bb).facts;
  return { runId, count: items.length, items };
}

async function factClear(target, options) {
  const { runId, runDir, runParent, from } = await resolveRunContextForEvent(options);
  const isIdRef = /^F[1-9]\d*$/.test(target);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'board',
    kind: 'fact-clear',
    ...(isIdRef ? { factId: target } : { key: target }),
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  return { runId, cleared: target };
}

async function waiveAdd(pattern, options) {
  if (!String(pattern ?? '').trim()) throw new CliError('Waiver pattern must not be empty');
  const { runId, runDir, runParent, from, selfIsRole } = await resolveRunContextForEvent(options);
  if (selfIsRole) throw new CliError('Only parent (PO) or operator can add gate waivers');
  const ownerSlice = options.owner?.trim() || options.slice?.trim() || null;
  if (ownerSlice && !sliceIdPattern.test(ownerSlice)) throw new CliError(`Invalid --owner slice ID: ${ownerSlice}`);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let event;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const existingIds = Object.keys(bb.waivers ?? {});
    const maxNum = existingIds.reduce((m, id) => Math.max(m, Number(id.slice(1)) || 0), 0);
    const waiverId = `W${maxNum + 1}`;
    event = {
      ts: new Date().toISOString(),
      from,
      to: 'board',
      kind: 'waive-add',
      waiverId,
      pattern: pattern.trim(),
      ...(ownerSlice ? { ownerSlice } : {}),
      reason: options.reason?.trim() || `External failure owned by ${ownerSlice ?? 'another slice'}`,
    };
    await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  return { runId, ...event };
}

async function waiveList(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const items = options.all ? Object.values(bb.waivers ?? {}) : blackboardViews(bb).waivers;
  return { runId, count: items.length, items };
}

async function waiveClear(target, options) {
  const { runId, runDir, runParent, from, selfIsRole } = await resolveRunContextForEvent(options);
  if (selfIsRole) throw new CliError('Only parent (PO) or operator can clear gate waivers');
  const isW = /^W[1-9]\d*$/.test(target);
  const isS = sliceIdPattern.test(target);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'board',
    kind: 'waive-clear',
    ...(isW ? { waiverId: target } : isS ? { ownerSlice: target } : { pattern: target }),
    summary: options.reason?.trim() || 'cleared by parent',
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  return { runId, cleared: target };
}

async function decisionExport(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const views = blackboardViews(bb);
  const markdown = renderDecisionExportMarkdown({
    runId,
    presetId: meta?.presetId ?? null,
    decisions: views.decisions,
    facts: views.facts,
  });
  const title = `hc-team durable memory: ${meta?.presetId ?? 'run'} #${runId}`;
  return { runId, title, decisionCount: views.decisions.length, factCount: views.facts.length, markdown };
}

async function metaAuditCommand(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  return auditRunMeta(runDir, {
    runId,
    meta,
    preset,
    includeHindsight: !options['no-hindsight'],
    presetsDir: getPresetsDir(),
  });
}

async function resolveBaseRevision(projectRoot) {
  if (!projectRoot) return 'unknown';
  const label = basename(projectRoot);
  if (await statFile(join(projectRoot, '.jj'))) {
    const jjRev = await exec('jj', ['--no-pager', 'log', '-r', '@', '--no-graph', '-T', 'change_id.short(8)'], { cwd: projectRoot, timeout: 4000 })
      .then(r => r.stdout.trim())
      .catch(() => '');
    if (jjRev) return `jj:${jjRev} @ ${label}`;
  }
  const gitRev = await exec('git', ['rev-parse', '--short', 'HEAD'], { cwd: projectRoot, timeout: 4000 })
    .then(r => r.stdout.trim())
    .catch(() => '');
  return gitRev ? `git:${gitRev} @ ${label}` : `unknown @ ${label}`;
}

async function metaRetroCommand(runIdArg, options) {
  if (options.ingest) {
    throw new CliError('--ingest was removed: lessons reach Hindsight through the PO session retain; use --write for the local retro');
  }
  const audit = await metaAuditCommand(runIdArg, options);
  const runDir = runPath(audit.runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(audit.runId, { hasParent: meta?.parent !== null, persist: false });
  const views = blackboardViews(bb);
  const projectRoot = meta?.projectRoot ?? null;
  const baseRevision = await resolveBaseRevision(projectRoot);
  const markdown = renderMetaRetroMarkdown(audit, {
    decisions: views.decisions,
    facts: views.facts,
    slices: views.slices,
    baseRevision,
    projectRoot,
  });
  const title = `Meta-Retrospective: ${audit.presetId ?? 'run'} #${audit.runId} (Health ${audit.score}/100)`;
  let retroPath = null;
  if (options.write) {
    retroPath = join(runDir, 'retro.md');
    await atomicWrite(retroPath, `${markdown}\n`, { replace: true });
  }
  return {
    runId: audit.runId,
    score: audit.score,
    grade: audit.grade,
    baseRevision,
    title,
    markdown,
    ...(retroPath ? { retroPath } : {}),
    audit,
  };
}

// ---------- Self-Improvement Memory (SIM) Ledger (arXiv:2611.18856) ----------

const SIM_LEDGER_VERDICTS = new Set(['keep', 'revert', 'pending']);
const SIM_LEDGER_FINAL_VERDICTS = new Set(['keep', 'revert']);

export function getSimLedgerPath({ projectRoot = null } = {}) {
  const configured = typeof process.env.HC_TEAM_LEDGER_PATH === 'string' ? process.env.HC_TEAM_LEDGER_PATH.trim() : '';
  if (configured) return resolve(expandHome(configured));
  if (projectRoot && typeof projectRoot === 'string' && projectRoot.trim()) {
    return join(resolve(expandHome(projectRoot.trim())), '.hc-team', 'sim-ledger.jsonl');
  }
  return join(dirname(runsDir), 'sim-ledger.jsonl');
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

export async function appendSimLedgerEntry(entry, { ledgerPath = null, projectRoot = null } = {}) {
  const targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot });
  const rootCause = String(entry?.rootCause ?? '').trim();
  if (!rootCause) throw new CliError('SIM ledger entry requires a non-empty rootCause');
  const target = String(entry?.target ?? '').trim();
  const edit = String(entry?.edit ?? '').trim();
  const verdict = String(entry?.verdict ?? 'pending').trim().toLowerCase();
  if (!SIM_LEDGER_VERDICTS.has(verdict)) {
    throw new CliError(`Invalid --verdict: ${verdict}; expected keep, revert, or pending`);
  }
  const record = {
    id: `SIM-${Date.now().toString(36)}-${randomBytes(2).toString('hex')}`,
    ts: new Date().toISOString(),
    runId: entry?.runId ? String(entry.runId).trim() : null,
    rootCause,
    target: target || null,
    edit: edit || null,
    predictedDelta: entry?.predictedDelta ? String(entry.predictedDelta).trim() : null,
    observedBefore: entry?.observedBefore ? String(entry.observedBefore).trim() : null,
    observedAfter: entry?.observedAfter ? String(entry.observedAfter).trim() : null,
    modelRoute: entry?.modelRoute ? String(entry.modelRoute).trim() : null,
    verdict,
  };
  await mkdir(dirname(targetPath), { recursive: true });
  await withFileLock(join(dirname(targetPath), 'sim-ledger.lock'), async () => {
    await appendFile(targetPath, `${JSON.stringify(record)}\n`, { mode: 0o600 });
  }, 'SIM ledger is busy', { waitMs: 5000 });
  return { path: targetPath, entry: record };
}

export async function resolveSimLedgerEntry(entryId, patch = {}, { ledgerPath = null, projectRoot = null } = {}) {
  const targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot });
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
    updated = {
      ...existing,
      verdict,
      ...(patch.observedAfter !== undefined && patch.observedAfter !== null && String(patch.observedAfter).trim()
        ? { observedAfter: String(patch.observedAfter).trim() }
        : {}),
      ...(patch.edit !== undefined && patch.edit !== null && String(patch.edit).trim()
        ? { edit: String(patch.edit).trim() }
        : {}),
      updatedAt: new Date().toISOString(),
    };
    await appendFile(targetPath, `${JSON.stringify(updated)}\n`, { mode: 0o600 });
  }, 'SIM ledger is busy', { waitMs: 5000 });
  return { path: targetPath, entry: updated };
}

export async function readSimLedger({ ledgerPath = null, projectRoot = null, runId = null, verdict = null, limit = 50 } = {}) {
  const targetPath = ledgerPath ?? getSimLedgerPath({ projectRoot });
  const raw = await readFile(targetPath, 'utf8').catch(() => '');
  let entries = foldSimLedgerRows(raw);
  if (runId) entries = entries.filter(e => e.runId === runId);
  if (verdict) entries = entries.filter(e => e.verdict === verdict);
  const maxItems = Number.isInteger(limit) && limit > 0 ? limit : 50;
  return { path: targetPath, total: entries.length, entries: entries.slice(-maxItems) };
}

async function resolveLedgerProjectRoot(options) {
  if (options.cwd) return getRoot(options.cwd).catch(() => resolve(expandHome(options.cwd)));
  if (options.run) {
    const meta = await readJson(join(runPath(options.run), 'meta.json'), true).catch(() => null);
    if (meta?.projectRoot) return meta.projectRoot;
  }
  return getRoot().catch(() => null);
}

async function metaLedgerCommand(sub, id, options) {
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
      projectRoot,
      runId: options.run ?? null,
      verdict: options.verdict ? String(options.verdict).trim().toLowerCase() : null,
      limit: Number.isFinite(limit) && limit > 0 ? limit : 50,
    });
  }
  throw new CliError(`Unknown meta-ledger action: ${sub}`);
}

async function tuneRun(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const changes = {};
  let presetUpdated = false;

  // Validate option values BEFORE acquiring snapshot.lock
  let poNotifyVal, peerDeliveryVal, hindsightVal, verifyWhenParsed, verifyStageParsed, worktreeParsed;
  if (options['po-notify'] !== undefined) {
    poNotifyVal = String(options['po-notify']).trim();
    if (!['all', 'digest', 'exceptions'].includes(poNotifyVal)) {
      throw new CliError(`Invalid --po-notify value: ${poNotifyVal}; expected all, digest, or exceptions`);
    }
  }
  if (options['peer-delivery'] !== undefined) {
    peerDeliveryVal = String(options['peer-delivery']).trim();
    if (!['direct', 'mailbox'].includes(peerDeliveryVal)) {
      throw new CliError(`Invalid --peer-delivery value: ${peerDeliveryVal}; expected direct or mailbox`);
    }
  }
  if (options['hindsight-workers'] !== undefined) {
    hindsightVal = String(options['hindsight-workers']).trim();
    if (!HINDSIGHT_MODES.has(hindsightVal)) {
      throw new CliError(`Invalid --hindsight-workers value: ${hindsightVal}; expected ${[...HINDSIGHT_MODES].join(', ')}`);
    }
  }
  if (options['verify-when'] !== undefined) {
    const raw = String(options['verify-when']);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --verify-when format; expected <roleId>:<json>');
    const roleId = raw.slice(0, colon).trim();
    const specRaw = raw.slice(colon + 1).trim();
    let spec;
    try { spec = specRaw === 'null' ? null : JSON.parse(specRaw); } catch (e) {
      throw new CliError(`Invalid JSON in --verify-when: ${messageOf(e)}`);
    }
    verifyWhenParsed = { roleId, spec };
  }
  if (options['verify-stage'] !== undefined) {
    const raw = String(options['verify-stage']);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --verify-stage format; expected <roleId>:<1|2>');
    const roleId = raw.slice(0, colon).trim();
    const stage = Number(raw.slice(colon + 1).trim());
    if (!Number.isInteger(stage) || stage < 1 || stage > 2) {
      throw new CliError(`Invalid --verify-stage level: ${raw}; expected 1 or 2`);
    }
    verifyStageParsed = { roleId, stage };
  }
  if (options.worktree !== undefined) {
    const raw = String(options.worktree);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --worktree format; expected <roleId>:<true|false>');
    const roleId = raw.slice(0, colon).trim();
    const valStr = raw.slice(colon + 1).trim().toLowerCase();
    if (valStr !== 'true' && valStr !== 'false') {
      throw new CliError(`Invalid --worktree value: ${raw}; expected true or false`);
    }
    worktreeParsed = { roleId, enabled: valStr === 'true' };
  }

  // Serialize meta.json & preset.json updates under snapshot.lock so concurrent spawn/tune never lost-update!
  const { preset, meta: latestMeta } = await updateRunStateUnderLock(runDir, locksDir, (curPreset, curMeta) => {
    const nextMeta = { ...(curMeta ?? { runId }) };
    let nextPreset = curPreset ? { ...curPreset, roles: (curPreset.roles ?? []).map(r => ({ ...r })) } : null;
    let writeMeta = false;
    let writePreset = false;

    if (poNotifyVal !== undefined) { nextMeta.poNotify = poNotifyVal; changes.poNotify = poNotifyVal; writeMeta = true; }
    if (peerDeliveryVal !== undefined) { nextMeta.peerDelivery = peerDeliveryVal; changes.peerDelivery = peerDeliveryVal; writeMeta = true; }
    if (hindsightVal !== undefined) { nextMeta.hindsightWorkers = hindsightVal; changes.hindsightWorkers = hindsightVal; writeMeta = true; }
    if (verifyWhenParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === verifyWhenParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${verifyWhenParsed.roleId} in run #${runId} preset.json`);
      if (verifyWhenParsed.spec === null) delete role.verifyWhen;
      else role.verifyWhen = verifyWhenParsed.spec;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.verifyWhen = verifyWhenParsed;
    }
    if (verifyStageParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === verifyStageParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${verifyStageParsed.roleId} in run #${runId} preset.json`);
      role.verifyStage = verifyStageParsed.stage;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.verifyStage = verifyStageParsed;
    }
    if (worktreeParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === worktreeParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${worktreeParsed.roleId} in run #${runId} preset.json`);
      role.worktree = worktreeParsed.enabled;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.worktree = worktreeParsed;
    }
    return { preset: nextPreset, meta: nextMeta, writePreset, writeMeta };
  });
  const meta = latestMeta ?? { runId };

  if (Object.keys(changes).length) {
    await appendRunEvents(runId, [{
      ts: new Date().toISOString(),
      from: options.from ?? 'operator',
      to: 'board',
      kind: 'tune',
      summary: `Live tuned: ${Object.entries(changes).map(([k, v]) => `${k}=${typeof v === 'object' ? JSON.stringify(v) : v}`).join(', ')}`,
      changes,
    }], { hasParent: meta?.parent !== null });
  }

  let poGuideRefreshed = false;
  if (options['refresh-po-guide'] && preset) {
    const terminals = await listTerminals(runId).catch(() => []);
    const activeRoles = terminals
      .filter(t => t.labels?.[roleLabel] && !t.labels?.[serverLabel])
      .map(t => {
        const id = t.labels[roleLabel];
        const base = preset.roles.find(r => r.id === id) ?? preset.roles.find(r => id.startsWith(`${r.id}-`)) ?? { id, title: id };
        return { ...base, id, address: t.address };
      });
    if (activeRoles.length) {
      const verifyRoles = activeRoles.filter(r => r.verify);
      await writePoGuide(runDir, {
        runId,
        preset,
        activeRoles,
        verifyRoles,
        servers: [],
        dynamicModels: Boolean(meta.dynamicModels),
        modelPool: meta.modelPool ?? null,
      });
      poGuideRefreshed = true;
    }
  }

  return { runId, changes, presetUpdated, poGuideRefreshed, meta: { poNotify: meta.poNotify ?? 'all', peerDelivery: meta.peerDelivery ?? 'direct', hindsightWorkers: meta.hindsightWorkers ?? 'inherit' } };
}

async function inferSelfRole(runId, fallbackRole) {
  const termId = process.env.HC_TERMINAL_ID;
  if (!termId) return fallbackRole;
  const terms = await listTerminals(runId).catch(() => []);
  const self = terms.find(t => t.address === termId);
  return self?.labels?.[roleLabel] ?? fallbackRole;
}

async function leaseCommand(sub, positional, options) {
  const runId = await resolveBoardRunId(options.run, options);
  const owner = options.owner ?? options.from ?? await inferSelfRole(runId, 'parent');
  const kind = options.kind ?? 'file';
  const opMap = { acquire: 'lease.acquire', renew: 'lease.renew', release: 'lease.release', list: 'lease.list', check: 'lease.check' };
  const op = opMap[sub];
  if (!op) throw new CliError(`Unknown lease action: ${sub}`);
  const params = { runId, owner, ...(options.kind ? { kind } : {}) };
  if (sub === 'acquire' || sub === 'renew') {
    if (!positional[0]) throw new CliError(`Usage: hc-team lease ${sub} <pattern> --run <runId>`);
    params.kind = kind;
    params.pattern = positional[0];
    params.exclusive = !options.shared;
    if (options.ttl) params.ttlMs = Number(options.ttl) * 1000;
    if (options.reason) params.reason = options.reason;
  } else if (sub === 'release') {
    if (positional[0]) params.pattern = positional[0];
  } else if (sub === 'check') {
    params.paths = positional;
  }
  const res = await brokerRpcOrThrow(op, params, 1500);
  if ((sub === 'acquire' && res.acquired === false) || (sub === 'renew' && res.renewed === false) || (sub === 'check' && res.ok === false)) {
    process.exitCode = 1;
  }
  return res;
}

async function workCommand(sub, positional, options) {
  const runId = await resolveBoardRunId(options.run, options);
  const worker = options.worker ?? options.from ?? await inferSelfRole(runId, 'dev');
  const opMap = { enqueue: 'work.enqueue', claim: 'work.claim', renew: 'work.renew', complete: 'work.complete', list: 'work.list' };
  const op = opMap[sub];
  if (!op) throw new CliError(`Unknown work action: ${sub}`);
  const params = { runId };
  if (sub === 'enqueue') {
    if (!positional[0]) throw new CliError('Usage: hc-team work enqueue <sliceId> [goal] --run <runId>');
    params.sliceId = positional[0];
    params.priority = options.priority ? Number(options.priority) : 5;
    params.dependsOn = options['depends-on'] ? String(options['depends-on']).split(',').filter(Boolean) : [];
    params.owns = options.owns ? String(options.owns).split(',').filter(Boolean) : [];
    params.tags = options.tags ? String(options.tags).split(',').filter(Boolean) : [];
    params.payload = { goal: positional[1] ?? '' };
  } else if (sub === 'claim') {
    params.worker = worker;
    if (options.ttl) params.leaseMs = Number(options.ttl) * 1000;
  } else if (sub === 'renew') {
    if (!positional[0]) throw new CliError('Usage: hc-team work renew <sliceId> --run <runId>');
    params.sliceId = positional[0];
    params.worker = worker;
    if (options.gen !== undefined) params.gen = Number(options.gen);
    if (options.ttl) params.leaseMs = Number(options.ttl) * 1000;
  } else if (sub === 'complete') {
    if (!positional[0]) throw new CliError('Usage: hc-team work complete <sliceId> --run <runId>');
    params.sliceId = positional[0];
    params.worker = worker;
    if (options.gen !== undefined) params.gen = Number(options.gen);
    if (options.force) params.force = true;
  }
  return brokerRpcOrThrow(op, params, 1500);
}

async function stop(runId, { force = false } = {}) {
  assertRunId(runId);
  const journal = join(runPath(runId), 'stopping.json');
  const recorded = await readJson(journal, true);
  if (recorded !== undefined && (!Array.isArray(recorded) || !recorded.every(isLocal))) {
    throw new CliError(`Invalid stop journal for run ${runId}`);
  }
  const terminals = await listTerminals(undefined, { includeFinished: true });
  const live = new Map(terminals.filter(t => t.state === 'live').map(t => [t.address, t]));
  const targets = terminals.filter(t => t.labels?.[runLabel] === runId
    || (t.state === 'finished' && recorded?.includes(t.address)));
  if (!force) {
    const killing = new Set(targets.filter(t => t.state === 'live').map(t => t.address));
    const descendants = [...live.values()].filter(t => {
      if (killing.has(t.address)) return false;
      const seen = new Set([t.address]);
      for (let parent = t.parent; parent && !seen.has(parent); parent = live.get(parent)?.parent) {
        if (killing.has(parent)) return true;
        seen.add(parent);
      }
      return false;
    });
    if (descendants.length) {
      const impacted = descendants.map(t => t.labels?.[runLabel] ? `${t.labels[runLabel]}/${t.address}` : t.address);
      throw new CliError(`Stopping run ${runId} would also end descendants: ${impacted.join(', ')}; pass --force to proceed`);
    }
  }
  if (targets.length) await atomicWrite(journal, pretty(targets.map(t => t.address)), { replace: true });
  const rows = await Promise.all(targets.map(async ({ address, state }) => {
    const killError = state === 'live' ? await hc(['kill', address]).then(() => null, error => messageOf(error)) : null;
    try {
      await hc(['rm', address]);
      return { address, stillLive: false };
    } catch (error) {
      return { address, stillLive: state === 'live' && killError !== null, reason: killError ?? messageOf(error) };
    }
  }));
  const stopped = rows.filter(row => !row.reason).map(row => row.address);
  const failed = rows.filter(row => row.reason);
  const anyStillLive = rows.some(row => row.stillLive);
  // P1-8: reclaim multi-GB Cargo target cache whenever no live terminals remain, even if `hc rm` failed on a finished terminal.
  if (!anyStillLive) {
    await rm(join(runPath(runId), 'cargo-target'), { recursive: true, force: true }).catch(() => {});
  }
  if (failed.length) throw new CliError(`Could not stop ${failed.map(row => row.address).join(', ')}; stopped ${stopped.join(', ') || 'none'}`,
    failed.map(row => ({ path: pointer('/terminals', row.address), message: row.reason })));
  await unlink(journal).catch(error => { if (error.code !== 'ENOENT') throw error; });
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const wtCleanup = await cleanupRunWorktrees(runId, meta?.projectRoot ?? null).catch(() => ({ cleaned: [], leftover: [] }));
  return {
    runId,
    stopped,
    ...(wtCleanup.cleaned.length ? { cleanedWorktrees: wtCleanup.cleaned } : {}),
    ...(wtCleanup.leftover.length ? { leftoverWorktrees: wtCleanup.leftover } : {}),
  };
}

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

const usage = `Usage: hc-team <schema|seed|preset|overlay|roles|routes|models|machine|update-project|launch|fallback|refresh|po-brief|spawn|send|ready|close|board|inbox|flush-po|report|fact|waive|human|decision|status|stop|servers|mcp> [options]\n`
  + `Preset commands: list, get <id>, validate, save, delete <id>\n`
  + `Overlay: overlay show <id> | overlay save <id> (--json <text> | --file <path> | --stdin) [--merged] [--update --expected-sha <sha>] [--expected-global-sha <sha>] | overlay remove <id> [--config-only] [--yes [--expected-plan <sha>]] (all accept --cwd <dir>)\n`
  + `Project: update-project <id> [--prune] [--dry-run] [--cwd <dir>]\n`
  + `Roles: roles [--cwd <dir>] [--json]\n`
  + `Routes: routes [--json] | routes save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Models: models save (--text <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Machine: machine show [--json] | machine detect [--write] [--json] | machine save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Launch: launch <preset> [--cwd <dir>] [--roles <ids>] [--allow-harnesses <list>] [--allow-models <list>] [--dynamic-models] [--po-notify all|digest|exceptions] [--peer-delivery direct|mailbox] [--hindsight-workers off|read|full] [--with-servers] [--run <runId>] [--dry-run] [--json]\n`
  + `Fallback: fallback <roleId> [--run <runId>] [--exhausted <model|harness>] [--exhausted-harness <harness>] [--to <model[:effort]>] [--reason "<summary>"] [--dry-run] [--json]\n`
  + `Refresh: refresh <roleId> [--run <runId>] [--context "<curated brief>"] [--context-file <path>] [--to <model[:effort]>] [--force] [--reason "<why>"] [--no-resume] [--keep-tail] [--dry-run] [--json]\n`
  + `PO Brief: po-brief [--run <runId>] [--parent <addr>] [--hook plain|claude|codex|agy] [--json]\n`
  + `Spawn: spawn [--run <runId>] (--from <preset>.<role> [--id <roleId>] [--task "<task>"] | --id <roleId> --agent <route> --task "<task>") [--title "<title>"] [--read-only] [--verify] [--owns <globs>] [--dry-run] [--json]\n`
  + `Send: send <role|parent> ["<summary>" | --stdin | --file <path>] [--accept "<check>"] [--slice <S#>] [--round <n>] [--depends-on <S1,S2>] [--owns <globs>] [--strict-owns] [--tags <list>] [--verdict pass|fail] [--kind <kind>] [--defer] [--urgent] [--artifact <path>] [--run <runId>] [--from <role|parent>]\n`
  + `Ready: ready <S#> ["<route & how to verify>" | --stdin | --file <path>] [--url <url>] [--no-preview] [--verifiers <list>] [--skip-verify] [--include-vendor] [--no-gate] [--run <runId>] [--from <role>] [-- <pathspec>...]\n`
  + `Close: close <S#> "<reason>" [--run <runId>] [--from <parent>]\n`
  + `Blackboard: board [runId] [--slice <S#>] [--all] [--json] | inbox [--role <id|parent>] [--pop] [--run <runId>] [--json] | flush-po [--run <runId>] [--force] [--json] | report ["<summary>" | --stdin | --file <path>] [--slice <S#>] [--run <runId>]\n`
  + `Facts & Waivers: fact add "<fact>" [--key <k>] [--scope <glob>] [--run <runId>] | fact list [--all] [--run <runId>] | fact clear <F#|key> [--run <runId>] | waive add "<pattern>" [--owner <S#>] [--reason "<why>"] [--run <runId>] | waive list [--all] [--run <runId>] | waive clear <W#|S#|pattern> [--run <runId>]\n`
  + `Human: human add "<summary>" [--category decision|auth|secret|permission|verify|other] [--importance <0-10>] [--context "<why it matters to user>"] [--options "A: ... — ... | B: ... — ..."] [--recommend "<id — why>"] [--resume "<PO resumption packet>"] [--resume-file <path>] [--action "<what user must do>"] [--impact "<what was skipped>"] [--slice <S#>] [--url <url>] [--artifact <path>] [--run <runId>] [--from <role|parent>] | human resolve <H#> ["<note>"] [--choice <id>] [--dismiss] [--notify-parent] [--run <runId>] | human list [--all] [--run <runId>]\n`
  + `Decision: decision log "<topic>" --importance <3-10> --decision "<chosen>" [--by po|advisor|human|<role>] [--why "<rationale>"] [--options "<alternatives>"] [--slice <S#>] [--human <H#>] [--run <runId>] | decision list [--run <runId>] [--cwd <dir>] [--all-runs] [--min-importance <n>] [--by <who>] | decision export [--run <runId>] [--json]\n`
  + `Meta / RSI: meta-audit [runId] [--no-hindsight] [--json] | meta-retro [runId] [--write] [--no-hindsight] [--json] | meta-ledger add "<rootCause>" [--cwd <dir>] [--target "<path>"] [--edit "<change>"] [--predicted "<delta>"] [--before "<metrics>"] [--after "<metrics>"] [--model-route "<route>"] [--verdict keep|revert|pending] [--run <runId>] | meta-ledger resolve <SIM-id> --verdict keep|revert [--observed-after "<metrics>"] [--edit "<note>"] [--cwd <dir>] [--run <runId>] | meta-ledger list [--cwd <dir>] [--run <runId>] [--verdict keep|revert|pending] [--limit <n>] [--json]\n`
  + `Status / MCP: status [runId] [--all-slices] [--json] | mcp\n`;

async function collectReferencedExecutables() {
  const names = new Set(['hc']);
  const { routes, models } = await loadRoutes().catch(() => ({ routes: {}, models: null }));
  for (const entry of Object.values(routes)) {
    const exe = entry?.command?.[0];
    if (exe && !exe.includes('/')) names.add(exe);
  }
  for (const entry of Object.values(models ?? {})) {
    const exe = entry?.command?.[0];
    if (exe && !exe.includes('/')) names.add(exe);
  }
  for (const file of await jsonFiles(getPresetsDir())) {
    try {
      const raw = await readJson(join(getPresetsDir(), file));
      for (const role of raw?.roles ?? []) {
        const exe = role?.command?.[0];
        if (exe && !exe.includes('/')) names.add(exe);
      }
      for (const srv of raw?.servers ?? []) {
        const exe = srv?.command?.[0];
        if (exe && !exe.includes('/')) names.add(exe);
      }
    } catch { /* Ignore malformed presets while inspecting machine executables. */ }
  }
  return [...names].sort();
}

async function inspectMachine({ detect = false, write = false } = {}) {
  const path = getMachineConfigPath();
  const rawBytes = await readBytes(path, true);
  const exists = rawBytes !== undefined;
  const current = exists ? checkedMachine(parseJson(rawBytes, path), `Invalid machine config ${path}`)
    : { schemaVersion: 1, executables: {}, path: [], env: {} };
  const names = [...new Set([...await collectReferencedExecutables(), ...Object.keys(current.executables)])].sort();
  const nextExecutables = { ...current.executables };
  const executables = names.map(name => {
    const configured = Object.hasOwn(current.executables, name) ? current.executables[name] : null;
    try {
      const probe = resolveExecutableWithSource(name, process.cwd(), { ignoreMachine: detect });
      if (detect) nextExecutables[name] = probe.resolved;
      return { name, configured, resolved: probe.resolved, ok: true, source: probe.source };
    } catch (error) {
      return { name, configured, resolved: null, ok: false, source: 'missing', error: messageOf(error) };
    }
  });
  let config = current;
  let sha = rawBytes ? sha256(rawBytes) : null;
  if (detect) {
    config = { schemaVersion: 1, executables: nextExecutables, path: current.path, env: current.env };
    if (write) {
      const data = pretty(config);
      await atomicWrite(path, data, { replace: true });
      machineConfigCache = { path, config };
      sha = sha256(data);
    }
  }
  return { path, exists: exists || Boolean(detect && write), sha, config, executables };
}

async function main(rawArgs) {
  const leadingJson = rawArgs[0] === '--json';
  const [verb, ...rest] = leadingJson ? rawArgs.slice(1) : rawArgs;
  const [sub, ...subArgs] = rest;
  if (!verb || ['-h', '--help'].includes(verb) || (['preset', 'machine', 'overlay', 'human', 'decision', 'fact', 'waive', 'lease', 'work', 'meta-ledger'].includes(verb) && ['-h', '--help'].includes(sub))) {
    process.stdout.write(usage);
    return;
  }
  const hasSub = ['preset', 'machine', 'overlay', 'human', 'decision', 'fact', 'waive', 'lease', 'work', 'meta-ledger'].includes(verb) || ((verb === 'routes' || verb === 'models') && sub === 'save');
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
    launch: { cwd: 'value', parent: 'value', 'no-parent': 'flag', 'no-pair': 'flag', 'notify-parent': 'flag', roles: 'value', task: 'value', 'with-servers': 'flag', run: 'value', 'dry-run': 'flag', 'allow-harnesses': 'value', 'allow-models': 'value', 'dynamic-models': 'flag', 'po-notify': 'value', 'peer-delivery': 'value', 'hindsight-workers': 'value' },
    fallback: { run: 'value', exhausted: 'value', 'exhausted-harness': 'value', to: 'value', force: 'flag', reason: 'value', 'dry-run': 'flag' },
    refresh: { run: 'value', context: 'value', 'context-file': 'value', to: 'value', force: 'flag', reason: 'value', 'no-resume': 'flag', 'keep-tail': 'flag', 'dry-run': 'flag' },
    'po-brief': { run: 'value', parent: 'value', hook: 'value' },
    spawn: { run: 'value', from: 'value', id: 'value', title: 'value', agent: 'value', task: 'value', 'read-only': 'flag', verify: 'flag', after: 'value', owns: 'value', 'dry-run': 'flag' },
    send: { ...inputSpec, kind: 'value', artifact: 'value', run: 'value', from: 'value', accept: 'value', slice: 'value', round: 'value', upstream: 'value', 'depends-on': 'value', owns: 'value', 'strict-owns': 'flag', tags: 'value', defer: 'flag', urgent: 'flag', verdict: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    ready: { ...inputSpec, url: 'value', 'no-preview': 'flag', artifact: 'value', 'next-accept': 'value', verifiers: 'value', 'skip-verify': 'flag', 'include-vendor': 'flag', 'no-gate': 'flag', run: 'value', from: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    close: { run: 'value', from: 'value', human: 'value', 'human-category': 'value', 'human-action': 'value', 'human-impact': 'value', 'human-url': 'value', 'human-key': 'value' },
    board: { run: 'value', slice: 'value', all: 'flag' },
    inbox: { run: 'value', role: 'value', pop: 'flag', from: 'value' },
    'flush-po': { run: 'value', force: 'flag', from: 'value' },
    'flush-inbox': { run: 'value', role: 'value', force: 'flag', from: 'value' },
    report: { ...inputSpec, slice: 'value', artifact: 'value', run: 'value', from: 'value' },
    'fact add': { ...inputSpec, key: 'value', scope: 'value', run: 'value', from: 'value' },
    'fact list': { run: 'value', all: 'flag' },
    'fact clear': { run: 'value', from: 'value' },
    'waive add': { owner: 'value', slice: 'value', reason: 'value', run: 'value', from: 'value' },
    'waive list': { run: 'value', all: 'flag' },
    'waive clear': { reason: 'value', run: 'value', from: 'value' },
    'human add': { category: 'value', importance: 'value', context: 'value', options: 'value', recommend: 'value', resume: 'value', 'resume-file': 'value', action: 'value', impact: 'value', slice: 'value', url: 'value', artifact: 'value', key: 'value', run: 'value', from: 'value' },
    'human resolve': { choice: 'value', dismiss: 'flag', 'notify-parent': 'flag', run: 'value', from: 'value' },
    'human list': { all: 'flag', 'all-runs': 'flag', cwd: 'value', run: 'value' },
    'decision log': { importance: 'value', decision: 'value', by: 'value', why: 'value', options: 'value', slice: 'value', human: 'value', force: 'flag', run: 'value', from: 'value' },
    'decision list': { run: 'value', cwd: 'value', 'all-runs': 'flag', 'min-importance': 'value', by: 'value' },
    'decision export': { run: 'value' },
    'meta-audit': { run: 'value', 'no-hindsight': 'flag' },
    'meta-retro': { run: 'value', 'no-hindsight': 'flag', write: 'flag', ingest: 'flag' },
    'meta-ledger add': { cwd: 'value', run: 'value', target: 'value', edit: 'value', predicted: 'value', before: 'value', after: 'value', 'model-route': 'value', verdict: 'value' },
    'meta-ledger resolve': { cwd: 'value', run: 'value', verdict: 'value', 'observed-after': 'value', after: 'value', edit: 'value' },
    'meta-ledger list': { cwd: 'value', run: 'value', verdict: 'value', limit: 'value' },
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
    status: { 'all-slices': 'flag', open: 'flag' }, stop: { force: 'flag' }, servers: { run: 'value', spaces: 'value' }, mcp: {},
  };
  try {
    if (!Object.hasOwn(specs, action)) throw new CliError(`Unknown command: ${action}`);
    const jsonInput = ['overlay save', 'preset save', 'preset validate', 'routes save', 'machine save'].includes(action);
    const positional = parseOptions(args, specs[action], options, jsonInput);
    if (options.help) { process.stdout.write(usage); return; }
    const hasExternalText = Boolean(options.stdin || options.file !== undefined);
    const min = ['send', 'ready'].includes(action)
      ? (hasExternalText ? 1 : 2)
      : ['report', 'fact add'].includes(action)
        ? (hasExternalText ? 0 : 1)
        : ['overlay show', 'overlay remove', 'overlay save', 'preset get', 'preset delete', 'update-project', 'launch', 'fallback', 'refresh', 'close', 'human add', 'human resolve', 'decision log', 'fact clear', 'waive add', 'waive clear', 'meta-ledger add', 'meta-ledger resolve', 'stop'].includes(action) ? 1 : 0;
    const max = ['ready', 'lease check'].includes(action) ? Infinity : ['status', 'board', 'report', 'fact add', 'meta-audit', 'meta-retro', 'tune', 'broker', 'terminals', 'lease acquire', 'lease renew', 'lease release', 'work renew', 'work complete'].includes(action) ? 1 : ['send', 'close', 'human resolve', 'work enqueue'].includes(action) ? 2 : min;
    if (positional.length < min || positional.length > max) throw new CliError(`Usage: hc-team ${action}${min >= 1 ? ' <id>' : ''}${min === 2 ? ' "<summary>"' : ''} [options]`);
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
        const { reviewed, models, routes, routesSha } = await loadRoutes();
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
          routesPath: routesPath(), reviewed, ...(models ? { models } : {}), routes, routesSha,
          modelsPath: modelsFile,
          modelsText: modelsBytes ? modelsBytes.toString('utf8') : '',
          modelsSha: modelsBytes ? sha256(modelsBytes) : null,
          usage, literalRoles,
        };
        break;
      }
      case 'routes save': {
        const table = checkedRoutes(await presetInput(options, false));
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
        const config = checkedMachine(await presetInput(options, false));
        const path = getMachineConfigPath();
        const data = pretty(config);
        await atomicWrite(path, data, { replace: true, expectedSha: options['expected-sha'] });
        machineConfigCache = { path, config };
        result = { path, sha: sha256(data), config };
        output = `Saved machine config: ${path}`;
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
              `When done: hc-team ready ${result.nextSlice.slice} "<summary>" --run ${result.runId}`,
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
        if (result.slice) {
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
            ...(result.poInbox.items.length ? [`po-inbox: ${result.poInbox.items.length} coalesced (${result.poInbox.rawCount} raw) → hc-team inbox --pop --run ${result.runId}`] : []),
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
        const banner = formatMetaAlertBanner(result);
        output = [
          `Meta-Audit #${result.runId} (${result.presetId ?? 'team'}): score ${result.score}/100 (${result.grade}) · ${result.eventCount} events`,
          `PO: ${result.metrics.poToParentCount} msgs, median gap ${result.metrics.poMedianGapSec ?? '-'}s (${result.metrics.poBurst30Pct}% <=30s)`,
          `Chatter: peer ${result.metrics.peerChatCount} (${result.metrics.peerChatPct}%) · collision ${result.metrics.collisionChatCount} (${result.metrics.collisionPct}%)`,
          ...result.metrics.verifiers.map(v => `Verifier ${v.role}: ${v.fail}/${v.total} fail (${v.catchRatePct}%), med ${v.medianSec ?? '-'}s, p90 ${v.p90Sec ?? '-'}s`),
          ...(result.simLedger ? [`SIM Ledger: ${result.simLedger.total} entry(s) (keep=${result.simLedger.counts.keep}, revert=${result.simLedger.counts.revert}, pending=${result.simLedger.counts.pending}) · ${result.simLedger.path}`] : []),
          ...(banner ? ['', banner] : []),
          ...result.findings.map(f => `[${f.severity.toUpperCase()}] ${f.id}: ${f.metric}\n  → ${f.fix}`),
          ...(result.hindsight?.findings?.length
            ? ['Hindsight:', ...result.hindsight.findings.map(f => `  [${f.severity.toUpperCase()}] ${f.id}: ${f.metric}\n    → ${f.fix}`)]
            : []),
        ].join('\n');
        break;
      }
      case 'meta-retro':
        result = await metaRetroCommand(id, options);
        output = [
          result.markdown,
          ...(result.retroPath ? ['', `Saved: ${result.retroPath}`] : []),
        ].join('\n');
        break;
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
        const rustDaemon = join(homedir(), '.local/bin/hc-teamd');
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
        const { runMcpServer } = await import('./hc-team-mcp.mjs');
        await runMcpServer();
        return;
      }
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
        result = await status(id, { openOnly: Boolean(options.open) });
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
              lines.push(`open (${run.runId}): ${openAttention.map(s => `${s.id} ${s.phase} (${s.owner})`).join(' · ')} → hc-team close <S#> "<reason>" --run ${run.runId}`);
            }
          }
          if (run.humanItems?.length) {
            lines.push(`human (${run.runId}): ${run.humanItems.map(h => `${h.id} [${h.category}${h.importance != null ? ` ${h.importance}/10` : ''}] ${oneLine(h.summary)}`).join(' | ')} (prune: hc-team human resolve <H#> --dismiss --run ${run.runId})`);
          }
          if (run.facts?.length) {
            lines.push(`facts (${run.runId}): ${run.facts.map(f => `${f.id}${f.key ? `[${f.key}]` : ''}: ${oneLine(f.summary)}`).join(' | ')}`);
          }
          if (run.waivers?.length) {
            lines.push(`waivers (${run.runId}): ${run.waivers.map(w => `${w.id}(${w.ownerSlice ?? 'run'}): ${w.pattern}`).join(' | ')}`);
          }
          if (run.poInboxCount > 0) {
            lines.push(`inbox (${run.runId}): ${run.poInboxCount} coalesced item(s) → hc-team inbox --pop --run ${run.runId}`);
          }
          if (run.decisionCount > 0 && run.decisionsLog) {
            lines.push(`decisions (${run.runId}): ${run.decisionCount} logged (${formatDecisionTierSummary(run.roles)}) → ${run.decisionsLog}`);
          }
          const heavyRoles = run.roles.filter(r => r.contextHeavy);
          if (heavyRoles.length) {
            const summaryList = heavyRoles.map(r => `${r.id} (${[r.contextPct != null ? `${r.contextPct}%` : null, Number.isInteger(r.turn) ? `${r.turn}t` : null].filter(Boolean).join(', ')})`).join(' · ');
            lines.push(`context (${run.runId}): ${summaryList} → hc-team refresh <role> --run ${run.runId} --context "<brief>" --json`);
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
                lines.push(`other presets (${run.runId}): ${crossRoles.map(r => `${r.ref}${r.verify ? '*' : ''}`).join(', ')} → hc-team spawn --run ${run.runId} --from <preset>.<role> --json`);
              } else {
                const presetNames = [...new Set(crossRoles.map(r => r.presetId))];
                lines.push(`other presets (${run.runId}): ${crossRoles.length} roles in ${presetNames.join(', ')} → hc-team roles | spawn --from <preset>.<role>`);
              }
            }
            lines.push(`PO dispatch (${run.runId}): ${head ? `New work -> hc-team send ${head} "<req>" --accept "<check>" --run ${run.runId}, then ${writer} (--upstream S<n>)` : `hc-team send ${writer} "<goal>" --accept "<check>" --run ${run.runId}`} · guide: ${join(runPath(run.runId), 'PO.md')} · hc-team po-brief`);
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

if (import.meta.main ?? (process.argv[1] && fileURLToPath(import.meta.url) === realpathSync(process.argv[1]))) {
  await main(process.argv.slice(2));
}
