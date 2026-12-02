#!/usr/bin/env node
import { execFile, execFileSync, spawn } from 'node:child_process';
import { createHash, randomBytes, randomInt } from 'node:crypto';
import { accessSync, constants, createReadStream, readFileSync, realpathSync, statSync } from 'node:fs';
import { appendFile, cp, link, lstat, mkdir, open, readFile, readdir, readlink, realpath, rename, rm, rmdir, stat, unlink, writeFile } from 'node:fs/promises';
import { createServer as createNetServer } from 'node:net';
import { homedir, tmpdir, userInfo } from 'node:os';
import { basename, delimiter, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual, promisify } from 'node:util';
import { inFolder, scanServers } from './servers.mjs';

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
const builtinsDir = fileURLToPath(new URL('../../../presets/', import.meta.url));
const qaSkills = new Set(['ego-browser', 'ego-recorder', 'input-replay']);
const kinds = new Set(['handoff', 'result', 'review', 'blocked', 'ask', 'ready']);
const sliceIdPattern = /^S[1-9]\d*$/;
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
    preview: {
      type: 'object', additionalProperties: false,
      properties: {
        url: { ...string, pattern: '^https?://[^\\s]+$' },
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
          skills: strings, tools: strings, owns: strings, checkpoints: strings,
          after: { ...strings, items: { type: 'string', pattern: roleId }, $comment: 'Same-preset role IDs whose slices this role receives.' },
          talksTo: { ...strings, items: { type: 'string', pattern: roleId }, $comment: 'Each ID must refer to another role in the same preset.' },
          instructions: string,
        },
      },
    },
  },
};

const ROUTES_SCHEMA = {
  type: 'object', additionalProperties: false, required: ['schemaVersion', 'reviewed', 'routes'],
  properties: {
    schemaVersion: { type: 'integer', const: 1 },
    reviewed: { ...string, pattern: '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' },
    routes: {
      type: 'object', propertyNames: { type: 'string', pattern: presetId },
      additionalProperties: {
        type: 'object', additionalProperties: false, required: ['command'],
        properties: { command, why: { type: 'string' } },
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
// `baseVersion` records the global preset version it was last synced with (init-project/update-project).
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
    } else if (value === null && ['description', 'po', 'preview', 'servers'].includes(key)) {
      delete merged[key];
    } else if (key === 'name' || key === 'description' || key === 'po') {
      merged[key] = value;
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
  const patch = fieldDiff(global, target, ['name', 'description', 'po', 'preview']);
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

function checkedRoutes(raw) {
  const issues = [];
  validateShape(ROUTES_SCHEMA, raw, '', issues);
  if (!issues.length) {
    const reviewed = new Date(`${raw.reviewed}T00:00:00Z`);
    if (!Number.isFinite(+reviewed) || reviewed.toISOString().slice(0, 10) !== raw.reviewed) {
      issues.push({ path: '/reviewed', message: 'Expected a calendar date (YYYY-MM-DD)' });
    }
  }
  if (issues.length) throw new CliError('Invalid route table', issues);
  return raw;
}

async function loadRoutes(path = routesPath()) {
  const bytes = await readBytes(path, true);
  if (bytes === undefined) return { reviewed: null, routes: {}, routesSha: null };
  const { reviewed, routes } = checkedRoutes(parseJson(bytes, path));
  return { reviewed, routes, routesSha: sha256(bytes) };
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
  // A broken preset.json has no readable version; it needs a repair, not an update.
  info.outdated = (info.state === 'docs' || info.state === 'config') && info.baseVersion !== globalVersionOf(globalPreset);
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
  if (Array.isArray(raw?.roles)) {
    const authored = [];
    for (const role of raw.roles) {
      if (!isObject(role)) { authored.push(role); continue; }
      const { route, routeError, adhoc, ...fields } = role;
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

function qaTemplate() {
  return [
    '## Base URLs & Dev Server',
    'List each environment, its base URL, the dev-server command and working directory. Discover live run URLs with `hc-team servers --run <runId>` before testing; do not wait for a handoff.',
    '## Login & Test Accounts',
    'Link to approved test-account instructions and describe the login flow. Record pointers only; never write credentials, tokens or cookies here.',
    '## Key User Journeys',
    'List the starting route, prerequisites, steps, and expected result for each critical flow.',
    '## `ego-rec` Recordings Inventory',
    'List each recording name or path, which journey it covers, and its prerequisites and gaps.',
    '## `input-replay` Gesture Targets & Viewports',
    'For each target, record a route and stable selector, the wheel/swipe/tap gesture, CSS viewport or device, and expected scroll or snap result. Include carousels and horizontal scrollers where relevant.',
    '## Known Flaky Areas',
    'Record unstable paths, environmental conditions, and how to recognize and report a flake.',
  ].join('\n\n');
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

// Starter docs for the roles a project launches; preset.json is written by its callers.
function overlayDocTemplates(preset) {
  return [
    ['shared.md', `# ${preset.name} — shared project context\n\nLink to project conventions, required checks, and shared context.\n`],
    ...preset.roles.map(role => [`roles/${role.id}.md`, `# ${role.title}\n\n${
      role.id.includes('qa') || (role.skills ?? []).some(skill => qaSkills.has(skill))
        ? qaTemplate()
        : '## Verified Commands & Process\nRecord exact working CLI commands, scripts, flags, and known gotchas so future runs execute without trial-and-error.\n\n## Ownership & Checkpoints\nAdd ownership boundaries, checkpoints, and relevant project links.'}\n`]),
    ['tools/README.md', '# Project-local helpers\n\nDocument the purpose and invocation of any executable helper scripts placed here.\n'],
  ];
}

// Create each missing file; never overwrite an existing one.
async function writeNewFiles(dir, files) {
  const created = [], skipped = [];
  for (const [name, content] of files) {
    const path = join(dir, name);
    await mkdir(dirname(path), { recursive: true });
    try {
      await writeFile(path, content, { flag: 'wx', mode: 0o644 });
      created.push(name);
    } catch (error) {
      if (error.code !== 'EEXIST') throw error;
      skipped.push(name);
    }
  }
  return { created, skipped };
}

async function initProject(id, root) {
  assertPresetId(id);
  const dir = overlayPath(root, id);
  await assertProjectPaths(root, [join(root, 'docs'), dirname(dir), dir, join(dir, 'roles'), join(dir, 'tools')]);
  const { preset, overlayDir, globalVersion } = await getPreset(id, root);
  const { created, skipped } = await writeNewFiles(overlayDir, [
    ['preset.json', pretty({ version: 1, baseVersion: globalVersion })],
    ...overlayDocTemplates(preset),
  ]);
  return { overlayDir, created, skipped };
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

// Sync a project override to the current global preset version. The override's own content is kept; only
// missing starter docs are added, and stale rows are removed only with --prune.
async function updateProject(id, root, options) {
  assertPresetId(id);
  const dir = overlayPath(root, id);
  const { globalPreset, globalVersion } = await readGlobalPreset(id);
  await assertProjectPaths(root, [join(root, 'docs'), dirname(dir), dir, join(dir, 'roles'), join(dir, 'tools')]);
  if (!await statFile(dir)) throw new CliError(`No project override for ${id}; run hc-team init-project ${id} first`);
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
  let merged = globalPreset;
  try { merged = mergePresetOverlay(globalPreset, kept); } catch { /* Fall back to global roles for starter docs. */ }
  const missing = [];
  for (const file of overlayDocTemplates(merged)) if (!await statFile(join(dir, file[0]))) missing.push(file);
  const known = new Set([...globalPreset.roles, ...(Array.isArray(kept.roles) ? kept.roles : [])].map(row => row?.id));
  const orphanDocs = (await readdir(join(dir, 'roles')).catch(() => []))
    .filter(name => name.endsWith('.md') && !known.has(name.slice(0, -3))).sort().map(name => `roles/${name}`);
  const prune = Boolean(options.prune) && staleCount > 0;
  const rebased = previousBaseVersion !== globalVersion;
  const changed = bytes === undefined || previousVersion === null || rebased || missing.length > 0 || prune;
  // The override counts revisions within its base (shown as v<base>.<version>), so catching up restarts it at 1.
  const version = !changed ? previousVersion : rebased ? 1 : (previousVersion ?? 0) + 1;
  const dryRun = Boolean(options['dry-run']);
  let created = missing.map(([name]) => name);
  if (changed && !dryRun) {
    ({ created } = await writeNewFiles(dir, missing));
    const data = pretty({ version, baseVersion: globalVersion, ...(prune ? kept : body) });
    const written = await atomicWrite(configPath, data, bytes === undefined ? { mode: 0o644 }
      : { replace: true, expectedSha: sha256(bytes), mode: 0o644 });
    if (!written) throw new CliError(`Conflict: ${configPath} was created concurrently; run update-project again`);
  }
  return { id, projectRoot: root, overlayDir: dir, dryRun, changed, globalVersion, previousBaseVersion, baseVersion: globalVersion,
    previousVersion, version, created, stale, pruned: prune && !dryRun, orphanDocs };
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

async function listTerminals(runId, { includeFinished = false } = {}) {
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

async function readTerminalTail(address) {
  try {
    const screen = await hc(['read', address], { timeout: 2000 });
    const meaningful = screen.split(/\r?\n/)
      .map(line => line.trim())
      .filter(line => line && !/^[─━═\-_=│┃┌┐└┘├┤┬┴┼\s]+$/.test(line))
      .slice(-12)
      .slice(-3);
    const joined = oneLine(meaningful.join(' | '));
    return joined.length > 240 ? `...${joined.slice(-237)}` : joined;
  } catch { return ''; }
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

async function writeBrief(role, plan, snapshot, overlayDir, task, parent = null, { projectRoot = plan.cwd, roleServers = [], preset = null } = {}) {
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
  const contextFiles = [
    ...(hasUserTools ? [`${userToolsFile} (global verified CLI/script playbook)`] : []),
    join(overlayDir, 'shared.md'),
    join(overlayDir, 'roles', `${role.templateId ?? role.id}.md`),
    ...(sourceOverlayDir ? [
      join(sourceOverlayDir, 'shared.md'),
      join(sourceOverlayDir, 'roles', `${role.sourceRole ?? role.id}.md`),
    ] : []),
    join(overlayDir, 'tools/README.md'),
    ...overlayScripts.map(file => `${file} (project helper script)`),
  ];
  const serverLines = roleServers.map(srv => {
    const urlPart = srv.urls?.length ? srv.urls.join(', ') : (srv.port ? `http://127.0.0.1:${srv.port}` : '(discover via hc-team servers)');
    const portPart = srv.port ? `PORT=${srv.port}, ` : '';
    return `${srv.id}: ${urlPart} (${portPart}cwd=${srv.cwd})`;
  });
  const workspaceMeta = plan.worktree
    ? `Worktree: ${plan.cwd}\nMain checkout: ${projectRoot}\n`
    : `Project: ${plan.cwd}\n`;
  const lifecycleLine = parent
    ? `Resident teammate for run ${runId}: stay alive and ready for follow-up tasks until the team is disbanded (\`hc-team stop ${runId}\`) or parent (${parent}) closes. After reporting a completed task via \`hc-team send\`, do not exit or close this session—wait for the next instruction.`
    : `Resident teammate for run ${runId}: stay alive and ready for follow-up tasks until the team is disbanded (\`hc-team stop ${runId}\`). After reporting a completed task via \`hc-team send\`, do not exit or close this session—wait for the next instruction.`;
  const sliceWorkflow = !role.verify
    ? [
      '\n## Async slice workflow',
      `- Each \`[parent/handoff S<n>]\` message is one small, independently verifiable slice with an \`accept:\` check${role.after?.length ? ' (and an `input:` artifact/diff when continuing from an upstream stage)' : ''}.`,
      ...(role.readOnly
        ? [
          `- Write your structured artifact (plan, analysis, spec) to the \`out:\` path in the handoff (outside the project checkout; do not edit project files), then run \`hc-team ready S<n> "<concise summary>" --artifact <path> --next-accept "<downstream check>" --run ${runId}\`.`,
        ]
        : [
          `- Finish only that slice, verify it passes your checks, then run \`hc-team ready S<n> "<route & how to verify>" --run ${runId}\` (add \`--no-preview\` for non-UI slices, \`--artifact <path>\` for non-code outputs, \`--next-accept "<check>"\` if a downstream role takes over after you, or \`-- <pathspec>...\` if another writer shares the checkout).`,
        ]),
      `- Do NOT report to parent first or manually relay outputs to downstream reviewers or takers. \`hc-team ready\` snapshots your diff/artifact, fans out automatically, and prints your next queued slice to stdout.`,
      `- Start the next slice printed by \`hc-team ready\` immediately without waiting for review verdicts.`,
      `- If a reviewer sends \`[review S<n> fail ← <role>]\`, finish your current atomic step, fix the failure, and re-run \`hc-team ready S<n> "<what changed>" --run ${runId}\`.`,
    ].join('\n') + '\n'
    : [
      '\n## Async verification workflow',
      `- When you receive \`[S<n> r<k> ← <author>]\`, verify ONLY that slice using its \`accept:\` check, \`preview:\` URL, \`diff:\` file, and/or \`artifact:\` snapshot.`,
      `- Reply immediately per slice via \`hc-team send <author> "<concise verdict + evidence>" --run ${runId} --slice S<n> --verdict pass|fail\`.`,
      `- Never batch multiple slices into one report; report a blocking failure immediately without waiting for remaining checks.`,
      `- Do NOT send a duplicate verdict to parent — the CLI settles and hands off downstream automatically once all live reviewers finish.`,
    ].join('\n') + '\n';
  const pairLines = [];
  const tplId = role.templateId ?? role.id;
  const anchorId = pairAnchorOf(role);
  if (anchorId) {
    const partnerInst = pairedInstanceId(anchorId, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: ${role.verify ? `review ONLY \`${partnerInst}\`'s slices; ignore other instances.` : `take over ONLY \`${partnerInst}\`'s slices.`}`);
  }
  const bundle = pairBundleOf(role);
  if (bundle) {
    const peers = (preset?.roles ?? [])
      .filter(r => r.id !== tplId && pairBundleOf(r) === bundle)
      .map(r => `\`${pairedInstanceId(r.id, tplId, role.id)}\``);
    if (peers.length) {
      pairLines.push(`Peer 1:1 bundle \`${bundle}\`: co-scaled with ${peers.join(', ')} (same ordinal; \`hc-team send\` to these peers is paired without warning).`);
    }
  }
  for (const child of (preset?.roles ?? []).filter(r => pairAnchorOf(r) === tplId)) {
    const partnerInst = pairedInstanceId(child.id, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: your \`hc-team ready\` routes ONLY to \`${partnerInst}\` (and \`hc-team send ${partnerInst}\` is paired without warning).`);
  }
  const pairSection = pairLines.length ? `\n## 1:1 Pair\n${pairLines.map(l => `- ${l}`).join('\n')}\n` : '';
  const brief = `# ${role.title} (${role.id})\n\nRun: ${runId}\n${workspaceMeta}Preset snapshot: ${snapshot}\n`
    + `\n## Task\n${taskSection}\n\n## Role instructions\n${role.instructions}\n`
    + `\n## Mode\n${role.readOnly ? 'Read-only: inspect and report; do not edit project files.' : 'Make changes only within the task and assigned scope.'}\n`
    + `\n## Lifecycle\n${lifecycleLine}\n`
    + pairSection
    + sliceWorkflow
    + list('Dedicated server(s) for this role', serverLines)
    + list('Preferred tools & scripts (use first)', role.tools ?? [])
    + list('Skills (read SKILL.md before ad-hoc commands)', resolvedSkills)
    + list('Ownership', role.owns)
    + list('Talks to', role.talksTo) + list('Checkpoints', role.checkpoints)
    + `\n## Project context & playbooks (read before probing commands)\n${contextFiles.map(file => `- ${file}`).join('\n')}\n`
    + `\n## Process discipline\n- Before guessing CLI flags or writing ad-hoc scripts, check the listed SKILL.md files, playbooks, project overlay files, and any project memory available in your harness (e.g., Hindsight).\n`
    + `- If you hit a non-obvious tool gotcha or find a faster verified command, include it briefly in your \`hc-team send --kind result\` summary so future runs skip trial-and-error.\n`
    + `\n## Coordination\nMessages prefixed with \`[parent/...]\` are task directives from your PO; for non-slice blockers or decisions, report via \`hc-team send parent "<summary>" --run ${runId} --kind <blocked|ask|result>\`.\n`
    + `Use \`hc-team send <role|parent> "<summary>" --run ${runId} --kind <handoff|result|review|blocked|ask>\`.\n`
    + `Use \`hc-team servers --run ${runId}\` to discover server URLs.\n`;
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

export function deriveSlices(events = []) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event.slice !== 'string' || !sliceIdPattern.test(event.slice)) continue;
    const id = event.slice;
    let slice = map.get(id);
    if (event.kind === 'handoff' && event.from === 'parent') {
      if (!slice) {
        slice = {
          id,
          owner: event.to,
          summary: event.summary ?? '',
          accept: event.accept ?? '',
          upstream: event.upstream ?? null,
          input: event.input ?? null,
          auto: Boolean(event.auto),
          state: event.queued ? 'queued' : 'active',
          phase: event.queued ? 'queued' : 'active',
          round: 0,
          roundsSincePo: 0,
          closed: false,
          blocked: false,
          blockedReason: null,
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
        slice.state = 'active';
        if (event.tree) slice.baseTree = event.tree;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      } else {
        // Explicit PO guidance on an existing slice resets the round cap and clears blocked state.
        if (!event.auto) {
          slice.roundsSincePo = 0;
          slice.blocked = false;
          slice.blockedReason = null;
        }
        if (event.accept) slice.accept = event.accept;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (event.from === 'parent' && !event.auto && slice) {
      slice.roundsSincePo = 0;
      slice.blocked = false;
      slice.blockedReason = null;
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
          blocked: false,
          blockedReason: null,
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
      }
      if (event.tree) slice.headTree = event.tree;
      if (event.url !== undefined) slice.url = event.url;
      if (event.diff) slice.diff = event.diff;
      if (event.artifact) slice.artifact = event.artifact;
      if (event.nextAccept) slice.nextAccept = event.nextAccept;
      if (event.stat) slice.stat = event.stat;
      if (event.handedOff) {
        slice.handedOff = true;
        slice.closed = true;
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
    if (event.verdict && verdictValues.has(event.verdict) && slice) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      if (r === slice.round) {
        slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? '', ts: event.ts ?? null, round: r };
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (event.settled === true && slice) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      slice.settledRound = Math.max(slice.settledRound, r);
      if (slice.settledRound >= slice.round && slice.round > 0) {
        slice.state = 'settled';
        const vals = Object.values(event.verdicts ?? {});
        if (vals.length > 0 && vals.every(v => v === 'pass')) slice.closed = true;
      }
      slice.updatedAt = event.ts ?? slice.updatedAt;
    }
  }
  for (const s of map.values()) {
    const verdictList = Object.values(s.verdicts);
    const anyFail = verdictList.some(v => v.verdict === 'fail');
    if (s.blocked) s.phase = 'needs-human';
    else if (s.closed || s.handedOff) s.phase = 'done';
    else if (s.state === 'settled') s.phase = anyFail ? 'fixing' : 'done';
    else if (s.state === 'ready') {
      if (anyFail) s.phase = 'fixing';
      else if (s.verifiers.length > 0) s.phase = 'reviewing';
      else s.phase = 'needs-human';
    } else if (s.state === 'active') s.phase = 'active';
    else s.phase = 'queued';
  }
  return [...map.values()];
}

export function formatSliceLine(slice) {
  if (slice.state === 'queued') return `${slice.id} queued (${slice.owner})`;
  if (slice.state === 'active') return `${slice.id} active (${slice.owner})`;
  const checks = slice.verifiers.map(roleId => {
    const v = slice.verdicts?.[roleId]?.verdict;
    return `${roleId} ${v === 'pass' ? '✓' : v === 'fail' ? '✗' : '…'}`;
  });
  const parts = [
    `${slice.id} r${slice.round} ${slice.state}`,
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

async function isGitCheckout(cwd) {
  try {
    await exec('git', ['rev-parse', '--git-dir'], { cwd, timeout: 5000 });
    return true;
  } catch {
    return false;
  }
}

async function captureTreeSnapshot(cwd) {
  if (await isGitCheckout(cwd)) {
    const tmpIndex = join(tmpdir(), `hc-team-idx-${process.pid}-${randomBytes(6).toString('hex')}`);
    const env = { ...process.env, GIT_INDEX_FILE: tmpIndex };
    try {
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

async function computeTreeDiff(cwd, baseTree, headTree, pathspecs = []) {
  const cleanSpecs = pathspecs.filter(Boolean);
  if (headTree?.startsWith('git:')) {
    const headRef = headTree.slice(4);
    let baseRef = baseTree?.startsWith('git:') ? baseTree.slice(4) : null;
    if (!baseRef) {
      baseRef = await exec('git', ['rev-parse', '--verify', 'HEAD'], { cwd, timeout: 5000 })
        .then(r => r.stdout.trim())
        .catch(() => EMPTY_GIT_TREE);
    }
    const tail = cleanSpecs.length ? ['--', ...cleanSpecs] : [];
    const [diffRes, statRes] = await Promise.all([
      exec('git', ['diff', '--binary', baseRef, headRef, ...tail], { cwd, timeout: 15000, maxBuffer: 16 * 1024 * 1024 }),
      exec('git', ['diff', '--numstat', baseRef, headRef, ...tail], { cwd, timeout: 15000, maxBuffer: 4 * 1024 * 1024 }),
    ]);
    return { diffText: diffRes.stdout, stat: parseDiffNumstat(statRes.stdout) };
  }
  if (headTree?.startsWith('jj:')) {
    const headRef = headTree.slice(3);
    const baseRef = baseTree?.startsWith('jj:') ? baseTree.slice(3) : '@-';
    const { stdout } = await exec('jj', ['--no-pager', 'diff', '--git', '--from', baseRef, '--to', headRef, ...cleanSpecs], {
      cwd, timeout: 15000, maxBuffer: 16 * 1024 * 1024,
    });
    return { diffText: stdout, stat: parseGitPatchStat(stdout) };
  }
  return { diffText: '', stat: { files: 0, insertions: 0, deletions: 0, summary: '0 files, +0/-0', large: false } };
}

async function resolvePreviewUrl({ urlOption, noPreview, preset, runId, from, ownerCwd, projectRoot, terminals }) {
  if (noPreview) return null;
  if (urlOption !== undefined) {
    if (!/^https?:\/\/[^\s]+$/.test(urlOption)) throw new CliError(`Invalid --url value: ${urlOption}`);
    return urlOption;
  }
  if (preset.preview?.url) return preset.preview.url;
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

function buildPoNextHint({ runId, presetId, writers = [], verifiers = [], head = null }) {
  const writer = writers[0] ?? '<role>';
  const verifyPart = verifiers.length
    ? `Do NOT relay to ${verifiers.join(', ')}: \`hc-team ready\` fans out diff+URL automatically.`
    : `Add verify roles or inspect \`hc-team status ${runId}\`.`;
  const startPart = head
    ? `send new work to ${head} first (\`hc-team send ${head} "<request>" --accept "<what the analysis must settle>" --run ${runId}\`), then split its result into small slices with \`hc-team send ${writer} "<small goal>" --accept "<observable check>" --upstream S<n> --run ${runId}\``
    : `split into small slices with \`hc-team send ${writer} "<small goal>" --accept "<observable check>" --run ${runId}\``;
  return `Next (run #${runId}): ${startPart}. ${verifyPart}`;
}

// PO rule for the run's live report roles; empty when none is live, so a run without a reporter
// says nothing about reports.
function reportRule(reporters, runId) {
  if (!reporters.length) return '';
  const r = reporters[0];
  return `Reports go to ${reporters.join(', ')} without asking: every slice that leaves the pipeline (all reviewers pass with no downstream role, or a writer nobody reviews readies) is handed to ${r} as a report slice, which updates this run's one report artifact and readies its link to you; put that link in your user update. When the user asks to understand a decision, a data flow, or finished work, or wants screenshots, send it to ${r} with \`hc-team send ${r} "<what the reader must understand>" --accept "<the reader can ...>" --run ${runId}\` instead of writing it yourself.`;
}

// The role the PO's slice examples name: a live writer outside the analysis stage, or, in an
// all-read-only pipeline (research, planning), its first work role.
function sliceExampleRole(wf, activeRoles) {
  const stage = new Set(wf.intake.flatMap(wf.instancesOf));
  const byId = new Map(activeRoles.map(r => [r.id, r]));
  const work = [...wf.entryInstances, ...byId.keys()]
    .filter(id => byId.has(id) && !stage.has(id) && !byId.get(id).verify && !isReportRole(byId.get(id)));
  return work.find(id => !byId.get(id).readOnly) ?? work[0] ?? null;
}

async function writePoGuide(runDir, { runId, preset, activeRoles, verifyRoles, servers, otherPresetRoles = [] }) {
  const reporters = activeRoles.filter(isReportRole).map(r => r.id);
  const verifiers = verifyRoles.map(r => r.id);
  const wf = runWorkflow(preset, new Set(activeRoles.map(r => r.id)));
  const writerExample = sliceExampleRole(wf, activeRoles) ?? 'dev';
  const otherRoleLines = otherPresetRoles.map(r => {
    const tags = [r.verify ? 'verify' : null, r.readOnly ? 'read-only' : 'writable', ...(r.skills?.length ? [r.skills.join('/')] : [])].filter(Boolean).join(' · ');
    const idFlag = r.idConflict ? ` --id ${r.presetId}-${r.id}` : '';
    return `- \`${r.ref}\`: ${r.title}${tags ? ` (${tags})` : ''} → \`hc-team spawn --run ${runId} --from ${r.ref}${idFlag} --json\``;
  });
  const flowLines = workflowLines(wf);
  const startRule = intakeRule(wf, runId, writerExample);
  const lines = [
    `# PO Dispatch Guide · ${preset.name} (${preset.id}) · run #${runId}`,
    '',
    ...(flowLines.length ? ['## Default Workflow', 'Every active role has a stage here; use each one without being asked.', ...flowLines, ''] : []),
    ...(preset.po ? ['## Preset PO protocol', preset.po, ''] : []),
    '## Rules',
    startRule
      ? `1. **New work goes through the workflow**: ${startRule} Keep direct PO work narrow (scope/priority decisions, splitting, clarifying questions, user updates, final judgment).`
      : `1. **Default to small, verifiable slices**: break user requests into small vertical slices and dispatch immediately via \`hc-team send ${writerExample} "<slice goal>" --accept "<observable check>" --run ${runId}\`. Keep direct PO work narrow (scope/priority decisions, splitting, clarifying questions, user updates, final judgment).`,
    `2. **Queue slices ahead**: send S1 and S2 back-to-back to \`${writerExample}\`; S2 queues automatically and starts immediately when \`${writerExample}\` calls \`hc-team ready S1\`, overlapping S2 implementation with S1 verification.`,
    `3. **Never relay between writers and verifiers**: when a writer runs \`hc-team ready S<n> "<how to verify>" --run ${runId}\`, the CLI captures the slice diff, resolves the live preview URL, fans out in parallel to all live verify roles (${verifiers.join(', ') || 'none live'}), notifies you on \`ready\`, and notifies you again on \`settled\`.`,
    `4. **Keep roles resident & import cross-preset roles when needed**: do not \`hc kill\` / \`hc rm\` roles between tasks. Add unlaunched roles from this preset with \`hc-team launch ${preset.id} --run ${runId} --roles <role> --task "<task>" --json\`. If a task needs a role outside this preset, **first import a matching role from another preset** via \`hc-team spawn --run ${runId} --from <preset>.<role> [--task "<task>"] --json\` (it keeps its skills, tools, \`verify\` flag, and joins the same async slice/ready workflow). Only create a raw ad-hoc specialist (\`--id <id> --agent <route> --task "<task>"\`) when no preset role fits.`,
    ...(reporters.length ? [`5. **Report flow**: ${reportRule(reporters, runId)}`] : []),
    '',
    '## Active Roles',
    ...(activeRoles.length ? activeRoles.map(r => `- \`${r.id}\` (${r.address}): ${formatRoleHint(r) || r.id}`) : ['- (none)']),
    ...(otherRoleLines.length ? ['', '## Roles from Other Presets (import via spawn --from)', ...otherRoleLines] : []),
    ...(servers.length ? ['', '## Servers', ...servers.map(s => `- \`${s.id}\`: ${s.urls.join(', ')}`)] : []),
    '',
    '## Commands',
    `- Dispatch slice: \`hc-team send ${writerExample} "<small goal>" --accept "<observable check>" --run ${runId}\``,
    `- Update existing slice: \`hc-team send ${writerExample} "<adjustment>" --slice S1 --run ${runId}\``,
    `- Import role from another preset: \`hc-team spawn --run ${runId} --from <preset>.<role> [--task "<task>"] --json\``,
    `- Browse all roles across all presets: \`hc-team roles\``,
    `- Check slice board & roster: \`hc-team status ${runId}\``,
    `- Discover live URLs: \`hc-team servers --run ${runId}\``,
    `- Disband team: \`hc-team stop ${runId}\``,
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

async function withFileLock(lockPath, fn, busyMessage = 'Operation is already in progress', { waitMs = 0 } = {}) {
  let lock;
  const deadline = waitMs > 0 ? Date.now() + waitMs : 0;
  try {
    while (true) {
      try {
        lock = await open(lockPath, 'wx', 0o600);
        break;
      } catch (error) {
        if (error.code !== 'EEXIST') throw error;
        if (!deadline || Date.now() >= deadline) throw new CliError(busyMessage);
        await delay(25);
      }
    }
    return await fn();
  } finally {
    if (lock) {
      try { await lock.close(); } finally {
        await unlink(lockPath).catch(error => { if (error.code !== 'ENOENT') throw error; });
      }
    }
  }
}

async function launchRolePlan(roleSpec, plan, { runId, presetId: id, preset = null, snapshot, projectRoot, parent, task, locksDir, roleServers = [], heldLock = null }) {
  if (plan.reason) {
    if (heldLock) {
      try { await heldLock.lock.close(); } finally {
        await unlink(heldLock.path).catch(error => { if (error.code !== 'ENOENT') throw error; });
      }
    }
    return;
  }
  const lockPath = heldLock?.path ?? join(locksDir, `${plan.id}.lock`);
  const runBody = async () => {
    const active = (await listTerminals(runId)).find(t => t.labels?.[roleLabel] === plan.id);
    if (active) {
      plan.address = active.address;
      throw new CliError('Role is already live; stop that terminal before replacing it');
    }
    await writeBrief(roleSpec, plan, snapshot, overlayPath(projectRoot, id), task, parent, { projectRoot, roleServers, preset });
    await spawnTerminal(plan, parent);
    await waitForRole(plan.address);
    await delay(800);
    const trimmedTask = oneLine(task);
    const kickoff = trimmedTask
      ? `Read ${plan.briefPath}. Task: ${trimmedTask}`
      : `Read ${plan.briefPath}. Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
    Object.assign(plan, await deliver(plan.address, kickoff));
    if (plan.sent && trimmedTask) {
      const labelSummary = [...trimmedTask.replaceAll('|', '/')].slice(0, 120).join('');
      await hc(['label', plan.address, `${taskLabel}=${parent ? 'parent' : 'operator'}|task|${labelSummary}`]).catch(() => {});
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
  let meta, preset;
  if (existing) {
    meta = await readJson(metaPath);
    if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
      || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
      throw new CliError(`Invalid metadata for run ${runId}`);
    }
    if (meta.presetId !== id) throw new CliError(`Run ${runId} belongs to preset ${meta.presetId}, not ${id}`);
    preset = await readSnapshot(snapshot);
  } else {
    const projectRoot = await getRoot(options.cwd);
    let parent = options['no-parent'] ? null : options.parent ?? null;
    const caller = process.env.HC_TERMINAL_ID;
    if (!options['no-parent'] && options.parent === undefined && isLocal(caller)) {
      if (isAgent((await listTerminals()).find(t => t.address === caller))) parent = caller;
    }
    meta = { runId, presetId: id, projectRoot, parent };
    const { preset: authored } = await getPreset(id, projectRoot);
    const { routes } = await loadRoutes();
    preset = resolveRoutes(authored, routes);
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
    const usedNames = new Set(prior.map(t => t.name).filter(Boolean));
    const context = { runId, id, projectRoot, parent, usedNames };
    const roles = selected.map(role => {
      const worktree = role.worktree ? join(runDir, 'worktrees', role.id) : null;
      return {
        ...planTerminal(role, roleLabel, context, { cwd: worktree ?? projectRoot, worktree, resolveCwd: projectRoot }),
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
    const result = { runId, presetId: id, projectRoot, parent, runDir, servers, roles };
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
        runId, presetId: id, preset, snapshot, projectRoot, parent, task, locksDir,
        roleServers: servers.filter(srv => srv.forRole === plan.id),
        heldLock,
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
      const parentMessage = [
        `[hc-team] ${existing ? 'Added roles to' : 'Launched'} ${preset.name} (${id}) · run #${runId}`,
        ...(flowLines.length ? [`Default workflow (every active role has a stage; use each without being asked): ${flowLines.join(' | ')}`] : []),
        ...(readyRoles.length ? ['Active resident roles:', ...readyRoles] : ['Active resident roles: (none)']),
        ...(scalable.length ? [
          `Scale-out available (1~N / 0~N): ${scalable.map(s => `${s.role}${s.pairedRoles?.length ? ` (+${s.pairedRoles.join('+')} 1:1)` : ''} (${s.live.length}/${MAX_ROLE_INSTANCES}, next ${s.nextPair ? s.nextPair.join(' + ') : s.next}) → \`${s.command}\``).join('; ')}`,
        ] : []),
        ...(available.length ? [
          'Available preset roles to add:',
          ...available.map(r => `- ${r.id}: ${formatRoleHint(r)}${r.busyElsewhere ? ' [QA busy in another run]' : ''}`),
        ] : []),
        ...(otherPresetCompact.length ? [
          `Roles in other presets (*=verify; import via \`hc-team spawn --run ${runId} --from <preset>.<role> --json\`, details in PO.md): ${otherPresetCompact.join(', ')}`,
        ] : []),
        ...(readyServers.length ? ['Servers:', ...readyServers] : []),
        ...(failedRoles.length ? ['Unavailable:', ...failedRoles] : []),
        `PO guide: ${poGuide}`,
        ...(preset.po ? [`Preset PO protocol: ${preset.po}`] : []),
        `PO dispatch protocol for run #${runId} (all team roles are resident until \`hc-team stop ${runId}\` or this parent session closes—Do NOT \`hc kill\` / \`hc rm\` them after finishing a task and do NOT spawn ad-hoc subagents for active/preset roles):`,
        startRule
          ? `1. ${startRule} You may queue S1, S2 back-to-back.`
          : `1. Default to small verifiable slices -> split user requests and dispatch via \`hc-team send ${writerExample} "<small goal>" --accept "<observable check>" --run ${runId}\` (you may queue S1, S2 back-to-back).`,
        `2. Never relay between writers and verifiers (${activeVerifiers.join(', ') || 'verify roles'}) -> writer's \`hc-team ready\` fans out diff+preview URL in parallel and notifies you on ready + settled.`,
        '3. PO-only work (scope/priority decisions, splitting, clarifying questions, final judgment, user updates) -> handle directly.',
        `4. Unlaunched role in this preset -> \`hc-team launch ${id} --run ${runId} --roles <role> --task "<task>" --json\`; suitable role in another preset -> \`hc-team spawn --run ${runId} --from <preset>.<role> [--task "<task>"] --json\` (see \`PO.md\` or \`hc-team roles\`); only if no preset role fits -> \`hc-team spawn --run ${runId} --id <id> --title "<title>" --agent <route> --task "<task>" --json\`.`,
        ...(activeReporters.length ? [`5. ${reportRule(activeReporters, runId)}`] : []),
        `Check live slice board & roster anytime with \`hc-team status ${runId}\` (or \`hc-team status\`).`,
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
      roles: roles.map(({ id, address, name, sent, started, reason, briefPath, worktree }) => ({
        id, address, name, sent, started, reason, briefPath,
        ...(worktree ? { worktree } : {}),
      })),
    };
  } finally {
    await releasePreLocks();
  }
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
  let updatedPreset = preset;
  await withFileLock(join(locksDir, 'snapshot.lock'), async () => {
    const latest = await readSnapshot(snapshot);
    const conflict = findRoleSpec(latest, id);
    if (conflict && !conflict.adhoc) {
      throw new CliError(`Role ${id} is defined in preset ${presetIdValue}; add it instead with: hc-team launch ${presetIdValue} --run ${runId} --roles ${id} --task "${oneLine(task)}" --json`);
    }
    const nextRoles = [...latest.roles.filter(r => r.id !== id), roleSpec];
    updatedPreset = { ...latest, roles: nextRoles };
    await atomicWrite(snapshot, pretty(updatedPreset), { replace: true });
  }, 'Snapshot update is already in progress', { waitMs: 5000 });
  await launchRolePlan(roleSpec, plan, { runId, presetId: presetIdValue, snapshot, projectRoot, parent, task, locksDir });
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
    const baseTree = activeForTaker || spec.readOnly ? null : await captureTreeSnapshot(takerCwd).catch(() => null);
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

async function send(to, summary, options) {
  if (!summary.trim()) throw new CliError('Summary must not be empty');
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
    await mkdir(locksDir, { recursive: true });
    let event, queuedBehind = null, upstreamInput = null;
    await withFileLock(eventsLock, async () => {
      const slices = deriveSlices(await readAllEvents(runId));
      const sliceId = nextSliceId(slices);
      if (upstreamOpt) {
        const up = slices.find(s => s.id === upstreamOpt);
        upstreamInput = up?.artifact ?? up?.diff ?? null;
      }
      const activeForTarget = slices.find(s => s.owner === to && s.state === 'active');
      const targetCwd = targetTerminal?.cwd || projectRoot;
      const baseTree = activeForTarget || targetRole.readOnly ? null : await captureTreeSnapshot(targetCwd).catch(() => null);
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceId, accept,
        ...(upstreamOpt ? { upstream: upstreamOpt } : {}),
        ...(upstreamInput ? { input: upstreamInput } : {}),
        ...(baseTree ? { tree: baseTree } : {}),
        ...(activeForTarget ? { queued: true } : {}),
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      queuedBehind = activeForTarget?.id ?? null;
      await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 });
    }, 'Run event log is busy', { waitMs: 5000 });
    const autoTargets = [...targetRoutes.reviewers, ...targetRoutes.liveTakers.map(t => t.spec.id)];
    const next = autoTargets.length
      ? `${queuedBehind ? `Queued ${event.slice} → ${to} (after ${queuedBehind}).` : `Sent ${event.slice} → ${to}.`} Do not relay: ${to}'s \`hc-team ready\` routes automatically to ${autoTargets.join(', ')}.`
      : `${queuedBehind ? `Queued ${event.slice} → ${to} (after ${queuedBehind}).` : `Sent ${event.slice} → ${to}.`} Check \`hc-team status ${runId}\`.`;
    const hint = workflowHint ? { workflowHint } : {};
    if (queuedBehind) {
      return { runId, ...event, address: target, sent: false, queued: true, queuedBehind, next, ...hint };
    }
    const text = buildSliceHandoffText({
      sliceId: event.slice,
      summary, accept: event.accept, runId, runDir,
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
    let missingTakersNotice = null;
    await withFileLock(eventsLock, async () => {
      const slices = deriveSlices(await readAllEvents(runId));
      const sliceObj = slices.find(s => s.id === sliceOpt);
      round = sliceObj?.round || 1;
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceOpt, round, verdict,
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      const toWrite = [event];
      const fanned = sliceObj?.verifiers ?? [];
      const liveFanned = fanned.filter(id => inRun.some(t => t.labels?.[roleLabel] === id));
      const verdicts = { ...(sliceObj?.verdicts ?? {}), [from]: { verdict, summary, ts: event.ts, round } };
      if (liveFanned.length > 0 && liveFanned.every(id => Object.hasOwn(verdicts, id)) && (sliceObj?.settledRound ?? 0) < round) {
        const anyFail = liveFanned.some(id => verdicts[id].verdict === 'fail');
        settledSummary = liveFanned.map(id => `${id} ${verdicts[id].verdict === 'pass' ? '✓' : '✗'}`).join(' · ');
        const settledEvent = {
          ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'result',
          slice: sliceOpt, round, settled: true, summary: settledSummary,
          verdicts: Object.fromEntries(liveFanned.map(id => [id, verdicts[id].verdict])),
        };
        toWrite.push(settledEvent);
        let handoffPart = '';
        if (!anyFail && sliceObj) {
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
        }
        const lineagePrefix = sliceObj?.upstream ? `${sliceObj.upstream}→${sliceOpt}` : sliceOpt;
        settledLine = `[${lineagePrefix} r${round} settled] ${settledSummary}${anyFail ? ' → author fixing; wait for next round.' : (handoffPart || ' → All checks passed.')}`;
      }
      await appendFile(join(runDir, 'events.jsonl'), toWrite.map(e => `${JSON.stringify(e)}\n`).join(''), { mode: 0o600 });
    }, 'Run event log is busy', { waitMs: 5000 });
    const artifactPart = event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`;
    const retryPart = verdict === 'fail' ? ` | Fix & re-ready: hc-team ready ${sliceOpt} "<what changed>" --run ${runId}` : '';
    const delivery = target
      ? await deliver(target, `[${kind} ${sliceOpt} ${verdict} ← ${from}] ${summary}${artifactPart}${retryPart}`)
      : { sent: false };
    if (createdChildren.length) {
      await deliverCreatedChildren(createdChildren, { runId, runDir });
    }
    let parentSettled = false;
    if (settledLine && runParent && isAgent(terminals.find(t => t.address === runParent))) {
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
      ...(settledSummary ? { settled: settledSummary, parentSettled } : {}),
      ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceOpt, queued: c.queued })) } : {}),
    };
  }

  const event = {
    ts: new Date().toISOString(), from, to, kind, summary,
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(options.accept?.trim() ? { accept: options.accept.trim() } : {}),
    ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
  };
  const tag = isParentSender
    ? (sliceOpt ? `[parent/${kind} ${sliceOpt}]` : `[parent/${kind}]`)
    : (sliceOpt ? `[${kind} ${sliceOpt}]` : `[${kind}]`);
  const delivery = target
    ? await deliver(target, `${tag} ${summary}${event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`}`)
    : { sent: false };
  await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 }).catch(error => {
    if (!target) throw error;
    process.stderr.write(`Warning: could not append event: ${oneLine(messageOf(error))}\n`);
  });
  const labelSummary = [...oneLine(summary).replaceAll('|', '/')].slice(0, 120).join('');
  if (!isParentSender && sender) {
    await hc(['label', sender.address, `${lastLabel}=${kind}|${to}|${labelSummary}`]);
  }
  if (target && to !== 'parent') {
    await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
  }
  const liveVerifiers = inRun.map(t => t.labels?.[roleLabel]).filter(id => id && findRoleSpec(preset, id)?.verify === true).sort();
  const next = isParentSender
    ? buildPoNextHint({ runId, presetId: preset.id, writers: inRun.map(t => t.labels?.[roleLabel]).filter(id => id && !findRoleSpec(preset, id)?.readOnly), verifiers: liveVerifiers, head: workflow.head })
    : undefined;
  return { runId, ...event, address: target ?? null, ...delivery, ...(next ? { next } : {}) };
}

async function ready(sliceId, summary, pathspecs, options) {
  if (!sliceIdPattern.test(sliceId)) throw new CliError(`Invalid slice ID: ${sliceId}; expected S1, S2, ...`);
  if (!summary.trim()) throw new CliError('Ready summary must not be empty');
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
  const verifierEntries = routes.reviewers
    .map(id => ({ id, address: liveByRole.get(id)?.address }))
    .filter(v => v.address);

  let round, accept, diffPath = null, artifactSnapshot = null, stat = null, headTree = null, nextSlice = null;
  let createdChildren = [];
  let reportChildren = [];
  let capBlockedLine = null;
  let deliveredToParent = false;
  const parentIsAgent = Boolean(runParent && isAgent(terminals.find(t => t.address === runParent)));
  await withFileLock(eventsLock, async () => {
    const events = await readAllEvents(runId);
    const slices = deriveSlices(events);
    const sliceObj = slices.find(s => s.id === sliceId);
    // R1: Closed slices cannot be re-readied.
    if (sliceObj?.closed) {
      throw new CliError(`${sliceId} is closed (already passed) — open a new slice instead`);
    }
    // R2: Round cap (3 rounds since last PO guidance).
    if ((sliceObj?.roundsSincePo ?? 0) >= ROUND_CAP) {
      const blockedEvent = {
        ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'blocked',
        slice: sliceId, reason: 'round-cap',
        summary: `${sliceId} reached ${ROUND_CAP}-round cap without passing; send guidance via hc-team send ${from} "<guidance>" --slice ${sliceId} --run ${runId}`,
      };
      await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(blockedEvent)}\n`, { mode: 0o600 });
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
      headTree = await captureTreeSnapshot(ownerCwd);
      const computed = await computeTreeDiff(ownerCwd, baseTree, headTree, pathspecs);
      stat = computed.stat;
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

    // Immediate downstream handoff only when there are NO live OR missing paired reviewers for this author.
    const immediateHandoff = verifierEntries.length === 0 && (routes.missingReviewers?.length ?? 0) === 0 && routes.liveTakers.length > 0;
    // No role in the preset reviews or continues this author (an advisor, a reporter), so the parent
    // agent that receives the result is its last stop. Left open, the slice would wait on a verdict
    // nobody can give and show as needing a human.
    deliveredToParent = parentIsAgent && !hasTakers && verifierEntries.length === 0
      && routes.missingReviewers.length === 0 && routes.absentReviewers.length === 0;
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
      ...(headTree ? { tree: headTree } : {}),
      ...(immediateHandoff || deliveredToParent ? { handedOff: true } : {}),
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
          ...(headTree ? { tree: headTree } : {}),
          verifiers: verifierEntries.map(v => v.id),
        },
      ]
      : [{ ...sharedFields, to: 'parent' }];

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

    const queuedNext = slices.find(s => s.owner === from && s.state === 'queued' && s.id !== sliceId);
    if (queuedNext) {
      nextSlice = { slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept };
      records.push({
        ts: new Date().toISOString(), from: 'parent', to: from, kind: 'handoff',
        slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept,
        ...(queuedNext.upstream ? { upstream: queuedNext.upstream } : {}),
        ...(queuedNext.input ? { input: queuedNext.input } : {}),
        ...(headTree ? { tree: headTree } : {}),
        dequeued: true,
      });
    }
    await appendFile(join(runDir, 'events.jsonl'), records.map(r => `${JSON.stringify(r)}\n`).join(''), { mode: 0o600 });
  }, 'Run event log is busy', { waitMs: 5000 });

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
  const fanoutText = `[${sliceId} r${round} ← ${from}] ${summary}${acceptPart} | preview: ${previewPart}${diffPart}${artifactPart} | Reply: hc-team send ${from} "<verdict + evidence>" --run ${runId} --slice ${sliceId} --verdict pass|fail`;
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
  if (parentIsAgent) {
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
    verifiers: verifierResults,
    ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(reportChildren.length ? { reportSlices: reportChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(deliveredToParent && nextStage ? { nextStage } : {}),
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

async function status(runId) {
  if (runId !== undefined) assertRunId(runId);
  const queried = await listTerminals(runId);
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
      parent: labels[parentLabel] ?? null, roles: [], availableRoles: [], otherPresetRoles: [], scalableRoles: [], servers: [], slices: [], events: [],
    });
    const info = { address: t.address, name: t.name, state: t.state, status: t.status ?? null };
    if (labels[roleLabel]) runs.get(id).roles.push({ id: labels[roleLabel], ...info, last: labels[lastLabel] ?? null });
    else if (labels[serverLabel]) runs.get(id).servers.push({ id: labels[serverLabel], ...info });
  }
  const snapshots = new Map();
  await Promise.all([...runs.values()].map(async run => {
    const [allEvents, preset] = await Promise.all([
      readAllEvents(run.runId),
      readSnapshot(join(runPath(run.runId), 'preset.json')).catch(() => null),
    ]);
    run.events = allEvents.slice(-20);
    run.slices = deriveSlices(allEvents);
    snapshots.set(run.runId, preset);
  }));
  const needsGlobalQaScan = runId !== undefined && [...runs.values()].some(run => {
    const preset = snapshots.get(run.runId);
    const liveIds = new Set(run.roles.map(r => r.id));
    return preset?.roles?.some(r => !r.adhoc && !isRoleLiveIn(r, liveIds) && isQaRole(r));
  });
  const allLive = needsGlobalQaScan ? await listTerminals() : queried;
  for (const run of runs.values()) {
    const preset = snapshots.get(run.runId);
    const liveIds = new Set(run.roles.map(r => r.id));
    for (const role of run.roles) {
      const spec = preset ? findRoleSpec(preset, role.id) : null;
      if (spec) {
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
    }
    run.availableRoles = computeAvailableRoles(preset, liveIds, allLive, run.runId);
    run.otherPresetRoles = await listAllPresetRoles({
      excludePresetId: run.presetId, currentPreset: preset, liveRoleIds: liveIds,
      allTerminals: allLive, projectRoot: run.projectRoot ?? '', runId: run.runId,
    });
    run.scalableRoles = computeScalableRoles(preset, liveIds, liveIds, run.runId);
    if (preset) {
      const wf = runWorkflow(preset, liveIds);
      run.workflow = { lines: workflowLines(wf).map(line => line.slice(2)), head: wf.head, intake: wf.intake, sliceRole: sliceExampleRole(wf, run.roles.map(r => ({ ...(findRoleSpec(preset, r.id) ?? {}), id: r.id }))) };
    }
  }
  return [...runs.values()];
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
      return { address };
    } catch (error) {
      return { address, reason: killError ?? messageOf(error) };
    }
  }));
  const stopped = rows.filter(row => !row.reason).map(row => row.address);
  const failed = rows.filter(row => row.reason);
  if (failed.length) throw new CliError(`Could not stop ${failed.map(row => row.address).join(', ')}; stopped ${stopped.join(', ') || 'none'}`,
    failed.map(row => ({ path: pointer('/terminals', row.address), message: row.reason })));
  await unlink(journal).catch(error => { if (error.code !== 'ENOENT') throw error; });
  return { runId, stopped };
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

const usage = `Usage: hc-team <schema|seed|preset|overlay|roles|routes|models|machine|init-project|update-project|launch|spawn|send|ready|status|stop|servers> [options]\n`
  + `Preset commands: list, get <id>, validate, save, delete <id>\n`
  + `Overlay: overlay show <id> | overlay save <id> (--json <text> | --file <path> | --stdin) [--merged] [--update --expected-sha <sha>] [--expected-global-sha <sha>] | overlay remove <id> [--config-only] [--yes [--expected-plan <sha>]] (all accept --cwd <dir>)\n`
  + `Project: init-project <id> | update-project <id> [--prune] [--dry-run] (both accept --cwd <dir>)\n`
  + `Roles: roles [--cwd <dir>] [--json]\n`
  + `Routes: routes [--json] | routes save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Models: models save (--text <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Machine: machine show [--json] | machine detect [--write] [--json] | machine save (--json <text> | --file <path> | --stdin) [--expected-sha <sha>]\n`
  + `Spawn: spawn [--run <runId>] (--from <preset>.<role> [--id <roleId>] [--task "<task>"] | --id <roleId> --agent <route> --task "<task>") [--title "<title>"] [--read-only] [--verify] [--owns <globs>] [--dry-run] [--json]\n`
  + `Send: send <role|parent> "<summary>" [--accept "<check>"] [--slice <S#>] [--verdict pass|fail] [--kind <kind>] [--artifact <path>] [--run <runId>] [--from <role|parent>]\n`
  + `Ready: ready <S#> "<route & how to verify>" [--url <url>] [--no-preview] [--run <runId>] [--from <role>] [-- <pathspec>...]\n`;

async function collectReferencedExecutables() {
  const names = new Set(['hc']);
  const { routes } = await loadRoutes().catch(() => ({ routes: {} }));
  for (const entry of Object.values(routes)) {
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
  if (!verb || ['-h', '--help'].includes(verb) || (['preset', 'machine', 'overlay'].includes(verb) && ['-h', '--help'].includes(sub))) {
    process.stdout.write(usage);
    return;
  }
  const hasSub = ['preset', 'machine', 'overlay'].includes(verb) || ((verb === 'routes' || verb === 'models') && sub === 'save');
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
    'preset delete': {}, 'init-project': { cwd: 'value' }, 'update-project': { cwd: 'value', prune: 'flag', 'dry-run': 'flag' },
    'overlay show': { cwd: 'value' },
    'overlay save': { ...inputSpec, cwd: 'value', merged: 'flag', update: 'flag', 'expected-sha': 'value', 'expected-global-sha': 'value' },
    'overlay remove': { cwd: 'value', 'config-only': 'flag', yes: 'flag', 'expected-plan': 'value' },
    roles: { cwd: 'value' },
    routes: {}, 'routes save': { ...inputSpec, 'expected-sha': 'value' },
    'models save': { ...inputSpec, text: 'value', 'expected-sha': 'value' },
    'machine show': {}, 'machine detect': { write: 'flag' }, 'machine save': { ...inputSpec, 'expected-sha': 'value' },
    launch: { cwd: 'value', parent: 'value', 'no-parent': 'flag', 'no-pair': 'flag', 'notify-parent': 'flag', roles: 'value', task: 'value', 'with-servers': 'flag', run: 'value', 'dry-run': 'flag' },
    spawn: { run: 'value', from: 'value', id: 'value', title: 'value', agent: 'value', task: 'value', 'read-only': 'flag', verify: 'flag', after: 'value', owns: 'value', 'dry-run': 'flag' },
    send: { kind: 'value', artifact: 'value', run: 'value', from: 'value', accept: 'value', slice: 'value', upstream: 'value', verdict: 'value' },
    ready: { url: 'value', 'no-preview': 'flag', artifact: 'value', 'next-accept': 'value', run: 'value', from: 'value' },
    status: {}, stop: { force: 'flag' }, servers: { run: 'value', spaces: 'value' },
  };
  try {
    if (!Object.hasOwn(specs, action)) throw new CliError(`Unknown command: ${action}`);
    const jsonInput = ['overlay save', 'preset save', 'preset validate', 'routes save', 'machine save'].includes(action);
    const positional = parseOptions(args, specs[action], options, jsonInput);
    if (options.help) { process.stdout.write(usage); return; }
    const min = ['send', 'ready'].includes(action) ? 2 : ['overlay show', 'overlay remove', 'overlay save', 'preset get', 'preset delete', 'init-project', 'update-project', 'launch', 'stop'].includes(action) ? 1 : 0;
    const max = action === 'ready' ? Infinity : action === 'status' ? 1 : min;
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
        const table = await loadRoutes();
        const modelsFile = modelsPath();
        const modelsBytes = await readBytes(modelsFile, true);
        const { presets } = await presetViews('', table.routes, false);
        const usage = Object.create(null);
        for (const name of Object.keys(table.routes)) usage[name] = [];
        const literalRoles = [];
        for (const { id, preset } of presets) for (const role of preset.roles) {
          const reference = `${id}.${role.id}`;
          if (role.route) (usage[role.route] ??= []).push(reference);
          else literalRoles.push(reference);
        }
        result = {
          routesPath: routesPath(), ...table,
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
        result = { routesPath: path, reviewed: table.reviewed, routes: table.routes, routesSha: sha256(data) };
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
      case 'init-project':
        result = await initProject(id, await getRoot(options.cwd));
        output = `${result.overlayDir}: ${result.created.length} created, ${result.skipped.length} unchanged`;
        break;
      case 'update-project': {
        result = await updateProject(id, await getRoot(options.cwd), options);
        const { changed, previousVersion, version, previousBaseVersion, globalVersion, created, stale, pruned, orphanDocs } = result;
        const v = (base, revision) => `v${base ?? '-'}.${revision ?? '-'}`;
        const staleRows = [...stale.roles.map(row => `role ${row}`), ...stale.servers.map(row => `server ${row}`)];
        output = [
          `${result.dryRun ? 'Dry run: ' : ''}${result.overlayDir}: ${changed
            ? `${v(previousBaseVersion, previousVersion)} → ${v(globalVersion, version)}`
            : `up to date (${v(globalVersion, version)})`}`,
          ...(created.length ? [`Created: ${created.join(', ')}`] : []),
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
        result = await send(id, summary, options);
        output = [
          result.queued
            ? `Queued ${result.slice} for ${id} (behind ${result.queuedBehind})`
            : result.sent ? `Sent${result.slice ? ` ${result.slice}` : ''} to ${id} (${result.address})` : 'Recorded (no live agent parent)',
          ...(result.settled ? [`Settled ${result.slice}: ${result.settled}`] : []),
          ...(result.next ? [result.next] : []),
        ].join('\n');
        break;
      case 'ready': {
        result = await ready(id, summary, positional.slice(2), options);
        const targets = result.verifiers.map(v => v.id).join(', ')
          || (result.spawnedSlices?.map(s => `${s.slice}→${s.owner}`).join(', '))
          || 'parent';
        const metaParts = [
          result.url ? `preview: ${result.url}` : null,
          result.stat ? `diff: ${result.stat}${result.large ? ', large' : ''}` : null,
          result.artifact ? `artifact: ${result.artifact}` : null,
        ].filter(Boolean).join(', ') || 'preview: none';
        output = [
          `Ready ${result.slice} r${result.round} -> ${targets} (${metaParts})`,
          ...(result.nextSlice
            ? [
              `Next: ${result.nextSlice.slice} — ${result.nextSlice.summary} | accept: ${result.nextSlice.accept}`,
              `When done: hc-team ready ${result.nextSlice.slice} "<summary>" --run ${result.runId}`,
            ]
            : ['No queued slices. Wait for feedback or next slice from parent.']),
        ].join('\n');
        break;
      }
      case 'status': {
        result = await status(id);
        const caller = process.env.HC_TERMINAL_ID;
        const lines = [];
        for (const run of result) {
          for (const role of run.roles) {
            const event = role.latestEvent;
            const last = role.last ?? (event ? `${event.kind} → ${event.to}: ${oneLine(event.summary)}` : '');
            lines.push(`${run.runId}/${role.id}\t${role.address}\t${role.status?.state ?? role.state}${last ? `\t${last}` : ''}`);
          }
          if (run.slices.length) {
            lines.push(`slices (${run.runId}): ${run.slices.map(formatSliceLine).join(' | ')}`);
          }
          if (caller && run.parent === caller) {
            const verifiers = run.roles.filter(r => r.verify).map(r => r.id);
            const writer = run.workflow?.sliceRole ?? run.roles.find(r => !r.readOnly)?.id ?? '<role>';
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
              lines.push(`other presets (${run.runId}): ${crossRoles.map(r => `${r.ref} (${r.title}${r.verify ? ' · verify' : ''})`).join(', ')} → hc-team spawn --run ${run.runId} --from <preset>.<role> --json`);
            }
            lines.push(`PO dispatch (${run.runId}): 1) ${head ? `New work -> hc-team send ${head} "<request>" --accept "<what to settle>" --run ${run.runId}, then slices -> hc-team send ${writer} "<goal>" --accept "<check>" --upstream S<n> --run ${run.runId}` : `Slice -> hc-team send ${writer} "<goal>" --accept "<check>" --run ${run.runId}`} | 2) No relay (${verifiers.join(', ') || 'verifiers'} get auto ready fan-out) | 3) Preset role -> hc-team launch ${run.presetId} --run ${run.runId} --roles <role> --task "<task>" --json | 4) Other preset -> hc-team spawn --run ${run.runId} --from <preset>.<role> --json | 5) Raw specialist -> hc-team spawn --run ${run.runId} --id <id> --agent <route> --task "<task>" --json`);
            const reporters = run.roles.filter(r => r.report).map(r => r.id);
            if (reporters.length) lines.push(`PO reports (${run.runId}): ${reportRule(reporters, run.runId)}`);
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
