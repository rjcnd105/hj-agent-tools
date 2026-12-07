// Shared per-mod config resolver (~/.herdr/<mod>, overridable via HERDR_MOD_<NAME>_DIR).
// Copied into each deployed mod folder as ./mod-config.js by `just herdr-mods`.

import { defaultsOf, fieldsOf, overridable, resolve, withValue, without } from "./mod-settings.js";
import { projectOf } from "./mod-project.js";

export function expandHome(value, homeDir) {
  if (typeof value !== "string" || !value) return value;
  if (value === "~") return homeDir;
  if (value.startsWith("~/")) return `${homeDir}/${value.slice(2)}`;
  return value;
}

export function normalizeDir(value, homeDir, fallback) {
  const trimmed = typeof value === "string" ? value.trim() : "";
  if (!trimmed) return fallback;
  const expanded = expandHome(trimmed, homeDir);
  const absolute = expanded.startsWith("/") || /^[A-Za-z]:[\\/]/.test(expanded)
    ? expanded
    : `${homeDir}/${expanded.replace(/^\.\/+/, "")}`;
  return absolute.replace(/\/+$/, "") || "/";
}

export const posInt = (value, fallback, min = 1) =>
  Number.isFinite(Number(value)) && Math.floor(Number(value)) >= min ? Math.floor(Number(value)) : fallback;

export const posNum = (value, fallback, min = 1) =>
  Number.isFinite(Number(value)) && Number(value) >= min ? Number(value) : fallback;

function cloneValue(value) {
  return JSON.parse(JSON.stringify(value));
}

export const INVALID_SETTINGS_JSON = "INVALID_SETTINGS_JSON";
export const SETTINGS_CONFLICT = "SETTINGS_CONFLICT";
export const SETTINGS_REV = "hj-config.rev";

export const projectSettingsFolder = (root) => `${root.replace(/\/$/, "")}/.herdr`;
const projectConfigDir = (root, mod) => `${projectSettingsFolder(root)}/${mod}`;

/** Read one Project file against a previously verified Project, without rediscovering it. */
export async function readProjectSettings({ readTextFile }, project, { mod, file = "config.json" }) {
  const dir = projectConfigDir(project.root, mod), path = `${dir}/${file}`;
  const snapshot = { ...project, dir, path, raw: null, data: null };
  if (project.tracked) return snapshot;
  try {
    snapshot.raw = await readTextFile(path, project.machine ? { on: project.machine } : undefined);
    if (snapshot.raw !== null) snapshot.data = decodeObject(snapshot.raw, path);
  } catch (error) {
    snapshot.error = error;
  }
  return snapshot;
}

// Apply a patch to a fresh snapshot each time. Undefined means there is nothing to write.
async function patchFile({ exec, readTextFile, writeTextFile }, dir, path, replace, beforeWrite) {
  for (let attempt = 0; ; attempt++) {
    const raw = await readTextFile(path);
    const patch = replace(raw);
    if (!patch) return;
    await beforeWrite?.();
    if (raw === null) {
      const made = await exec("/bin/mkdir", ["-p", dir]);
      if (made.code !== 0) throw new Error(made.stderr?.trim() || `mkdir exited ${made.code}`);
    }
    try {
      await writeTextFile(path, patch.text, raw);
      return patch.value;
    } catch (error) {
      if (attempt !== 1) continue;
      // Only a stale snapshot is a conflict; permissions, for example, have no typed error.
      const latest = await readTextFile(path).catch(() => raw);
      if (latest === raw) throw error;
      const conflict = new Error(error?.message ?? String(error), { cause: error });
      conflict.code = SETTINGS_CONFLICT;
      throw conflict;
    }
  }
}

function writeProjectIgnore(io, root) {
  const dir = projectSettingsFolder(root);
  return patchFile(io, dir, `${dir}/.gitignore`, (raw) => {
    if (raw?.trimEnd().split("\n").at(-1) === "*") return undefined;
    const text = raw && !raw.endsWith("\n") ? `${raw}\n` : raw ?? "";
    return { text: `${text}*\n` };
  });
}

function requireWritableProject(project) {
  if (!project) throw new Error("No Git Project for these settings.");
  if (project.machine) throw new Error("Project Overrides are read-only on remote machines.");
  if (project.tracked) throw new Error(".herdr/ is tracked by Git in this Project.");
}

/** Repair the pinned Project's ignore file without modifying a settings document. */
export async function ensureProjectIgnore(io, project) {
  requireWritableProject(project);
  const checked = await projectOf(io, { cwd: project.root });
  if (checked?.root !== project.root) throw new Error("The Git Project has changed.");
  requireWritableProject(checked);
  await writeProjectIgnore(io, checked.root);
}

function decodeObject(raw, path) {
  try {
    const value = JSON.parse(raw);
    if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${path} isn't a JSON object`);
    return value;
  } catch (error) {
    error.code = INVALID_SETTINGS_JSON;
    throw error;
  }
}

export function createModConfig({
  settings,
  mod,
  envVars = [],
  file = "config.json",
  defaults = {},
  validate,
  home,
  exec,
  readTextFile,
  writeTextFile,
  checking,
  onLoadError,
  where,
  revision,
  onConfig,
}) {
  if (settings) {
    ({ mod, envVars = [], file = "config.json" } = settings);
    defaults = defaultsOf(settings);
  }
  const io = { exec, home, readTextFile, writeTextFile };
  const projectKeys = new Set(settings ? fieldsOf(settings).filter(overridable).map(({ key }) => key) : []);
  const currentLocation = () => projectKeys.size ? where?.() : undefined;
  const defaultDir = () => `${home()}/.herdr/${mod}`;
  const baseConfig = () => {
    const base = cloneValue(defaults);
    return !settings && validate ? validate(base, defaults) : base;
  };
  let cachedDir = null;
  let dirPromise = null;
  let saving = Promise.resolve();
  const views = new Map();
  let watcher = null;
  let lastRaw, lastProjectRaw, hasSnapshot = false;
  let requested, completed, reloading, scheduled, latest;

  async function readEnv(name) {
    for (const cmd of ["/usr/bin/printenv", "printenv"]) {
      try {
        const out = await exec(cmd, [name], { timeout: 2000 });
        if (out?.code === 0) return out.stdout.trim() || null;
        if (out?.code === 1) return null;
      } catch {
        // Try fallback command name if /usr/bin/printenv is unavailable.
      }
    }
    return null;
  }

  async function resolveDir() {
    if (cachedDir) return cachedDir;
    const fallback = defaultDir();
    if (checking?.()) return fallback;
    if (!dirPromise) {
      dirPromise = (async () => {
        for (const name of envVars) {
          const value = await readEnv(name);
          if (value) {
            cachedDir = normalizeDir(value, home(), fallback);
            return cachedDir;
          }
        }
        cachedDir = fallback;
        return cachedDir;
      })();
    }
    return dirPromise;
  }

  async function resolvePath(name = file) {
    return `${await resolveDir()}/${name}`;
  }

  async function readSnapshot(target, safe) {
    let dir, project, failedPath;
    try {
      dir = await resolveDir();
      const path = failedPath = `${dir}/${file}`;
      const raw = await readTextFile(path);
      const parsed = raw === null ? null : settings ? decodeObject(raw, path) : JSON.parse(raw);
      let projectParsed = null;
      if (target?.cwd && !checking?.()) {
        const found = await projectOf(io, target);
        if (found) {
          const { data, ...snapshot } = await readProjectSettings(io, found, { mod, file });
          project = snapshot;
          failedPath = project.path;
          // A disconnected remote has no available Project layer; malformed data is still an error.
          if (project.error && (!project.machine || project.raw !== null)) throw project.error;
          projectParsed = data;
        }
      }
      const config = settings ? resolve(settings, parsed, projectParsed)
        : raw === null ? baseConfig() : validate ? validate(parsed, defaults) : { ...cloneValue(defaults), ...parsed };
      return { dir, path, raw, config, exists: raw !== null, ...(project ? { project } : {}) };
    } catch (error) {
      if (!safe) throw error;
      dir ??= cachedDir ?? defaultDir();
      const path = `${dir}/${file}`;
      if (failedPath === project?.path && project) project.error = error;
      if (onLoadError) onLoadError(error, failedPath ?? path);
      else console.error(`${mod}: failed to load ${failedPath ?? path}: ${error?.message ?? error}`);
      return { dir, path, raw: undefined, config: baseConfig(), exists: false, error, ...(project ? { project } : {}) };
    }
  }

  const load = () => readSnapshot(currentLocation(), false);
  const loadSafe = () => readSnapshot(currentLocation(), true);

  function patchSettings(dir, entries, beforeWrite) {
    const path = `${dir}/${file}`;
    return patchFile(io, dir, path, (raw) => {
      let next = raw === null ? {} : decodeObject(raw, path);
      for (const [key, value] of entries) next = value === undefined ? without(next, key) : withValue(next, key, value);
      return { text: JSON.stringify(next, null, 2) + "\n", value: next };
    }, beforeWrite);
  }

  /** Patch dotted keys and return the written object. Undefined resets a key without removing the file. */
  async function save(change, { scope } = {}) {
    if (scope !== "global" && !(scope === "project" && projectKeys.size)) throw new Error(`Unsupported settings scope: ${scope}`);
    if (checking?.()) return;
    const entries = Object.entries(change);
    // Capture the target at the start of the save, not when a queued write gets its turn.
    const { machine, cwd } = scope === "project" ? currentLocation() ?? {} : {};
    if (machine) throw new Error("Project Overrides are read-only on remote machines.");
    if (scope === "project") {
      for (const [key] of entries) if (!projectKeys.has(key)) throw new Error(`${key} cannot be overridden in a Project.`);
    }
    const write = saving.then(async () => {
      if (scope === "global") return patchSettings(await resolveDir(), entries);
      const project = await projectOf(io, { machine, cwd });
      requireWritableProject(project);
      let protection;
      return patchSettings(projectConfigDir(project.root, mod), entries,
        () => protection ??= writeProjectIgnore(io, project.root));
    });
    saving = write.catch(() => {});
    return write;
  }

  function stopWatcher() {
    if (!watcher) return;
    watcher.active = false;
    watcher.pending?.cancel?.();
    watcher = null;
  }

  // One watch loop per mod, owned by one mounted view. It parks instead of holding a watch or a
  // timer: when no block of the mod is shown (options.shown), when the folder can't be watched
  // (it doesn't exist yet, or no watch was free), and when the host reclaims the watch. wake()
  // restarts it from render, so a hidden mod costs nothing; a failed watch retries at most every
  // retryMs, a hidden one at once (after reloading what changed meanwhile).
  function run(state, cx) {
    state.parked = 0;
    request(true);
    cx.spawn(async (cx) => {
      const { options } = state;
      let failed = false;
      try {
        let result = await reload(cx);
        while (state.active && (options.shown?.() ?? true)) {
          state.pending = options.watchFolder(result.dir);
          const paths = await state.pending;
          if (!state.active) return;
          if (!paths?.length) { failed = true; break; }
          request(true);
          result = await reload(cx);
          if (!state.active) return;
          for (const { cx: viewCx, options: viewOpts } of views.values()) viewOpts.onFolderChange?.(result, viewCx);
        }
      } catch {
        failed = true;
      }
      state.pending = null;
      if (state.active) { state.parked = Date.now(); state.failed = failed; }
    });
  }

  function contextNow() {
    const { machine = null, cwd = null } = currentLocation() ?? {};
    return { rev: String(revision?.() ?? ""), machine, cwd };
  }

  const sameContext = (a, b) => a?.rev === b.rev && a.machine === b.machine && a.cwd === b.cwd;
  const isCurrent = () => sameContext(completed, contextNow());

  function request(force) {
    const next = contextNow();
    const needsLoad = !reloading && !scheduled && !sameContext(completed, next);
    if (!force && !needsLoad && sameContext(requested, next)) return false;
    requested = next;
    return true;
  }

  function reload(cx) {
    return reloading ??= Promise.resolve().then(async () => {
      try {
        for (;;) {
          const ticket = requested;
          const result = await readSnapshot(ticket, true);
          if (ticket !== requested) continue;
          const contextChanged = !sameContext(completed, ticket);
          completed = ticket;
          latest = result;
          const projectRaw = result.project?.raw ?? null;
          if ((watcher || onConfig) && (!hasSnapshot || result.raw !== lastRaw || projectRaw !== lastProjectRaw)) {
            hasSnapshot = true;
            lastRaw = result.raw;
            lastProjectRaw = projectRaw;
            onConfig?.(result, cx);
            watcher?.options.onConfig?.(result);
            for (const { cx: viewCx, options: viewOpts } of views.values()) viewOpts.onChange?.(result, viewCx);
          } else if (contextChanged) {
            // Views that gate work on isCurrent also need to wake for equal bytes in a new context.
            for (const { cx: viewCx, options: viewOpts } of views.values()) viewOpts.onReady?.(result, viewCx);
          }
          if (ticket === requested) return result;
        }
      } finally {
        reloading = null;
      }
    });
  }

  function startWatcher(owner, cx, options) {
    if (checking?.() || watcher) return;
    run(watcher = { owner, options, active: true, pending: null, parked: 0, failed: false }, cx);
  }

  /** Keep the view's AsyncContext from init for notifications after an async load. */
  function mount(view, cx, options) {
    if (checking?.()) return;
    views.set(view, { cx, options });
    if (!watcher) startWatcher(view, cx, options);
  }

  /** Call at the top of render: resync the context, or resume the parked global watch. */
  function wake(view, cx) {
    const state = watcher, mounted = views.get(view);
    if (!mounted) return;
    if (!state?.parked || (state.failed && Date.now() - state.parked < (mounted.options.retryMs ?? 30000))) {
      sync(cx);
      return;
    }
    state.owner = view; state.options = mounted.options;
    run(state, cx);
  }

  function unmount(view) {
    views.delete(view);
    if (watcher?.owner !== view) return;
    stopWatcher();
    const next = views.entries().next();
    if (!next.done) {
      const [nextView, { cx, options }] = next.value;
      startWatcher(nextView, cx, options);
    }
  }

  // Render compares only the current key. One load drains to the latest request; a superseded
  // snapshot is never published. Mod views sharing this reader also share the in-flight load.
  function sync(cx, { force = false } = {}) {
    if (checking?.() || !(force || revision || (where && projectKeys.size))) return Promise.resolve(latest);
    const changed = request(force);
    if (reloading || scheduled || !changed) return reloading ?? scheduled ?? Promise.resolve(latest);
    return scheduled = new Promise((resolve, reject) => {
      cx.spawn(async (cx) => {
        // Defer even if a host starts the callback synchronously during render.
        await Promise.resolve();
        scheduled = null;
        try { resolve(await reload(cx)); } catch (error) { reject(error); }
      });
    });
  }

  return { resolveDir, resolvePath, load, loadSafe, save, sync, isCurrent, mount, wake, unmount };
}
