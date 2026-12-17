// Single pure-ESM source of truth for hj-team model catalog, harness identity,
// read-only tool restriction preservation, and fallback model resolution.
// Used directly by skills/hj-team/scripts/hj-team.mjs and copied into herdr/hj-team/model-pool.js by `just herdr-mods`.

export const EFFORT_ORDER = ["minimal", "low", "medium", "high", "xhigh", "max"];
const EFFORT_SUFFIX_RE = /-(minimal|low|medium|high|xhigh|max)$/i;
const PI_DEFAULT_OMITTED_EFFORTS = new Set(["low", "medium", "high"]);

export function defaultEffortsForModel(harness, modelId) {
  const h = normalizeHarness(harness);
  const id = String(modelId ?? "");
  if (h === "claude") {
    return /haiku/i.test(id) ? ["low", "medium", "high"] : ["low", "medium", "high", "xhigh", "max"];
  }
  return ["low", "medium", "high", "xhigh"];
}

/**
 * Derive ordered supported effort levels from a Pi model's `thinkingLevelMap`
 * (`models-store.json` / `models.json`). Follows Pi's rules: `null`/`false` hides a level,
 * omitted `low`/`medium`/`high` default on, `minimal`/`xhigh`/`max` are opt-in when mapped
 * to a string, and aliases that map to another canonical level (e.g. `minimal: "low"` when
 * `low: "low"` is present) are deduplicated.
 */
export function effortsFromPiThinkingMap(map) {
  if (!map || typeof map !== "object" || Array.isArray(map)) return null;
  const levels = [];
  for (const level of EFFORT_ORDER) {
    if (Object.hasOwn(map, level)) {
      const mapped = map[level];
      if (typeof mapped !== "string" || !mapped) continue;
      if (mapped !== level && EFFORT_ORDER.includes(mapped) && map[mapped] === mapped) continue;
      levels.push(level);
    } else if (PI_DEFAULT_OMITTED_EFFORTS.has(level)) {
      levels.push(level);
    }
  }
  return levels.length ? levels : null;
}

function indexPiModelMeta({ piModelsStore = null, piModels = null } = {}) {
  const byRef = new Map();
  const add = (provider, model) => {
    if (!provider || !model || typeof model !== "object" || !model.id) return;
    byRef.set(`${provider}/${model.id}`, model);
  };
  if (piModelsStore && typeof piModelsStore === "object") {
    for (const [provider, entry] of Object.entries(piModelsStore)) {
      for (const model of Array.isArray(entry?.models) ? entry.models : []) add(provider, model);
    }
  }
  if (piModels?.providers && typeof piModels.providers === "object") {
    for (const [provider, entry] of Object.entries(piModels.providers)) {
      for (const model of Array.isArray(entry?.models) ? entry.models : []) add(provider, model);
    }
  }
  return byRef;
}

export const HARNESS_META = {
  claude: { label: "Claude", icon: "claude", order: 0 },
  pi: { label: "Pi", icon: "pi", order: 1 },
  agy: { label: "Antigravity", icon: "antigravity", order: 2 },
  codex: { label: "Codex", icon: "codex", order: 3 },
};

export function normalizeHarness(name) {
  const base = String(name ?? "").trim().split(/[\\/]/).pop().toLowerCase();
  if (!base) return "";
  if (base === "antigravity" || base === "agy") return "agy";
  return base;
}

export function modelKeyOf(harness, modelId) {
  const h = normalizeHarness(harness);
  const m = String(modelId ?? "").trim();
  return h && m ? `${h}:${m}` : m;
}

export function extractCommandIdentity(argv) {
  if (!Array.isArray(argv) || !argv.length) {
    return { harness: "", rawExecutable: "", provider: null, model: null, effort: null, hasReadOnlyFlag: false };
  }
  const rawExecutable = String(argv[0] ?? "");
  const harness = normalizeHarness(rawExecutable);
  let provider = null;
  let rawModel = null;
  let effort = null;
  let hasReadOnlyFlag = false;
  for (let i = 1; i < argv.length; i++) {
    const arg = String(argv[i] ?? "");
    if (arg === "--provider" && argv[i + 1]) { provider = String(argv[++i]); }
    else if (arg.startsWith("--provider=")) { provider = arg.slice("--provider=".length); }
    else if ((arg === "--model" || arg === "-m") && argv[i + 1]) { rawModel = String(argv[++i]); }
    else if (arg.startsWith("--model=")) { rawModel = arg.slice("--model=".length); }
    else if ((arg === "--effort" || arg === "--thinking") && argv[i + 1]) { effort = String(argv[++i]).toLowerCase(); }
    else if (arg.startsWith("--effort=")) { effort = arg.slice("--effort=".length).toLowerCase(); }
    else if (arg.startsWith("--thinking=")) { effort = arg.slice("--thinking=".length).toLowerCase(); }
    else if (arg === "-c" && argv[i + 1]?.startsWith("model_reasoning_effort=")) {
      effort = String(argv[++i]).slice("model_reasoning_effort=".length).replace(/["']/g, "").toLowerCase();
    } else if (arg.startsWith("model_reasoning_effort=")) {
      effort = arg.slice("model_reasoning_effort=".length).replace(/["']/g, "").toLowerCase();
    } else if (arg === "--exclude-tools" || arg.startsWith("--exclude-tools=")) {
      hasReadOnlyFlag = true;
    } else if (arg === "--disallowedTools" || arg === "--disallowed-tools" || arg.startsWith("--disallowedTools=") || arg.startsWith("--disallowed-tools=")) {
      hasReadOnlyFlag = true;
    } else if ((arg === "-s" || arg === "--sandbox") && argv[i + 1] === "read-only") {
      hasReadOnlyFlag = true;
      i++;
    } else if (arg === "--sandbox=read-only") {
      hasReadOnlyFlag = true;
    } else if (arg === "--mode" && argv[i + 1] === "plan") {
      hasReadOnlyFlag = true;
      i++;
    } else if (arg === "--mode=plan") {
      hasReadOnlyFlag = true;
    }
  }
  let model = rawModel;
  if (harness === "agy" && rawModel) {
    const m = rawModel.match(EFFORT_SUFFIX_RE);
    if (m) {
      model = rawModel.slice(0, -m[0].length);
      if (!effort) effort = m[1].toLowerCase();
    }
  }
  // Pi selects the same model for `--provider p --model m` and `--model p/m`; identify both as `p/m`.
  if (harness === "pi" && provider && model && !model.startsWith(`${provider}/`)) model = `${provider}/${model}`;
  return { harness, rawExecutable, provider, model, effort, hasReadOnlyFlag };
}

/**
 * Catalog entries (shaped like `_routes.json` `models`) for the models each harness's own settings name.
 * Pi: `enabledModels`, enriched with `models-store.json` / `models.json` `thinkingLevelMap` when present.
 * Claude Code: full `claude-*` IDs in `model`, `fallbackModel`, `modelSettings`, and `*MODEL` env vars;
 * aliases such as `opus` are skipped because only Claude Code resolves them.
 */
export function syncedModelsFrom({ pi = null, claude = null, piModelsStore = null, piModels = null } = {}) {
  const out = {};
  const piMeta = indexPiModelMeta({ piModelsStore, piModels });
  const piThinkingLevels = pi?.modelThinkingLevels && typeof pi.modelThinkingLevels === "object" ? pi.modelThinkingLevels : {};
  for (const raw of Array.isArray(pi?.enabledModels) ? pi.enabledModels : []) {
    const ref = String(raw ?? "").trim().replace(/:(?:off|minimal|low|medium|high|xhigh|max)$/i, "");
    const slash = ref.indexOf("/");
    if (slash <= 0 || slash === ref.length - 1 || /[*?]/.test(ref)) continue;
    const meta = piMeta.get(ref) ?? null;
    let efforts = meta?.reasoning === false ? [] : effortsFromPiThinkingMap(meta?.thinkingLevelMap);
    const configuredLevel = typeof piThinkingLevels[ref] === "string" ? piThinkingLevels[ref].toLowerCase() : null;
    if (!efforts && configuredLevel && EFFORT_ORDER.includes(configuredLevel)) {
      const base = new Set(defaultEffortsForModel("pi", ref));
      base.add(configuredLevel);
      efforts = EFFORT_ORDER.filter(level => base.has(level));
    }
    const entry = {
      harness: "pi",
      command: ["pi", "--provider", ref.slice(0, slash), "--model", ref.slice(slash + 1)],
      ...(meta?.reasoning === false ? {} : { effortFlag: "--thinking" }),
      ...(efforts ? { efforts } : {}),
    };
    out[ref] = entry;
  }
  const env = claude?.env && typeof claude.env === "object" ? claude.env : {};
  const claudeIds = [
    claude?.model,
    ...[claude?.fallbackModel].flat(),
    ...Object.keys(claude?.modelSettings && typeof claude.modelSettings === "object" ? claude.modelSettings : {}),
    ...Object.entries(env).filter(([name]) => /MODEL$/.test(name)).map(([, value]) => value),
  ];
  for (const raw of claudeIds) {
    const id = String(raw ?? "").trim().replace(/\[[^\]]*\]$/, "");
    if (!/^claude-[a-z0-9][a-z0-9.-]*$/i.test(id) || Object.hasOwn(out, id)) continue;
    out[id] = { harness: "claude", command: ["claude", "--model", id], effortFlag: "--effort", efforts: defaultEffortsForModel("claude", id) };
  }
  return out;
}

/** Model catalog input for a route document: synced harness models, overridden by declared `_routes.json` `models`. */
export function catalogModelsOf(doc) {
  return { ...(doc?.syncedModels ?? {}), ...(doc?.models ?? {}) };
}

/**
 * A Pi argv that names a bare model (`--model gpt-6.2-sol`) and no `--provider` follows Pi's scope: it gets the
 * provider of the first synced Pi model with that name. An argv with `--provider` or `--model p/m` is left pinned.
 */
export function bindPiProvider(argv, syncedModels) {
  if (!Array.isArray(argv) || normalizeHarness(argv[0]) !== "pi") return argv;
  if (argv.some(arg => arg === "--provider" || String(arg).startsWith("--provider="))) return argv;
  const at = argv.findIndex(arg => arg === "--model" || arg === "-m" || String(arg).startsWith("--model="));
  if (at < 0) return argv;
  const value = String(argv[at]).startsWith("--model=") ? String(argv[at]).slice("--model=".length) : String(argv[at + 1] ?? "");
  const name = value.replace(/:(?:off|minimal|low|medium|high|xhigh|max)$/i, "");
  if (!name || name.includes("/")) return argv;
  const match = Object.entries(syncedModels ?? {}).find(([id, def]) => def?.harness === "pi" && id.endsWith(`/${name}`));
  return match ? [argv[0], "--provider", match[0].slice(0, -name.length - 1), ...argv.slice(1)] : argv;
}

/** Route table with every Pi route and fallback command bound by `bindPiProvider`. */
export function bindPiRoutes(routes, syncedModels) {
  const bind = argv => bindPiProvider(argv, syncedModels);
  return Object.fromEntries(Object.entries(routes ?? {}).map(([name, spec]) => [name, {
    ...spec,
    command: bind(spec?.command),
    ...(Array.isArray(spec?.fallbacks) ? { fallbacks: spec.fallbacks.map(fb => (fb?.command ? { ...fb, command: bind(fb.command) } : fb)) } : {}),
  }]));
}

export function isReportRole(role) {
  return Boolean(role && !role.verify && (role.route === "report" || role.id === "reporter"));
}

function inferModelTier(modelId) {
  const s = String(modelId ?? "").toLowerCase();
  if (!s) return 2;
  if (/fable|astra|neon|o3-pro|pro\b/.test(s)) return 3;
  if (/haiku|nano|mini|flash|lite/.test(s)) return 1;
  return 2;
}

function defaultReadOnlyArgs(harness) {
  if (harness === "pi") return ["--exclude-tools", "edit,write"];
  if (harness === "claude") return ["--disallowedTools", "Edit,Write,NotebookEdit"];
  if (harness === "codex") return ["--sandbox", "read-only"];
  return [];
}

function stripModelBaseCommand(argv, identity) {
  const out = [argv[0]];
  for (let i = 1; i < argv.length; i++) {
    const arg = String(argv[i] ?? "");
    if ((arg === "--effort" || arg === "--thinking" || arg === "--exclude-tools" || arg === "--disallowedTools" || arg === "--disallowed-tools") && argv[i + 1]) {
      i++;
      continue;
    }
    if (/^--(?:effort|thinking|exclude-tools|disallowedTools|disallowed-tools)=/.test(arg)) continue;
    if ((arg === "-s" || arg === "--sandbox") && argv[i + 1] === "read-only") { i++; continue; }
    if (arg === "--sandbox=read-only") continue;
    if (arg === "--mode" && argv[i + 1] === "plan") { i++; continue; }
    if (arg === "--mode=plan") continue;
    if (arg === "-c" && argv[i + 1]?.startsWith("model_reasoning_effort=")) {
      out.push("-c", "model_reasoning_effort={effort}");
      i++;
      continue;
    }
    if (arg.startsWith("model_reasoning_effort=")) {
      out.push("model_reasoning_effort={effort}");
      continue;
    }
    if ((arg === "--model" || arg === "-m") && argv[i + 1] && identity.harness === "agy" && EFFORT_SUFFIX_RE.test(String(argv[i + 1]))) {
      out.push(arg, `${identity.model}-{effort}`);
      i++;
      continue;
    }
    if (arg.startsWith("--model=") && identity.harness === "agy" && EFFORT_SUFFIX_RE.test(arg.slice("--model=".length))) {
      out.push(`--model=${identity.model}-{effort}`);
      continue;
    }
    out.push(arg);
  }
  return out;
}

/**
 * Build a catalog keyed by `harness:model` so the same model name on different harnesses
 * (e.g. `pi:gpt-6.2-sol` vs `codex:gpt-6.2-sol`) never collides or overwrites each other.
 */
export function buildModelCatalog(routes = {}, declaredModels = {}, extraCommands = []) {
  const catalog = {};
  for (const [rawId, raw] of Object.entries(declaredModels ?? {})) {
    if (!raw || typeof raw !== "object" || !Array.isArray(raw.command) || !raw.command.length) continue;
    const harness = normalizeHarness(raw.harness || raw.command[0]);
    const declaredId = rawId.includes(":") ? rawId.slice(rawId.indexOf(":") + 1) : rawId;
    // Key a Pi entry by the provider-qualified model its command selects, so a declared entry replaces the synced one.
    const id = (harness === "pi" && extractCommandIdentity(raw.command).model) || declaredId;
    const key = modelKeyOf(harness, id);
    if (!key) continue;
    const roArgs = Array.isArray(raw.readOnlyArgs) ? [...raw.readOnlyArgs] : defaultReadOnlyArgs(harness);
    const explicitEfforts = Array.isArray(raw.efforts);
    catalog[key] = {
      key,
      id,
      harness,
      command: [...raw.command],
      ...(raw.effortFlag ? { effortFlag: raw.effortFlag } : {}),
      efforts: explicitEfforts ? [...raw.efforts] : defaultEffortsForModel(harness, id),
      readOnlyArgs: roArgs,
      tier: Number.isInteger(raw.tier) ? raw.tier : inferModelTier(id),
      ...(raw.note ? { note: raw.note } : {}),
    };
  }
  const explicitEffortKeys = new Set(
    Object.entries(declaredModels ?? {})
      .filter(([, raw]) => raw && typeof raw === "object" && Array.isArray(raw.efforts) && Array.isArray(raw.command) && raw.command.length)
      .map(([rawId, raw]) => {
        const harness = normalizeHarness(raw.harness || raw.command[0]);
        const declaredId = rawId.includes(":") ? rawId.slice(rawId.indexOf(":") + 1) : rawId;
        const id = (harness === "pi" && extractCommandIdentity(raw.command).model) || declaredId;
        return modelKeyOf(harness, id);
      }),
  );
  const cmds = [
    ...Object.values(routes ?? {}).flatMap(r => [r?.command, ...(r?.fallbacks ?? []).map(f => f?.command)]),
    ...(extraCommands ?? []),
  ].filter(cmd => Array.isArray(cmd) && cmd.length);
  for (const cmd of cmds) {
    const idn = extractCommandIdentity(cmd);
    if (!idn.model || !idn.harness) continue;
    const key = modelKeyOf(idn.harness, idn.model);
    if (Object.hasOwn(catalog, key)) {
      if (idn.effort && EFFORT_ORDER.includes(idn.effort) && !explicitEffortKeys.has(key) && !catalog[key].efforts.includes(idn.effort)) {
        const set = new Set([...catalog[key].efforts, idn.effort]);
        catalog[key].efforts = EFFORT_ORDER.filter(level => set.has(level));
      }
      continue;
    }
    const isPi = idn.harness === "pi";
    const isClaude = idn.harness === "claude";
    const baseEfforts = defaultEffortsForModel(idn.harness, idn.model);
    const efforts = idn.effort && EFFORT_ORDER.includes(idn.effort) && !baseEfforts.includes(idn.effort)
      ? EFFORT_ORDER.filter(level => baseEfforts.includes(level) || level === idn.effort)
      : baseEfforts;
    catalog[key] = {
      key,
      id: idn.model,
      harness: idn.harness,
      command: stripModelBaseCommand(cmd, idn),
      ...(isClaude ? { effortFlag: "--effort" } : isPi ? { effortFlag: "--thinking" } : {}),
      efforts,
      readOnlyArgs: defaultReadOnlyArgs(idn.harness),
      tier: inferModelTier(idn.model),
    };
  }
  return catalog;
}

export function findCatalogEntries(catalog, modelRef, harnessHint = null) {
  const ref = String(modelRef ?? "").trim();
  if (!ref) return [];
  if (Object.hasOwn(catalog, ref)) return [catalog[ref]];
  if (harnessHint) {
    const keyed = modelKeyOf(harnessHint, ref);
    if (Object.hasOwn(catalog, keyed)) return [catalog[keyed]];
  }
  const defs = Object.values(catalog);
  const exact = defs.filter(def => def.id === ref);
  // A bare Pi model name (`gpt-6.2-sol`) names that model on every provider, in catalog order.
  return exact.length ? exact : defs.filter(def => def.id.endsWith(`/${ref}`));
}

export function clampEffort(effort, allowedEfforts) {
  if (!Array.isArray(allowedEfforts) || !allowedEfforts.length) return effort ?? null;
  const target = effort && EFFORT_ORDER.includes(effort) ? effort : "high";
  if (allowedEfforts.includes(target)) return target;
  const targetIdx = EFFORT_ORDER.indexOf(target);
  let best = allowedEfforts[0], bestDist = Infinity, bestUp = false;
  for (const candidate of allowedEfforts) {
    const idx = EFFORT_ORDER.indexOf(candidate);
    if (idx === -1) continue;
    const dist = Math.abs(idx - targetIdx);
    const up = idx >= targetIdx;
    if (dist < bestDist || (dist === bestDist && up && !bestUp)) {
      best = candidate;
      bestDist = dist;
      bestUp = up;
    }
  }
  return best;
}

export function shiftEffort(effort, delta, allowedEfforts) {
  const base = effort && EFFORT_ORDER.includes(effort) ? effort : "high";
  const idx = Math.max(0, Math.min(EFFORT_ORDER.length - 1, EFFORT_ORDER.indexOf(base) + delta));
  return clampEffort(EFFORT_ORDER[idx], allowedEfforts);
}

export function buildCommandFromModel(modelDef, { effort = null, enforceReadOnly = false, preferReadOnly = false } = {}) {
  const eff = clampEffort(effort ?? "high", modelDef.efforts);
  let hasTemplate = false;
  const out = modelDef.command.map(tok => {
    if (typeof tok === "string" && tok.includes("{effort}")) {
      hasTemplate = true;
      return tok.replaceAll("{effort}", eff || "high");
    }
    return tok;
  });
  if (!hasTemplate && modelDef.effortFlag && eff) out.push(modelDef.effortFlag, eff);
  if (enforceReadOnly || preferReadOnly) {
    const ro = Array.isArray(modelDef.readOnlyArgs) ? modelDef.readOnlyArgs : [];
    if (enforceReadOnly && !ro.length) return null;
    if (ro.length && !out.includes(ro[0])) out.push(...ro);
  }
  return { command: out, effort: eff };
}

export function isCandidateAllowed(harness, modelId, { allowHarnesses = null, allowModels = null, excludeHarnesses = null, excludeModels = null } = {}) {
  const h = normalizeHarness(harness);
  if (!h) return false;
  // A pool entry may name a provider-qualified Pi model (`pi:openai/gpt-6.2-sol`) or the bare model on any provider.
  const bare = modelId && modelId.includes("/") ? modelId.slice(modelId.indexOf("/") + 1) : null;
  const names = set => Boolean(modelId) && (set.has(modelKeyOf(h, modelId)) || set.has(modelId)
    || (bare !== null && (set.has(modelKeyOf(h, bare)) || set.has(bare))));
  if (excludeHarnesses?.size && excludeHarnesses.has(h)) return false;
  if (excludeModels?.size && names(excludeModels)) return false;
  if (allowHarnesses?.size && !allowHarnesses.has(h)) return false;
  if (allowModels?.size && !names(allowModels)) return false;
  return true;
}

export function roleReadOnlyPolicy(role, orig = extractCommandIdentity(role?.command), routeSpec = null) {
  // Hard constraint: if the original argv or route enforced CLI tool restrictions, only accept candidates that preserve it.
  // Soft enhancement: for verify roles originally on harnesses without a CLI flag (e.g. agy browser-qa), still attach readOnlyArgs when available.
  const enforceReadOnly = Boolean(orig.hasReadOnlyFlag || routeSpec?.readOnly);
  const preferReadOnly = Boolean(enforceReadOnly || role?.verify);
  return { enforceReadOnly, preferReadOnly };
}

export function parseRoleModelOverrides(raw) {
  if (raw == null || raw === "") return {};
  const out = {};
  const assign = (roleId, target, explicitEffort = null) => {
    const id = String(roleId ?? "").trim();
    if (!id) throw new Error("Role ID in --role-models must not be empty");
    if (Object.hasOwn(out, id)) throw new Error(`Duplicate role in --role-models: ${id}`);
    const ref = String(target ?? "").trim();
    if (!ref) throw new Error(`Missing model for role ${id} in --role-models`);
    let key = ref;
    let effort = explicitEffort != null && explicitEffort !== "" ? String(explicitEffort).trim().toLowerCase() : null;
    if (effort === null) {
      const at = ref.lastIndexOf("@");
      if (at !== -1) {
        key = ref.slice(0, at).trim();
        effort = ref.slice(at + 1).trim().toLowerCase();
        if (!key) throw new Error(`Missing model for role ${id} in --role-models`);
        if (!effort) throw new Error(`Missing effort after @ for role ${id} in --role-models`);
      }
    }
    if (effort !== null && !EFFORT_ORDER.includes(effort)) {
      throw new Error(`Invalid effort "${effort}" for role ${id} in --role-models (expected one of ${EFFORT_ORDER.join(", ")})`);
    }
    out[id] = effort ? { key, effort } : { key };
  };
  if (typeof raw === "string") {
    const tokens = raw.split(",").map(s => s.trim()).filter(Boolean);
    if (!tokens.length) throw new Error("--role-models must not be empty");
    for (const token of tokens) {
      const eq = token.indexOf("=");
      if (eq <= 0 || eq === token.length - 1) {
        throw new Error(`Invalid --role-models entry "${token}" (expected <role>=<harness>:<model>[@<effort>])`);
      }
      assign(token.slice(0, eq), token.slice(eq + 1));
    }
    return out;
  }
  if (typeof raw === "object" && !Array.isArray(raw)) {
    for (const [id, spec] of Object.entries(raw)) {
      if (!spec) continue;
      if (typeof spec === "string") assign(id, spec);
      else if (typeof spec === "object") assign(id, spec.key ?? spec.model ?? "", spec.effort ?? null);
      else throw new Error(`Invalid override for role ${id}`);
    }
    return out;
  }
  throw new Error("Invalid --role-models value");
}

export function formatRoleModelOverrides(roleOverrides) {
  if (!roleOverrides || typeof roleOverrides !== "object") return null;
  const parts = Object.entries(roleOverrides)
    .filter(([id, spec]) => id && spec?.key)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([id, spec]) => `${id}=${spec.key}${spec.effort ? `@${spec.effort}` : ""}`);
  return parts.length ? parts.join(",") : null;
}

export function resolveRoleOverride(role, override, {
  routes = {},
  models = {},
  extraCommands = [],
  catalog = null,
  strictEffort = false,
} = {}) {
  const orig = extractCommandIdentity(role?.command);
  if (role?.routeError || !Array.isArray(role?.command) || !role.command.length) {
    return { command: role?.command ?? null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: role?.routeError ?? "Role command unavailable" };
  }
  const cat = catalog ?? buildModelCatalog(routes, models, [role.command, ...(extraCommands ?? [])]);
  const ref = String(override?.key ?? override?.model ?? "").trim();
  const matches = Object.hasOwn(cat, ref) ? [cat[ref]] : findCatalogEntries(cat, ref);
  if (!matches.length) {
    return { command: null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: `Unknown model: ${ref}` };
  }
  if (matches.length > 1) {
    return { command: null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: `Ambiguous model "${ref}"; specify <harness>:<model> (${matches.map(m => m.key).join(", ")})` };
  }
  const def = matches[0];
  const reqEffort = override?.effort ? String(override.effort).trim().toLowerCase() : null;
  if (reqEffort && !EFFORT_ORDER.includes(reqEffort)) {
    return { command: null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: `Invalid effort "${reqEffort}"` };
  }
  if (strictEffort && reqEffort && Array.isArray(def.efforts) && def.efforts.length && !def.efforts.includes(reqEffort)) {
    return { command: null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: `Unsupported effort "${reqEffort}" for ${def.key} (allowed: ${def.efforts.join(", ")})` };
  }
  const routeSpec = role.route && Object.hasOwn(routes ?? {}, role.route) ? routes[role.route] : null;
  const { enforceReadOnly, preferReadOnly } = roleReadOnlyPolicy(role, orig, routeSpec);
  const built = buildCommandFromModel(def, { effort: reqEffort ?? orig.effort ?? "high", enforceReadOnly, preferReadOnly });
  if (!built) {
    return { command: null, replaced: false, manualOverride: true, from: orig, to: null, reason: null, note: null, error: "읽기 전용 도구 제한을 유지할 수 없는 모델입니다" };
  }
  const to = extractCommandIdentity(built.command);
  const sameAsOrig = orig.harness === to.harness && orig.model === to.model && (orig.effort ?? null) === (to.effort ?? null);
  const note = isReportRole(role) && normalizeHarness(def.harness) !== "claude" ? "Claude Artifact 미지원 · 마크다운 보고" : (def.note ?? null);
  return {
    command: sameAsOrig ? [...role.command] : built.command,
    replaced: !sameAsOrig,
    manualOverride: true,
    from: orig,
    to: sameAsOrig ? orig : to,
    reason: sameAsOrig ? null : "manual-override",
    note,
  };
}

export function resolveRoleModel(role, {
  routes = {},
  models = {},
  extraCommands = [],
  allowHarnesses = null,
  allowModels = null,
  excludeHarnesses = null,
  excludeModels = null,
} = {}) {
  const allowH = allowHarnesses ? new Set([...allowHarnesses].map(normalizeHarness).filter(Boolean)) : null;
  const allowM = allowModels ? new Set([...allowModels].filter(Boolean)) : null;
  const exclH = excludeHarnesses ? new Set([...excludeHarnesses].map(normalizeHarness).filter(Boolean)) : null;
  const exclM = excludeModels ? new Set([...excludeModels].filter(Boolean)) : null;
  const poolOpts = { allowHarnesses: allowH, allowModels: allowM, excludeHarnesses: exclH, excludeModels: exclM };

  const orig = extractCommandIdentity(role?.command);
  if (role?.routeError || !Array.isArray(role?.command) || !role.command.length) {
    return { command: role?.command ?? null, replaced: false, from: orig, to: null, reason: null, note: null, error: role?.routeError ?? "Role command unavailable" };
  }
  if (isCandidateAllowed(orig.harness, orig.model, poolOpts)) {
    return { command: [...role.command], replaced: false, from: orig, to: orig, reason: null, note: null };
  }

  const catalog = buildModelCatalog(routes, models, [role.command, ...(extraCommands ?? [])]);
  const routeSpec = role.route && Object.hasOwn(routes ?? {}, role.route) ? routes[role.route] : null;
  const { enforceReadOnly, preferReadOnly } = roleReadOnlyPolicy(role, orig, routeSpec);
  const reportNote = (harness, existing) => existing ?? (isReportRole(role) && normalizeHarness(harness) !== "claude" ? "Claude Artifact 미지원 · 마크다운 보고" : null);
  let skippedForReadOnly = false;

  for (const fb of routeSpec?.fallbacks ?? []) {
    if (Array.isArray(fb?.command) && fb.command.length) {
      const idn = extractCommandIdentity(fb.command);
      if (!isCandidateAllowed(idn.harness, idn.model, poolOpts)) continue;
      const cmd = [...fb.command];
      if ((enforceReadOnly || preferReadOnly) && !idn.hasReadOnlyFlag) {
        const def = catalog[modelKeyOf(idn.harness, idn.model)];
        const ro = def?.readOnlyArgs?.length ? def.readOnlyArgs : defaultReadOnlyArgs(idn.harness);
        if (enforceReadOnly && !ro.length) {
          skippedForReadOnly = true;
          continue;
        }
        if (ro.length) cmd.push(...ro);
      }
      return {
        command: cmd,
        replaced: true,
        from: orig,
        to: extractCommandIdentity(cmd),
        reason: "route-fallback",
        note: reportNote(idn.harness, fb.note ?? null),
      };
    }
    if (fb?.model) {
      const defs = findCatalogEntries(catalog, fb.model, fb.harness ?? null);
      for (const def of defs) {
        if (!isCandidateAllowed(def.harness, def.id, poolOpts)) continue;
        const built = buildCommandFromModel(def, { effort: fb.effort ?? orig.effort, enforceReadOnly, preferReadOnly });
        if (!built) {
          skippedForReadOnly = true;
          continue;
        }
        return {
          command: built.command,
          replaced: true,
          from: orig,
          to: extractCommandIdentity(built.command),
          reason: "route-fallback",
          note: reportNote(def.harness, fb.note ?? def.note ?? null),
        };
      }
    }
  }

  const origDef = orig.model ? catalog[modelKeyOf(orig.harness, orig.model)] : null;
  const origTier = origDef?.tier ?? inferModelTier(orig.model);
  const candidates = Object.values(catalog).filter(def => isCandidateAllowed(def.harness, def.id, poolOpts));
  const usable = enforceReadOnly ? candidates.filter(def => Array.isArray(def.readOnlyArgs) && def.readOnlyArgs.length > 0) : candidates;
  if (!usable.length) {
    return {
      command: null,
      replaced: false,
      from: orig,
      to: null,
      reason: null,
      note: null,
      error: (enforceReadOnly && (candidates.length > 0 || skippedForReadOnly))
        ? "읽기 전용 도구 제한을 유지할 수 있는 대체 모델이 없습니다"
        : "허용된 모델 풀에서 대체 모델을 찾을 수 없습니다",
    };
  }
  usable.sort((a, b) => {
    const aTierDiff = Math.abs(a.tier - origTier), bTierDiff = Math.abs(b.tier - origTier);
    const aHigher = a.tier >= origTier ? 0 : 1, bHigher = b.tier >= origTier ? 0 : 1;
    const aSameH = a.harness === orig.harness ? 0 : 1, bSameH = b.harness === orig.harness ? 0 : 1;
    return (origTier >= 3 ? b.tier - a.tier : aTierDiff - bTierDiff)
      || aHigher - bHigher
      || aSameH - bSameH
      || b.tier - a.tier
      || a.key.localeCompare(b.key);
  });
  const picked = usable[0];
  let targetEffort = orig.effort ?? "high";
  if (picked.tier < origTier) targetEffort = shiftEffort(targetEffort, 1, picked.efforts);
  else if (picked.tier > origTier && origTier <= 2) targetEffort = shiftEffort(targetEffort, -1, picked.efforts);
  const built = buildCommandFromModel(picked, { effort: targetEffort, enforceReadOnly, preferReadOnly });
  return {
    command: built.command,
    replaced: true,
    from: orig,
    to: extractCommandIdentity(built.command),
    reason: "tier-fallback",
    note: reportNote(picked.harness, picked.note ?? null),
  };
}

export function buildLaunchModalCatalog({ routesDoc = null, preset = null } = {}) {
  const extraCommands = (preset?.roles ?? []).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
  const catalog = buildModelCatalog(bindPiRoutes(routesDoc?.routes, routesDoc?.syncedModels), catalogModelsOf(routesDoc), extraCommands);
  const byHarness = new Map();
  for (const def of Object.values(catalog)) {
    if (!def.harness) continue;
    if (!byHarness.has(def.harness)) byHarness.set(def.harness, []);
    byHarness.get(def.harness).push(def);
  }
  const harnesses = [...byHarness.entries()]
    .map(([id, models]) => {
      const meta = HARNESS_META[id] ?? { label: id, icon: null, order: 99 };
      models.sort((a, b) => b.tier - a.tier || a.id.localeCompare(b.id));
      return { id, label: meta.label, icon: meta.icon, order: meta.order, models };
    })
    .sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  return { catalog, harnesses, extraCommands };
}

export function previewLaunchModels({ roles = [], allRoles = null, routesDoc = null, catalog = {}, enabledHarnesses = new Set(), enabledModels = new Set(), roleOverrides = null, describeCommand = null } = {}) {
  const allCatalogKeys = Object.keys(catalog);
  const allHarnessIds = [...new Set(Object.values(catalog).map(m => m.harness).filter(Boolean))];
  const effectiveModels = allCatalogKeys.filter(key => {
    const def = catalog[key];
    return def && enabledHarnesses.has(def.harness) && (enabledModels.has(key) || enabledModels.has(def.id));
  });
  const effectiveHarnesses = [...new Set(effectiveModels.map(key => catalog[key].harness))];
  const isRestricted = allHarnessIds.some(h => !enabledHarnesses.has(h))
    || allCatalogKeys.some(key => {
      const def = catalog[key];
      return !enabledModels.has(key) && !enabledModels.has(def.id);
    });
  const boundRoutes = bindPiRoutes(routesDoc?.routes, routesDoc?.syncedModels);
  const declaredModels = catalogModelsOf(routesDoc);
  const extraCommands = (allRoles ?? roles).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
  const entries = roles.map(role => {
    const orig = extractCommandIdentity(role.command);
    const routeSpec = role.route && Object.hasOwn(boundRoutes, role.route) ? boundRoutes[role.route] : null;
    const { enforceReadOnly } = roleReadOnlyPolicy(role, orig, routeSpec);
    const override = roleOverrides && Object.hasOwn(roleOverrides, role.id) ? roleOverrides[role.id] : null;
    const result = override
      ? resolveRoleOverride(role, override, { routes: boundRoutes, models: declaredModels, extraCommands, catalog })
      : !isRestricted
        ? { command: role.command, replaced: false, manualOverride: false, from: orig, to: orig, reason: null, note: null, ...(role.routeError ? { error: role.routeError } : {}) }
        : {
          ...resolveRoleModel(role, {
            routes: boundRoutes,
            models: declaredModels,
            extraCommands,
            allowHarnesses: effectiveHarnesses.length ? effectiveHarnesses : ["__none__"],
            allowModels: effectiveModels.length ? effectiveModels : ["__none__"],
          }),
          manualOverride: false,
        };
    const resolvedIdentity = result.to ?? orig;
    return {
      role,
      result,
      enforceReadOnly,
      resolvedKey: resolvedIdentity?.model ? modelKeyOf(resolvedIdentity.harness, resolvedIdentity.model) : null,
      resolvedEffort: resolvedIdentity?.effort ?? null,
      ...(describeCommand ? {
        originalHarness: describeCommand(role.command, role.routeError),
        resolvedHarness: result.command ? describeCommand(result.command, null) : describeCommand(role.command, result.error),
      } : {}),
    };
  });
  const manualOverrideCount = entries.filter(e => Boolean(e.result.manualOverride)).length;
  const fallbackCount = entries.filter(e => e.result.replaced && !e.result.manualOverride).length;
  return {
    isRestricted,
    allowHarnesses: effectiveHarnesses,
    allowModels: effectiveModels,
    entries,
    changedCount: entries.filter(e => e.result.replaced).length,
    manualOverrideCount,
    fallbackCount,
    errorCount: entries.filter(e => Boolean(e.result.error)).length,
    hasValidPool: effectiveHarnesses.length > 0 && effectiveModels.length > 0,
  };
}
