import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { accessSync, constants, createReadStream, readFileSync, statSync } from 'node:fs';
import {
  lstat,
  readFile,
  readdir,
  readlink,
  realpath,
  rm,
  rmdir,
  stat,
  unlink,
} from 'node:fs/promises';
import { homedir, userInfo } from 'node:os';
import { basename, delimiter, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { bindPiRoutes, buildModelCatalog, catalogModelsOf, findCatalogEntries, modelKeyOf, normalizeHarness, parseRoleModelOverrides, resolveRoleModel, resolveRoleOverride, syncedModelsFrom } from '../model-pool.mjs';
import {
  CliError,
  assertPresetId,
  atomicWrite,
  command,
  expandHome,
  findAfterCycle,
  getMachineConfigPath,
  getPresetsDir,
  isId,
  isObject,
  messageOf,
  overlayPath,
  parseJson,
  pointer,
  presetId,
  presetPath,
  pretty,
  readBytes,
  readJson,
  roleId,
  routesPath,
  serverId,
  sha256,
  statFile,
  string,
  strings,
} from './core.mjs';

export const PRESET_JSON_SCHEMA = {
  $schema: 'https://json-schema.org/draft/2020-12/schema',
  title: 'hj-team preset v1',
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
    readyGate: { ...string, maxLength: 500, $comment: 'Optional Stage-0 deterministic shell gate run inside `hj-team ready` before waking LLM verifiers (honors active Blackboard waivers).' },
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

export function applyDefaults(schema, value) {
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

export function checked(preset, context = 'Invalid preset', routes = null) {
  const issues = validatePreset(preset, routes);
  if (issues.length) throw new CliError(context, issues);
  return applyDefaults(PRESET_JSON_SCHEMA, preset);
}

// Overlay bookkeeping, not preset fields: `version` counts revisions of this project override itself and
// `baseVersion` records the global preset version it was last synced with (overlay save/update-project).
const overlayMetaKeys = ['version', 'baseVersion'];

export const positiveInt = value => Number.isInteger(value) && value >= 1 ? value : null;

const overlayBody = overlay => isObject(overlay)
  ? Object.fromEntries(Object.entries(overlay).filter(([key]) => !overlayMetaKeys.includes(key))) : overlay;

export const globalVersionOf = preset => positiveInt(preset?.version) ?? 1;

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

export function parseCsvSet(value, normalize = v => v) {
  if (value === undefined || value === null) return null;
  const list = Array.isArray(value)
    ? value
    : String(value).split(',');
  const items = list.map(s => normalize(String(s ?? '').trim())).filter(Boolean);
  return new Set(items);
}

export function parseLaunchModelOptions(options, { existing = false } = {}) {
  const allowHarnessesOpt = options['allow-harnesses'] !== undefined ? [...parseCsvSet(options['allow-harnesses'], normalizeHarness)] : null;
  const allowModelsOpt = options['allow-models'] !== undefined ? [...parseCsvSet(options['allow-models'])] : null;
  const initialModel = options['initial-model'];
  let roleModelsOpt = null;
  if (options['role-models'] !== undefined) {
    try {
      roleModelsOpt = parseRoleModelOverrides(options['role-models']);
    } catch (error) {
      throw new CliError(messageOf(error));
    }
    if (!Object.keys(roleModelsOpt).length) throw new CliError('--role-models must not be empty');
  }
  if (initialModel !== undefined && (!initialModel || existing || !options.roles || allowHarnessesOpt || allowModelsOpt || roleModelsOpt)) {
    throw new CliError('--initial-model requires --roles on a new run without --allow-harnesses, --allow-models, or --role-models');
  }
  return { allowHarnessesOpt, allowModelsOpt, initialModel, roleModelsOpt };
}

export function applyModelPoolToPreset(preset, {
  routes = {}, models = {}, allowHarnesses = null, allowModels = null, excludeHarnesses = null, excludeModels = null,
  initialModel = null, initialRoles = null, roleOverrides = null,
} = {}) {
  const substitutions = [];
  const errors = new Map();
  const extraCommands = (preset.roles ?? []).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
  const catalog = (initialModel || roleOverrides) ? buildModelCatalog(routes, models, extraCommands) : null;
  // Only the selected templates change in the snapshot; the quota fallback pool stays open.
  const selected = initialRoles && new Set(initialRoles.map(r => r.templateId ?? r.id));
  if (initialModel) {
    if (!Object.hasOwn(catalog, initialModel)) {
      throw new CliError(`Unknown --initial-model: ${initialModel}`);
    }
    allowModels = [initialModel];
  }
  const overrides = roleOverrides && typeof roleOverrides === 'object' ? roleOverrides : null;
  if (overrides) {
    const roleIds = new Set((preset.roles ?? []).map(r => r.id));
    for (const id of Object.keys(overrides)) {
      if (!roleIds.has(id)) throw new CliError(`Unknown role in --role-models: ${id}`);
    }
  }
  const roles = (preset.roles ?? []).map(role => {
    if (selected && !selected.has(role.id)) return role;
    if (overrides && Object.hasOwn(overrides, role.id)) {
      const res = resolveRoleOverride(role, overrides[role.id], { routes, models, extraCommands, catalog, strictEffort: true });
      if (res.error) throw new CliError(`Invalid --role-models for ${role.id}: ${res.error}`);
      if (res.replaced) {
        substitutions.push({ roleId: role.id, from: res.from, to: res.to, reason: res.reason, ...(res.note ? { note: res.note } : {}) });
      }
      return { ...role, command: res.command };
    }
    const res = resolveRoleModel(role, {
      routes, models, extraCommands, allowHarnesses, allowModels, excludeHarnesses, excludeModels,
    });
    if (res.error) {
      errors.set(role.id, res.error);
      return role;
    }
    if (initialModel && modelKeyOf(res.to.harness, res.to.model) !== initialModel) {
      throw new CliError(`Cannot launch ${role.id} with --initial-model ${initialModel}`);
    }
    if (res.replaced) {
      substitutions.push({ roleId: role.id, from: res.from, to: res.to, reason: res.reason, ...(res.note ? { note: res.note } : {}) });
      return { ...role, command: res.command };
    }
    return role;
  });
  return { preset: { ...preset, roles }, substitutions, errors };
}

// Fallback `model` references are checked against the whole catalog only when a table is written
// (pass `syncedModels`): a model later dropped from a harness's settings must not make loading fail.
export function checkedRoutes(raw, { syncedModels } = {}) {
  const issues = [];
  validateShape(ROUTES_SCHEMA, raw, '', issues);
  if (!issues.length) {
    const reviewed = new Date(`${raw.reviewed}T00:00:00Z`);
    if (!Number.isFinite(+reviewed) || reviewed.toISOString().slice(0, 10) !== raw.reviewed) {
      issues.push({ path: '/reviewed', message: 'Expected a calendar date (YYYY-MM-DD)' });
    }
    const catalog = syncedModels ? buildModelCatalog(raw.routes, catalogModelsOf({ models: raw.models, syncedModels })) : null;
    for (const [routeName, spec] of Object.entries(raw.routes ?? {})) {
      for (const [i, fb] of (spec?.fallbacks ?? []).entries()) {
        const at = `/routes/${routeName}/fallbacks/${i}`;
        if (!fb.model && !fb.command) {
          issues.push({ path: at, message: 'Specify model or command' });
        } else if (fb.model && !fb.command && catalog && !findCatalogEntries(catalog, fb.model, fb.harness ?? null).length) {
          const available = [...new Set(Object.values(catalog).map(def => def.id))].sort().join(', ');
          issues.push({ path: `${at}/model`, message: `Unknown model ${fb.model}; available models: ${available || '(none)'}` });
        }
      }
    }
  }
  if (issues.length) throw new CliError('Invalid route table', issues);
  return raw;
}

// Models each harness's own settings name (Pi `enabledModels`, Claude Code `settings.json`). They join the
// catalog on every load and are never written to `_routes.json`; unreadable settings contribute nothing.
export async function loadSyncedModels() {
  const piDir = process.env.PI_CODING_AGENT_DIR?.trim() || join(homedir(), '.pi', 'agent');
  const claudeDir = process.env.CLAUDE_CONFIG_DIR?.trim() || join(homedir(), '.claude');
  const [pi, piModelsStore, piModels, claude] = await Promise.all([
    readJson(join(piDir, 'settings.json'), true).catch(() => null),
    readJson(join(piDir, 'models-store.json'), true).catch(() => null),
    readJson(join(piDir, 'models.json'), true).catch(() => null),
    readJson(join(claudeDir, 'settings.json'), true).catch(() => null),
  ]);
  return syncedModelsFrom({ pi, claude, piModelsStore, piModels });
}

/** `_routes.json` as stored, for display and editing. */
export async function readRouteTable(path = routesPath()) {
  const bytes = await readBytes(path, true);
  if (bytes === undefined) return { reviewed: null, models: null, routes: {}, routesSha: null };
  const { reviewed, models, routes } = checkedRoutes(parseJson(bytes, path));
  return { reviewed, models: models ?? null, routes, routesSha: sha256(bytes) };
}

/** Route table as launched: synced models attached and Pi commands bound to Pi's scope (`bindPiRoutes`). */
export async function loadRoutes(path = routesPath()) {
  const [table, syncedModels] = await Promise.all([readRouteTable(path), loadSyncedModels()]);
  return { ...table, syncedModels, routes: bindPiRoutes(table.routes, syncedModels) };
}

/** Routes and full catalog input for model resolution; an unreadable route table resolves to none. */
export async function loadRouteCatalog() {
  const doc = await loadRoutes().catch(() => ({ routes: {}, models: null }));
  return { routes: doc.routes, models: catalogModelsOf(doc) };
}

export function resolveRoutes(preset, routes) {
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

export async function getPreset(id, projectRoot, useOverlay = true, tolerateBroken = false) {
  const global = await readGlobalPreset(id);
  const { state, dir, summary, docs, error, cause, exists, mergedPreset, version, baseVersion, outdated } =
    await readOverlay(id, useOverlay ? projectRoot : null, global.globalPreset);
  if (cause && !tolerateBroken) throw cause;
  return { ...global, overlayDir: dir, hasOverlay: exists, overlay: { state, dir, summary, docs, error, version, baseVersion, outdated },
    preset: applyDefaults(PRESET_JSON_SCHEMA, mergedPreset ?? global.globalPreset) };
}

export function listError(id, path, error) {
  return { id, path, message: [messageOf(error), ...(error.issues ?? []).map(({ path, message }) => `${path}: ${message}`)].join('; ') };
}

export async function presetViews(projectRoot, routes, useOverlay = true) {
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
export async function readSnapshot(path) {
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

export async function jsonFiles(dir, optional = true) {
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
export async function updateProject(id, root, options) {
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

export async function showOverlay(id, root) {
  const global = await readGlobalPreset(id);
  const { cause, exists, ...overlay } = await readOverlay(id, root, global.globalPreset);
  return { id, projectRoot: root, ...global, ...overlay };
}

export async function saveOverlay(id, root, raw, options) {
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

export async function removeOverlay(id, root, options) {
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

export function checkedMachine(raw, message = 'Invalid machine config') {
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

export async function saveMachineConfig(raw, { expectedSha } = {}) {
  const config = checkedMachine(raw);
  const path = getMachineConfigPath();
  const data = pretty(config);
  await atomicWrite(path, data, { replace: true, expectedSha });
  machineConfigCache = { path, config };
  return { path, sha: sha256(data), config };
}

export function loadMachineConfigSync() {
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

const PATH_SENTINEL = '__HJ_TEAM_PATH__';

const loginShellPathCache = new Map();

export function resolveUserShell(machine = loadMachineConfigSync()) {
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
  if (process.env.HJ_TEAM_NO_LOGIN_SHELL === '1' || process.platform === 'win32') return [];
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
    throw new CliError(`Configured executable for ${executable} not found: ${configured} (run \`hj-team machine detect --write\` or update ${getMachineConfigPath()})`);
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

export function resolveExecutable(executable, cwd, options) {
  return resolveExecutableWithSource(executable, cwd, options).resolved;
}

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

export async function inspectMachine({ detect = false, write = false } = {}) {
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
