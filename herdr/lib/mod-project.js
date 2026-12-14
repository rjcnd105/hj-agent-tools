// Project Overrides belong to the main Git checkout, not to an individual worktree.
export function projectLocation(spaces, focus) {
  const space = spaces.find(({ active }) => active);
  const paneDir = focus?.pane && focus.space === space?.id ? focus.cwd : null;
  return { machine: space?.machine ?? null, cwd: paneDir || space?.folder || null };
}

const rootsByExec = new WeakMap();
const checksByExec = new WeakMap();

function cacheFor(byExec, exec) {
  if (!byExec.has(exec)) byExec.set(exec, new Map());
  return byExec.get(exec);
}

function gitOptions(machine) {
  return { timeout: 5000, ...(machine ? { on: machine } : {}) };
}

async function git(exec, cwd, args, machine) {
  try {
    const result = await exec("git", ["-C", cwd, ...args], gitOptions(machine));
    return result?.code === 0 ? result.stdout : null;
  } catch {
    return null;
  }
}

const absolute = /^(?:\/|[A-Za-z]:[\\/])/;
const canonical = (path) => (/^[A-Za-z]:[\\/]/.test(path) ? path.replaceAll("\\", "/").toLowerCase() : path)
  .replace(/\/$/, "") || "/";

// Git provides the shell for ! aliases (also in Git for Windows). This command-local alias
// batches the first lookup into one host exec/remote round trip; cwd is a separate argv entry.
const PROBE = String.raw`alias.herdr-project-probe=!f() {
  common=$(git rev-parse --path-format=absolute --git-common-dir) || return 1
  case "$common" in */.git) root="${"${common%/.git}"}";; *) return 1;; esac
  case "$root" in '') root=/;; ?:) root="$root/";; esac
  remote_home=
  if [ "$1" = remote ]; then
    [ -n "$HOME" ] || return 1
    remote_home=$(cd -P "$HOME" && (pwd -W 2>/dev/null || pwd -P)) || return 1
  fi
  # A Git alias inherits the calling worktree's GIT_DIR. Check the main index instead.
  entries=$(unset $(git rev-parse --local-env-vars); git -C "$root" ls-files -- .herdr) || return 1
  tracked=0; [ -z "$entries" ] || tracked=1
  printf '%s\000%s\000%s' "$root" "$remote_home" "$tracked"
}; f`;

async function probe(exec, machine, cwd, home) {
  const output = await git(exec, cwd, ["-c", PROBE, "herdr-project-probe", machine ? "remote" : "local"], machine);
  const [root, remoteHome, tracked] = output?.split("\0") ?? [];
  if (!absolute.test(root ?? "") || !["0", "1"].includes(tracked)) return null;
  const ownHome = machine ? remoteHome : home();
  if (!absolute.test(ownHome ?? "") || canonical(root) === canonical(ownHome)) return null;
  return { root, machine, tracked: tracked === "1" };
}

const STALE_PENDING_MS = 8_000;

// Git identity (including failure) is cached per cwd. Index contents are not: a branch
// switch or staging .herdr must stop further settings reads/writes in a known checkout.
export async function projectOf({ exec, home }, { machine = null, cwd } = {}, { fresh = false } = {}) {
  if (!cwd) return null;
  // A caller about to run a command in cwd must not trust a cached Git identity.
  if (fresh) return probe(exec, machine, cwd, home);
  const roots = cacheFor(rootsByExec, exec);
  const key = JSON.stringify([machine, cwd]);
  const existing = roots.get(key);
  if (!existing || (existing.pending && Date.now() - existing.startedAt >= STALE_PENDING_MS)) {
    const entry = { startedAt: Date.now(), pending: null, root: undefined };
    entry.pending = probe(exec, machine, cwd, home).then((project) => {
      if (roots.get(key) === entry) {
        entry.root = project?.root;
        entry.pending = null;
      }
      return project;
    }, (error) => {
      if (roots.get(key) === entry) roots.delete(key);
      throw error;
    });
    roots.set(key, entry);
  }
  const { pending, root } = roots.get(key);
  if (pending) return pending;
  if (!root) return null;

  // Share only overlapping checks, not past answers about the current index.
  const checks = cacheFor(checksByExec, exec);
  const index = JSON.stringify([machine, root]);
  const activeCheck = checks.get(index);
  if (!activeCheck || Date.now() - activeCheck.startedAt >= STALE_PENDING_MS) {
    const check = { startedAt: Date.now(), promise: null };
    check.promise = git(exec, root, ["ls-files", "-z", "--", ".herdr"], machine)
      .finally(() => { if (checks.get(index) === check) checks.delete(index); });
    checks.set(index, check);
  }
  const entries = await checks.get(index).promise;
  return entries == null ? null : { root, machine, tracked: entries.length > 0 };
}
