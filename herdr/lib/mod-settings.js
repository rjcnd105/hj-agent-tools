// The declaration is the only source of setting keys, defaults, and scope.
const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);

function copy(value) {
  if (Array.isArray(value)) return value.map(copy);
  if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, child]) => [key, copy(child)]));
  return value;
}

// The hub and the engine see the same Row 0 when a Mod opts in.
export function fieldsOf(decl) {
  return decl.enable === true
    ? [{ key: "enabled", type: "bool", default: true, label: `Enable ${decl.title}`,
         description: "Show this Mod and keep its background refresh active." }, ...decl.fields]
    : decl.fields;
}

export function rawValueAt(raw, key) {
  for (const part of key.split(".")) {
    if (!isObject(raw) || !Object.hasOwn(raw, part)) return undefined;
    raw = raw[part];
  }
  return raw;
}

export function withValue(raw, key, value) {
  function put(node, [part, ...rest]) {
    const obj = isObject(node) ? node : {};
    const child = Object.hasOwn(obj, part) ? obj[part] : undefined;
    return { ...obj, [part]: rest.length ? put(child, rest) : value };
  }
  return put(raw, key.split("."));
}

export function without(raw, key) {
  function drop(node, [part, ...rest]) {
    if (!isObject(node) || !Object.hasOwn(node, part)) return node;
    const child = rest.length ? drop(node[part], rest) : undefined;
    if (rest.length && child === node[part]) return node;
    const next = { ...node };
    if (rest.length && Object.keys(child).length) next[part] = child;
    else delete next[part];
    return next;
  }
  return drop(raw, key.split("."));
}

export function overridable(field) {
  return field.type !== "path" && field.scope !== "global" && (field.type !== "custom" || field.scope === "project");
}

function parseNumber(raw, field) {
  let n;
  try { n = Number(raw); } catch { return undefined; }
  if (!Number.isFinite(n)) return undefined;
  if (field.type === "int") n = Math.floor(n);
  return n >= (field.min ?? 1) ? n : undefined;
}

const optionValue = (option) => isObject(option) ? option.value : option;

function parse(raw, field) {
  if (field.parse) return field.parse(raw, field);
  switch (field.type) {
    case "bool": return typeof raw === "boolean" ? raw : undefined;
    case "int":
    case "number": return parseNumber(raw, field);
    case "text":
    case "path":
      if (raw === null) return field.nullable ? null : undefined;
      if (typeof raw !== "string") return undefined;
      return raw.trim() || (field.nullable ? null : undefined);
    case "select": return field.options?.some((option) => optionValue(option) === raw) ? raw : undefined;
    case "color": return typeof raw === "string" && /^#[0-9a-fA-F]{6,8}$/.test(raw.trim()) ? raw.trim() : undefined;
    case "list": {
      if (!Array.isArray(raw)) return undefined;
      const items = raw.filter((item) => typeof item === "string").map((item) => item.trim()).filter(Boolean);
      if (!field.options) return items;
      const present = new Set(items);
      return field.options.map(optionValue).filter((value) => present.delete(value));
    }
    case "custom": return raw;
  }
}

export function hasPathDefault(field) {
  return field.type === "path" && !field.nullable && typeof field.default === "string" && field.default !== "";
}

function rawFieldValue(raw, field) {
  const value = rawValueAt(raw, field.key);
  // Legacy optional path keys may store an explicit null or empty string for auto-detection.
  return hasPathDefault(field) && (value === null || value === "") ? undefined : value;
}

function fileValue(raw, field, checkMissing = false) {
  if (raw == null) return undefined;
  const value = rawFieldValue(raw, field);
  if (value !== undefined) return parse(value, field);
  // An existing Global file can require a custom key; a sparse Project file never does.
  if (checkMissing && field.type === "custom") field.parse?.(undefined, field);
}

function resolveField(field, globalRaw, projectRaw, inspectGlobal = false) {
  const project = overridable(field) ? fileValue(projectRaw, field) : undefined;
  if (project !== undefined) {
    let global;
    if (inspectGlobal) {
      // The lower layer is only for display. A broken value there cannot hide the winning value.
      try { global = fileValue(globalRaw, field, true); } catch {}
    }
    return { global, project, value: project, source: "project" };
  }
  const global = fileValue(globalRaw, field, true);
  if (global !== undefined) return { global, project, value: global, source: "global" };
  return { global, project, value: field.default, source: "default" };
}

export function resolve(decl, globalRaw, projectRaw) {
  let result = {};
  for (const field of fieldsOf(decl)) {
    const { value } = resolveField(field, globalRaw, projectRaw);
    result = withValue(result, field.key, copy(value));
  }
  return result;
}

export function defaultsOf(decl) {
  return resolve(decl, null, null);
}

export function parseSettings(decl, raw) {
  return resolve(decl, raw, null);
}

export function inspect(decl, globalRaw, projectRaw, key) {
  const field = fieldsOf(decl).find((field) => field.key === key);
  if (!field) return null;
  const { global, project, value, source } = resolveField(field, globalRaw, projectRaw, true);
  const invalid = {};
  const rawGlobal = rawFieldValue(globalRaw, field);
  const rawProject = overridable(field) ? rawFieldValue(projectRaw, field) : undefined;
  if (global === undefined && rawGlobal !== undefined) invalid.global = copy(rawGlobal);
  if (project === undefined && rawProject !== undefined) invalid.project = copy(rawProject);
  return { default: copy(field.default), global: copy(global), project: copy(project), value: copy(value), source, invalid };
}
