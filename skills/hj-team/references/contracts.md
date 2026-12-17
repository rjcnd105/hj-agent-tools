# `hj-team` Shared Contracts (v1)

All lanes (`lane-cli`, `lane-servers`, `lane-panel`, `lane-skill`) MUST conform strictly to this contract.

---

## 1. Preset JSON Schema (v1)

Location:
- Seed presets in repo: `presets/<id>.json`
- User global store: `process.env.HERDR_MOD_HJ_TEAM_DIR || process.env.HJ_TEAM_PRESETS_DIR || path.join(os.homedir(), ".herdr", "hj-team")` (default `~/.herdr/hj-team`, folder-linked via `nix-dots` `files/workspace/.herdr`)
- Project overlay folder (relative to git root, or `--cwd` if not a git repo): `docs/agent-presets/<id>/`
  - Every file is optional and written only when the project has content for it; the CLI never generates starter docs.
  - `preset.json` (partial settings overlay, independent of project docs; written by `overlay save`)
  - `shared.md` (shared project context pointer)
  - `roles/<role-id>.md` (per-role project context pointer)
  - `tools/` (project-local executable helper scripts)
  - Launch briefs list `shared.md`, `roles/<role-id>.md`, and `tools/README.md` only when they exist.

Design principle:
- Agent-agnostic multi-harness workflow: a single preset freely mixes `claude`, `codex`, `pi`, `agy` (Antigravity), or any interactive CLI by role so each role uses its optimal model, thinking/effort level, skills, and tools while communicating uniformly through `hj-team`.

### Schema Fields

```json
{
  "schemaVersion": 1,
  "id": "web-feature-squad",
  "name": "Web Feature Squad",
  "description": "Frontend 구현, Web QA(ego-browser/ego-rec/input-replay), 적대적 리뷰를 병렬 서브 세션으로 수행",
  "servers": [
    {
      "id": "web",
      "command": ["bun", "dev"],
      "cwd": "."
    }
  ],
  "roles": [
    {
      "id": "dev",
      "title": "Frontend Developer",
      "command": ["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking", "high"],
      "default": true,
      "readOnly": false,
      "skills": [],
      "owns": ["src/**"],
      "talksTo": ["web-qa", "reviewer"],
      "checkpoints": ["typecheck 통과", "관련 단위 테스트 통과"],
      "instructions": "할당된 기능을 구현하고 단위 테스트를 통과시킨 뒤 `hj-team ready`로 제출한다. web-qa와 reviewer에는 자동으로 전달된다."
    }
  ]
}
```

### Validation Rules (JSON Pointer path + message on error)

- Root must be an object; unknown top-level keys rejected.
- `schemaVersion`: integer `1` (required).
- `id`: string matching `/^[a-z0-9][a-z0-9-]{0,31}$/` (required).
- `name`: non-empty string, max 80 chars (required).
- `description`: string, max 400 chars (default `""`).
- `po`: optional string, max 1500 chars. Preset-specific protocol for the parent (PO) agent; written to `PO.md` (`## Preset PO protocol`) and appended to the `--notify-parent` launch message.
- `servers`: optional array of objects `{ id, command, cwd? }` (default `[]`):
  - `id`: `/^[a-z0-9][a-z0-9_-]{0,15}$/`, unique within `servers`.
  - `command`: non-empty array of non-empty strings.
  - `cwd`: optional relative path string without `..` segments (default `"."`).
- `roles`: non-empty array of objects (required, max 12):
  - `id`: `/^[a-z0-9][a-z0-9_-]{0,23}$/`, unique within `roles`, must not be `"parent"`.
  - `title`: non-empty string, max 60 chars (required).
  - Exactly ONE of `route` or `command` (`oneOf`):
    - `route`: string matching `/^[a-z0-9][a-z0-9-]{0,31}$/` referencing a key in `<presetsDir>/_routes.json`. Unknown route fails validation at `/roles/<i>/route` listing available route names.
    - `command`: non-empty array of non-empty strings (literal escape hatch).
  - `default`: boolean (default `true`).
  - `readOnly`: boolean (default `false`).
  - `verify`: boolean (default `false`). When `true`, role is a review role (replies `--verdict pass|fail` and settles slices); when `false`, role is a work role.
  - `after`: optional array of same-preset non-verify role IDs (default `[]`). For `verify: true`, reviews those roles' slices (empty defaults to all writable roles). For `verify: false`, automatically takes over those roles' passed (or unreviewed ready) slices as a new child slice (`upstream: S<n>`). Non-verify `after` edges must form a DAG.
  - `scalable`: boolean (default `false`). When `true`, launch accepts `--roles <id>=<N>` (`1..8`) to fan out `<id>-1..N` instances.
  - `paired`: boolean (default `false`). When `true`, binds this role 1:1 by ordinal to its single `after` target (requires `scalable: true`, `after.length === 1`, and target `scalable: true`). Launching or scaling the target automatically co-launches matching ordinals (`fixer-k` + `reviewer-k`) unless `--no-pair` is passed; `ready` and `talksTo` enforce 1:1 ordinal matching (`fixer-k ↔ reviewer-k`) instead of N:1 fan-out.
  - `worktree`: boolean (default `false`). When `true`, launch creates an isolated `jj workspace` or `git worktree` per launched role instance under `~/.local/state/hj-team/runs/<runId>/worktrees/<instanceId>`.
  - `ownServer`: boolean (default `false`). When `true` and `--with-servers` is active, launch starts `preset.servers` inside each role instance's `cwd` with a distinct allocated free port (`PORT`, `HJ_TEAM_PORT`, and `{port}` substitution).
  - `skills`: optional array of non-empty strings (default `[]`). (Launch resolves installed `SKILL.md` paths when found.)
  - `tools`: optional array of non-empty strings (default `[]`). Exact entries `@review-tools` and `@project-checks` expand only in the role brief, against its working directory. The former selects `rg`, `ast-grep` for detected sources and `codegraph` for an indexed checkout; the latter selects the installed `_check.mjs` helper and known root package check names. Missing hints are omitted. Other strings remain literal. No package scripts run during discovery.
  - `owns`: optional array of non-empty strings (default `[]`). (Brief scope hints.)
  - `talksTo`: optional array of role IDs; each entry must match a `role.id` in the same preset and not itself (default `[]`).
  - `checkpoints`: optional array of non-empty strings (default `[]`).
  - `instructions`: non-empty string (required).

### Model Routing File (`<presetsDir>/_routes.json`) & Profiles (`<presetsDir>/_models.md`)

- `_routes.json` lives in `<presetsDir>` (leading `_` keeps it out of preset ID listing).
- Schema:
  ```json
  {
    "schemaVersion": 1,
    "reviewed": "2026-11-21",
    "routes": {
      "implement": { "command": ["pi", "..."], "why": "..." }
    }
  }
  ```
- Route keys match `/^[a-z0-9][a-z0-9-]{0,31}$/`; each entry has non-empty `command: string[]`, optional `why: string`, optional `readOnly: boolean`, and optional `fallbacks: [{ model?, effort?, command?, note? }]`. Optional top-level `models` maps curated model IDs to `{ harness, command, effortFlag?, efforts?, readOnlyArgs?, tier?, note? }`.
- `hj-team routes [--json]`: returns `{ routesPath, reviewed, models? (when defined), syncedModels, routes, usage: { <routeName>: ["<preset>.<role>", ...] }, literalRoles: ["<preset>.<role>", ...] }`. `routes` is the table as stored; `syncedModels` maps `provider/model` (Pi) or `claude-*` IDs to `models`-shaped entries read from the harnesses' own settings ([schema](schema.md#model-routing-file)).
- `hj-team routes save (--json <str> | --file <path> | --stdin) [--expected-sha <sha>]`: validates and writes `_routes.json` atomically.
- `hj-team preset list` / `preset get --merged`: resolves each role's `route` into `command`, with a bare-model Pi command bound to Pi's scope (preserving `route` name; if unresolved, sets `routeError: "unknown route: <name>"` instead of crashing the whole list). `preset list --json` also returns `routesReviewed`, `routes`, `routesSha`, `errors: [{ id, path, message }]`, and each item includes `globalSha` (sha256 of raw global file for conflict checks).

### Overlay Merge (`docs/agent-presets/<id>/preset.json`)

- Top-level `name`, `description`, `po`: overlay replaces if present. `preview` merges by key. Inherited `description`, `po`, `servers`, `preview`, preview keys and inherited role fields can be unset with `null`.
- `servers`: merged by `id`; overlay entry replaces matching `id` or appends if new; `{ "id": "x", "remove": true }` removes server `x`.
- `roles`: merged by `id`; overlay entry shallow-merges fields onto matching role (all arrays, including `tools` and `after`, replace rather than concatenate); if overlay sets `command`, remove `route`; if overlay sets `route`, remove `command`; `{ "id": "x", "remove": true }` removes role `x`; new `id` appends a role.
- Inherited role/server order, `schemaVersion` and `id` cannot be overridden. Set `default: false` to keep a role selectable without selecting it by default. Post-merge preset is re-validated before launch.

---

## 2. `hc` Labels & Run State Layout

Runtime directory: `~/.local/state/hj-team/runs/<runId>/`
- `<runId>`: 6-char lowercase alphanumeric (e.g., `a7f3c2`) or `YYYYMMDD-<6hex>` — wait: terminal names MUST be `<= 32` chars (`<run6>-<roleId>` where `roleId <= 23` chars -> `6 + 1 + 23 = 30 <= 32`). So `runId` is 6 lowercase `[a-z0-9]` chars (e.g., `k4m9x2`).
- Files inside `~/.local/state/hj-team/runs/<runId>/`:
  - `preset.json`: merged preset snapshot at launch time (immutable).
  - `briefs/<roleId>.md`: full rendered brief for each launched role.
  - `events.jsonl`: append-only JSONL (`{ ts, from, to, kind, summary, artifact? }`).
  - `telemetry.jsonl` (local only, mode `0600`) records launches and round lookups separately from the event log. Each launch or replacement passes a fresh `HJ_TEAM_LAUNCH_ID` to the role. `meta-retro --json` returns `telemetry.roles` for matched Pi, Claude and agy sessions (not Codex or other harnesses), identifying session paths only by eight hexadecimal SHA-256 characters. `telemetry.roundLookups` gives total, found and missing counts, or `null` without a recorded launch. Throughout telemetry, `null` means unknown; `0` means a confirmed zero.
  - `artifacts/`: optional directory where roles can place compact report files.

Questions from sessions outside a run: `~/.local/state/hj-team/inbox/`
- `events.jsonl`: same event format as a run. `inbox` is its scope name wherever a run ID is accepted for human items; it has five characters, so it never equals a run ID.
- `index.json`: disposable cache of human items across `inbox/` and `runs/*`, validated against the file stats of each log. Delete it freely.

Labels written by `hj-team launch` on every spawned child terminal:
- `hc.team.run=<runId>`
- `hc.team.preset=<presetId>`
- `hc.team.role=<roleId>` (for roles) or `hc.team.server=<serverId>` (for servers)
- `hc.team.parent=<parentAddress>` (omitted when launched with `--no-parent`)
- `hc.team.cwd=<projectRoot>`

Label written by `hj-team send` on the sender terminal ONLY:
- `hc.team.last=<kind>|<to>|<summary up to 120 chars>` (single-line, `|` in summary replaced with `/`)

NOTE: `hj-team` NEVER writes `herdr.space`, `herdr.tab`, or `hj.sub` labels (`hj-tabs` owns pane placement).

---

## 3. CLI Contract (`hj-team`, installed at `~/.local/bin/hj-team` -> `skills/hj-team/scripts/hj-team.mjs`)

All commands support `--json`. Validation/operational errors exit non-zero and print concise error text (or `{ "error": { "message": "...", "issues": [{ "path": "...", "message": "..." }] } }` when `--json`).

### 3.1 Presets & Schema
- `hj-team schema` — prints JSON Schema v1 document to stdout.
- `hj-team seed [--from <dir>]` — copies missing built-in presets into the resolved presets dir (`HERDR_MOD_HJ_TEAM_DIR`, `HJ_TEAM_PRESETS_DIR`, or `~/.herdr/hj-team`) without overwriting existing files.
- `hj-team preset list [--cwd <dir>] [--json]`
  - `--json` returns:
    ```json
    {
      "presetsDir": "~/.herdr/hj-team",
      "projectRoot": "/path/to/app",
      "presets": [
        {
          "id": "web-feature-squad",
          "name": "Web Feature Squad",
          "description": "...",
          "roleCount": 4,
          "defaultRoles": ["dev", "web-qa", "reviewer"],
          "hasOverlay": true,
          "overlayDir": "/path/to/app/docs/agent-presets/web-feature-squad",
          "preset": { ...mergedOrGlobalPreset }
        }
      ]
    }
    ```
    Each item includes authored `globalPreset`, `globalVersion`, resolved `preset`, and `overlay: { state, dir, summary, docs, error, version, baseVersion, outdated }`. `hasOverlay` reports the presence of `preset.json`; a docs-only directory need not have this file. State is `none` (no directory), `docs` (no effective changes), `config` (changed settings), or `broken`. Broken overlays stay in the list with global fallback values and an entry in `errors`; launch, merged get and cross-preset spawn still reject them, and `roles` omits them. Invalid global presets are omitted.
- `hj-team preset get <id> [--cwd <dir>] [--merged] [--json]`
- `hj-team preset validate [--file <path> | --json <str> | --stdin]`
- `hj-team preset save (--json <str> | --file <path> | --stdin) [--update]`
  - Refuses to overwrite an existing preset ID unless `--update` is passed.
  - Owns the global `version`: an update whose content (after defaults) differs from the stored preset writes `stored version + 1` (absent counts as 1); an unchanged update keeps it. The input `version` is ignored on update. Returns `{id, path, version}`.
  - Writes atomically via `.tmp-<pid>-<rand>` + `rename`.
- `hj-team preset delete <id> [--json]`

### 3.2 Project Overlay

All three commands accept `--cwd <dir>` and `--json`. Errors use the normal nonzero exit and JSON error envelope.

- `hj-team overlay show <id>`: returns `id, projectRoot, dir, configPath, state, globalSha, globalVersion, globalPreset, overlaySha, overlayPreset, mergedPreset, summary, docs, error, version, baseVersion, outdated`. `version` and `baseVersion` come from the overlay's `preset.json` (null if absent); `outdated` is true when `preset.json` exists, the overlay is `docs` or `config`, and its `baseVersion` differs from `globalVersion` (never for docs alone, `none`, or `broken`). The merged value is authored JSON, without runtime defaults or resolved commands. File SHA and contents are null if absent. A broken overlay returns success with `mergedPreset: null` and `error: { path, message }`. `summary` (null if absent/broken) counts changed top-level fields and added/removed/changed role or server rows; changed roles carry `{id, fields}`. The independent docs inventory counts `shared` (boolean), `roles` (role names), `tools` (visible direct entries), and `other` (count).
- `hj-team overlay save <id> (--json <text> | --file <path> | --stdin) [--merged] [--update --expected-sha <sha>] [--expected-global-sha <sha>]`: validates then atomically replaces **all** of `preset.json`. Supply the complete partial-overlay object in raw mode, or the complete authored effective preset with `--merged` (stores only differences from global). An empty merged diff creates no file. Updating an existing file requires its SHA from `overlay show`; pass the global SHA when editing the merged view. Owns the overlay `version` (input values are ignored unless repairing unreadable JSON): a new file starts at 1 with `baseVersion` set to the current global version; a content change bumps `version` and keeps `baseVersion`. Returns `{id, path, dir, written, overlaySha, state, summary, version, baseVersion}`. Does not generate docs.
- `hj-team overlay remove <id> [--config-only] [--yes [--expected-plan <sha>]]`: dry-run by default. Returns `id, projectRoot, dir, mode, dryRun, exists, entries, truncated, fileCount, bytes, planSha, configPlanSha, summary, removed, prunedParents, state`. Up to 200 entries are displayed; counts and both SHA-256 fingerprints cover all relevant content. `configPlanSha` from the same scan identifies just `preset.json` (null if absent), even outside the display limit. The dry-run `summary` is computed from those same config bytes, or null when unavailable. With `--yes`, a stale expected fingerprint aborts without deletion. Full removal deletes only the exact non-symlink project path and prunes empty parents; config-only unlinks only `preset.json`. Interior links are not followed. The global preset need not exist.

- `hj-team update-project <presetId> [--cwd <dir>] [--prune] [--dry-run] [--json]`
  - Resolves project root via `git rev-parse --show-toplevel` (fallback `--cwd` / `process.cwd()`).
  - Syncs an existing overlay's `preset.json` to the current global version without rewriting the override's content: sets `baseVersion` to the global version and restarts the overlay `version` at 1 when `baseVersion` moves; with the same base it bumps `version` only when it prunes. It writes no docs. Without `preset.json` there is nothing to sync: it returns `changed: false` and `baseVersion: null`. Fails if the overlay directory or the global preset does not exist.
  - Reports `stale` role/server rows that target IDs missing from the global preset and cannot stand alone as new rows (including `remove: true` for vanished IDs); `--prune` removes them. Reports `orphanDocs` (`roles/<id>.md` with no global or overlay role) and never deletes docs.
  - Returns `{ id, projectRoot, overlayDir, dryRun, changed, globalVersion, previousBaseVersion, baseVersion, previousVersion, version, stale: { roles, servers }, pruned, orphanDocs }`.

### 3.3 Orchestration
- `hj-team launch <presetId> [--cwd <dir>] [--parent <addr> | --no-parent] [--roles a,b] [--task "<text>"] [--with-servers] [--initial-model harness:model] [--allow-harnesses a,b] [--allow-models m1,m2] [--dynamic-models | --no-dynamic-models] [--run <existingRunId>] [--dry-run] [--json]`
  - `--parent`: defaults to `$HC_TERMINAL_ID` if set, else `--no-parent`.
  - `--initial-model`: start the selected roles with one catalog key (e.g. `agy:gemini-4-neon` or `pi:google/gemini-4-neon`) without limiting later automatic fallback. Requires explicit `--roles` on a new run, without either allow-list flag. Right-click a single-member launch row to choose this model.
  - `--allow-harnesses` / `--allow-models`: temporarily constrains allowed providers/models for this run only, resolving excluded roles via `routes.<r>.fallbacks` and tier fallback into the run's `preset.json` snapshot without mutating global config.
  - Dynamic models default on, including one-click runs and existing runs without a stored preference. `--no-dynamic-models` disables them for the run. Initial launch retries quota failures; `status` also checks terminal errors and recent screen output. The local `hj-teamd` watches live status events and checks existing failures on reconnect. It passes `--if-quota-at <address>` to fallback: the CLI requires a current quota error in the host status and rechecks the address and turn before replacing the runner. A screen-only match is diagnostic, not permission to stop a live agent.
  - A new explicit selection omitting default roles records `selectedRolesOnly`. The launch notice, guide and PO anchor use the selected roster instead of instructions to assemble the full team. The parent cannot add or spawn extra roles in that run. Operators can still add specific roles from Runs.
  - `--run <existingRunId>`: launches additional/replacement roles into an existing run.
  - Automatically ensures `--no-daemon` for `codex` commands and resolves executable basename via `PATH`, then the user's login-shell `PATH` (when `HOME` is not sandboxed), then standard user/system bin fallbacks (`~/.local/bin`, `~/.cache/.bun/bin`, `~/.bun/bin`, `~/.volta/bin`, `~/.cargo/bin`, `~/.npm-global/bin`, `~/.nix-profile/bin`, `~/.local/share/mise/shims`, `/opt/homebrew/bin`, `/usr/local/bin`).
  - When a role exits before readiness, captures the last non-empty lines via `hc read` into `plan.reason` so launch failures surface exact diagnostics.
  - Launches servers first (if `--with-servers`), waits up to 15s (non-fatal) for a listening socket attributed to each server terminal via `servers` scanner.
  - Launches selected roles in parallel (`hc run --bg --json`), waits for initial readiness (`hc wait`), sends the 1-line brief trigger `Read <briefPath>. Task: <task>` via `hc send`.
  - Returns JSON:
    ```json
    {
      "runId": "k4m9x2",
      "presetId": "web-feature-squad",
      "projectRoot": "/path/to/app",
      "parent": "t114",
      "runDir": "~/.local/state/hj-team/runs/k4m9x2",
      "servers": [{ "id": "web", "address": "t201", "name": "k4m9x2-web", "ready": true, "urls": ["http://localhost:3000"] }],
      "roles": [{ "id": "dev", "address": "t202", "name": "k4m9x2-dev", "sent": true, "reason": null, "briefPath": "..." }]
    }
    ```
  - Never rolls back partially succeeded launches; reports per-role `sent` and `reason`.
- `hj-team fallback <roleId> [--run <runId>] [--exhausted <model|harness>] [--exhausted-harness <harness>] [--to <model[:effort]>] [--force] [--reason "<text>"] [--dry-run] [--json]`
  - Replaces only `<roleId>`'s terminal with the next suitable fallback model and effort from `_routes.json` (respecting `meta.modelPool`, enforcing `meta.modelPool` on `--to` unless `--force` is passed, preserving enforced `readOnlyArgs`, and recording exhausted models/harnesses under `snapshot.lock`). Validates the target cwd, candidate, and executable and spawns + readies the replacement in staging (`hc.team.fallback=staging:<roleId>`) BEFORE killing the old terminal, then promotes it and records only that instance's command in `meta.instanceCommands[roleId]` without mutating sibling scaled instances. Preserves worktree, uncommitted edits, dedicated servers, and queued slices, saves the previous terminal screen tail to `runs/<runId>/handoffs/`, writes a continuation brief covering active slices and all unsubmitted pending reviews, records a `fallback` event in `events.jsonl`, and rewrites `PO.md`.
- `hj-team refresh <roleId> [--run <runId>] [--context "<curated brief>"] [--context-file <path>] [--to <model[:effort]>] [--force] [--reason "<text>"] [--no-resume] [--keep-tail] [--dry-run] [--json]`
  - Parent/operator only (rejected from teammate role terminals). Replaces `<roleId>` with a clean fresh session on its **same current model/command** (unless `--to` is explicitly passed) using the same staging-before-kill swap engine as `fallback`, **without** marking any model/harness exhausted and **without** dumping old polluted screen history (unless `--keep-tail` is passed). Injects PO-curated context (`--context` / `--context-file`) directly into the fresh brief under `## Clean Context Refresh (from PO)`, preserves worktree, edits, and dedicated servers, optionally skips resuming old open slices/reviews via `--no-resume`, records a `refresh` event in `events.jsonl`, and rewrites `PO.md`.
- `hj-team po-brief [--run <runId>] [--parent <addr>] [--hook plain|claude|codex|agy] [--json]`
  - Fast, read-only PO re-hydration command designed for compaction survival across harnesses. When `--run` is omitted, scans `runs/*/meta.json` first and exits cleanly with empty output (or `{}` for `--hook agy`) if `$HC_TERMINAL_ID` owns no live runs; uses `status(..., { light: true })` to skip cross-preset catalog scans. Outputs a compact Herdr Teams PO Anchor (live runs, `PO.md` paths, workflow, preset `po` protocol truncated past 260 chars with a `PO.md` pointer, live roles with `turn`/`contextPct`/`contextHeavy`, open slices, open human items, and concise PO mechanics). `--hook claude|codex` wraps the brief in `SessionStart` `hookSpecificOutput.additionalContext`; `--hook agy` wraps it in `injectSteps` and deduplicates `PreInvocation` calls per `(conversationId, runKey, transcriptCompactionCount)` so it re-injects only after compaction.
- `hj-team flush-inbox --role <role> --run <runId>` delivers peer messages on one line each. Bodies over 1,200 characters end with `… [full text in <absolute events.jsonl path> id=<item ID>]`. Find the matching `mailbox-put` by `item.id` and read `item.summary`. Shorter bodies and bodies of exactly 1,200 characters have no marker.
- `hj-team fact add "<fact>" [--key <key>] --run <runId>` updates an active key in place and returns its existing ID. Otherwise the ID is one above the highest number in any prior `fact-add`, including legacy updates and cleared facts. `fact clear <F#|key>` serializes with adds under `events.lock`; adding a cleared key starts a new ID.
- `hj-team send <to> "<summary>" [--kind handoff|result|review|blocked|ask|ready] [--accept "<check>"] [--slice <S#>] [--verdict pass|fail] [--artifact <path>] [--human "<summary>" [--human-category <cat>] [--human-action "<step>"] [--human-impact "<impact>"] [--human-url <url>] [--human-key <key>]] [--run <id>] [--from <role>] [--json]`
  - Infers `--run` and `--from` from `$HC_TERMINAL_ID` labels when omitted.
  - When `from === "parent"`, `kind === "handoff"`, target is writable (`!readOnly`), and `--slice` is omitted, allocates `S<n>` automatically (requires `--accept "<observable check>"`), snapshots the workspace tree, and queues behind any active slice on the same owner. If the owner still has unclosed `fixing`/`needs-human`/`awaiting-po` slices, preserves parallel rework (never auto-closing them) while returning `openUnclosedSlices`, warning on stderr, and naming `hj-team close` in `next`.
  - Plain PO messages referencing an open `--slice <S#>` remind the PO in `next` that plain messages do not close a slice and show `hj-team close <S#> "<reason>" --run <runId>`.
  - A routine reviewer `pass` over 500 Unicode code points sends the author the first 240 plus the round and `hj-team board <run> --slice <S#> --round <N>` for the original verdict. The event keeps the original text. Failures, urgent messages and human escalations are never shortened.
  - `board <run> --slice <S#> --round <N>` reads a positive integer round even after shutdown. Missing rounds are errors. JSON returns the first `settlement`, the last original `verdicts` per adopted role before it, and subsequent votes in `late`. Before settlement, `settled: false` includes all roles' latest votes. Text preserves line breaks and artifact paths.
  - PO failure notices allow up to 1,200 characters per failing role, sharing 3,600 evenly. The lookup precedes the highlights only when a role or the queued 1,200-character digest body would be cut. Stored `failHighlights` stay at 200 per role.
  - When `--verdict pass|fail` is passed (requires `--slice <S#>`), rejects verdicts targeting already-closed slices inside `events.lock`, delivers directly to the author, optionally records a linked human action item atomically via `--human`, and atomically notifies `parent` once all live verifiers for `(slice, round)` have submitted verdicts (`settled`).
  - When the run's default workflow has an analysis head (see `ready`) and the parent opens a new slice on a writable role outside that stage without `--upstream`, the send still goes through, but it prints `Warning: …` on stderr and returns `workflowHint` naming the head command.
- `hj-team ready <S#> "<route & how to verify>" [--url <url>] [--no-preview] [--no-gate] [--human "<summary>" [--human-category <cat>] [--human-action "<step>"] [--human-impact "<impact>"] [--human-url <url>] [--human-key <key>]] [--run <id>] [--from <role>] [-- <pathspec>...] [--json]`
  - Captures a commit-free workspace tree snapshot diff into `runs/<runId>/slices/<S#>/r<round>.diff`, resolves the live preview URL (`--url` > overlay `preview.url` > ownServer > run server > project-scoped listener), fans out in parallel to all live `verify: true` roles, notifies `parent` once, optionally records a linked human action item atomically via `--human`, and returns the owner's next queued slice on stdout.
  - When no preset role reviews or continues the author, delivery to a live parent agent appends `handedOff: true` only after parent delivery succeeds, closing the slice (`outcome: "delivered"`). When configured reviewers exist in the preset but none are live, the slice records `missingReviewers` and stays open in `awaiting-po` (`검토자 복구 대기`) for the PO to recover rather than false-closing or alerting as a human blocker. A slice enters `needs-human` only on `round-cap` or when the run has no parent agent (`--no-parent`, `needsOperator: true`). Parallel slices are never auto-superseded on new handoffs, and plain `parent` `result` replies never close a slice; use explicit `hj-team close` to withdraw or close a slice.
  - A failed `readyGate` can use active waivers only for exit 1 or 101 and exact test names in compact output (`test NAME ... FAILED`, `✖ NAME`, `FAIL: NAME`). Other diagnostics, including full build logs, block routing. A parent or operator can pass `--no-gate` with the reason in the summary. The event records the bypass. File ownership still applies.
  - Default workflow (`defaultWorkflow(roles)`, computed over the run's live role templates): every role that no pipeline connects gets a stage. Read-only, non-`adhoc`, unpaired roles with no effective `after` form an analysis stage in preset order. If no read-only pipeline root has takers, the first analysis role is the head and takes new work. Otherwise it runs implicitly `after` those roots. Each later analysis role is implicitly `after` the previous one, so `ready` hands it the result as a child slice. When the head's stage ends, the last analysis role's delivery to the parent carries `nextStage`: a `hj-team send <writer> … --upstream S<n>` command that splits the result for the work roots. Unconnected writers take PO slices. `PO.md` `## Default Workflow`, the launch note, and `status` print these stages. Adding roles mid-run (`launch --run`, scale-out, or `spawn`) rewrites `PO.md`; `spawn` returns `poGuide` and a `next` that names the new role's stage (a report role gets no dispatch command). Spawned roles are `adhoc` and never join the analysis stage.
  - A report role (non-verify, `route: "report"` or ID `reporter`) is never a downstream taker. While one is live, every slice that leaves the pipeline becomes a report child slice (`upstream: S<n>`) for it: a settle where all reviewers pass and no `after` role continues the author, or a writable author's ready that closes on delivery to the parent. The `settled` line or the ready return (`reportSlices`) names that child. Read-only authors and the reporter's own slices are not reported. With no reporter live, nothing is created or flagged as missing.
- `hj-team close <S#> "<reason>" [--human "<summary>" [--human-category <cat>] [--human-action "<step>"] [--human-impact "<impact>"] [--human-url <url>] [--human-key <key>]] [--run <runId>] [--from <parent>] [--json]`
  - Parent/operator only (rejected from teammate role terminals). Appends a `kind: "close"` event for `<S#>` (`outcome: "closed"`, separate from passed/delivered `done` counts), rejects future late verdicts on `<S#>`, automatically promotes and delivers the owner's next `queued` slice when closing an `active` slice, and supports atomic `--human` recording.
- `hj-team human add "<summary>" [--category decision|auth|secret|permission|verify|other] [--reason preference|scope|authority|irreversible|access] [--while-pending hold|proceed] [--proceed-with <id>] [--importance <0-10>] [--context "<why it matters to user>"] [--options "A: <label> — <detail> | B: <label> — <detail>"|<json>] [--recommend "<id — why>"] [--report <artifact>[#<block>]] [--standalone] [--resume "<PO resumption packet>"] [--resume-file <path>] [--action "<step>"] [--impact "<deferred scope>"] [--slice <S#>] [--key <dedupeKey>] [--url <url>] [--artifact <path>] [--run <runId>] [--from <role|parent>] [--json]`
  - Allocates sequential `H<n>` in the run, or in the `inbox` scope when no run can be inferred or `--standalone` is passed. Several live runs with no `--run` is still an error. So is a failed terminal lookup when `HC_TERMINAL_ID` is set: the question is never moved to `inbox` instead.
  - A role can ask only in its own run, not in `inbox`. Any other agent can ask in a run only as its parent.
  - `--url` must be an `http` or `https` address.
  - An open item with the same `--key` is merged (collecting affected `slices: [...]`). Without `--key`, the scope and normalized question are the key, so a retried call adds nothing.
  - JSON `--options` entries accept `id`, `label`, `summary`, `gain`, `cost`, `next`, `revert`. The text form's `<detail>` becomes `summary`.
  - `--while-pending proceed` builds `--proceed-with`, or `--recommend` when it is omitted. Reasons `authority`, `irreversible`, `access` and categories `auth`, `secret`, `permission` are always `hold`. An explicit `proceed` on one of them is changed to `hold`, and the response shows `while_pending: "hold"`. Items already in a log keep the value they were written with.
  - `--report <artifact>` attaches a report link. `--report <artifact>#<block>` on a `::decision` block creates a **pointer** ([§5](#pointers)).
  - Notifies the parent when a teammate submits the item, so the PO can withdraw it. `--importance` is optional; below the user threshold (`9` with live `advisor`, `8` without) it warns on stderr only when `--reason` is absent.
  - Syncs `runs/<runId>/decisions.md` for `category === "decision"`, except pointers: ADE owns those decisions. Items persist across slices, slice closes and ended runs until answered or dismissed.
- `hj-team human list [--all] [--run <runId>] [--cwd <dir>] [--all-runs] [--json]`
  - Lists open (or `--all`) human decision/action items derived from `events.jsonl`. With `--cwd <dir>` or `--all-runs` (or when called outside a single run), scans across runs including ended runs (`live: false`).
- `hj-team human list --cards [--state active|open|answered|done|dismissed|all] [--run <runId|inbox>] --json`
  - Returns Decision Cards from every run and `inbox` plus `pointers` ([§5](#5-decision-card-v1)). `--state` defaults to `all`. `active` returns `open` and `answered` cards and every pointer, whatever its state; the other values filter cards and pointers alike. Use `active` for routine refreshes and `all` only to show history. Creates `inbox/` and `index.json` when missing and leaves a current index untouched.
- `hj-team human resolve <H#> ["<note>"] [--choice <id>] [--rev <rev>] [--replace <delivery_id>] [--via agent] [--dismiss] [--notify-parent] [--run <runId|inbox>] [--from <human|parent>] [--json]`
  - Allowed for the person (a terminal that is not an agent, or Herdr itself) and for the run's own parent. Roles, other runs' parents and standalone agents are rejected. The one exception is `--via agent` on an `inbox` question, which is accepted only from the session that asked it. `human deliver` (except `status`) and `human mirror` follow the same rule without the exception.
  - Idempotent under `events.lock`: a second answer returns the first one with `alreadyResolved: true` and sends nothing.
  - `--rev` rejects an answer to a question that has changed since it was shown. `--replace` changes an existing answer and must name its current `delivery_id`. `--via agent` records an answer the user gave in chat; it counts as delivered. Answering a pointer is rejected with the `ade decision answer` command to run instead.
  - Appends a `kind: "human-resolve"` event and re-syncs `decisions.md` when applicable. With `--notify-parent` (and without `--dismiss`), takes the delivery claim and sends the resumption dispatch (chosen option/note, `context`, `impact`, `resume`, `resumeFile`, `artifact`, `url`) to the terminal recorded as `recipient`, only if it is live and idle. If a check before sending fails, or `hc` explicitly refuses (its exit code and JSON `error.kind` agree), the claim is released at once and the answer stays `unclaimed` for a screen to deliver. If the outcome is unknown (timeout, lost or malformed reply), the claim is kept, so nobody can send again until it expires after 60 seconds. `parentNotified` is `false` in both cases.
- `hj-team human deliver <claim|status|refresh|release|sent|delivered> <delivery_id> [--token <token>] [--expected-token T] [--route <route>] [--recipient <json>] --json`
  - ADE와 hj-team의 `claim --expected-token T`는 잠금 안에서 현재 예약이 T와 같고 만료됐을 때만 인계한다. 알림 확인 뒤 다른 창에서 이미 회수해 예약을 풀었거나 바꿨다면 거부한다.
  - Delivery receipts with the same output and error text as `ade deliver`. One claim succeeds at a time; a claim older than 60 seconds can be taken over. `claim --recipient '{"address":…,"machine":…,"created_ms":…}'` records the terminal being sent to, so delivery can be recovered without the screen's own journal; `ade deliver claim` takes the same option. In `status`, `comment.resolved` means "do not send": the answer was replaced, dismissed, recorded with `--via agent`, or already fetched with `team_human get`. It is `false` right after `human resolve`.
- `hj-team human show <delivery_id> --for-agent` prints the message the agent receives.
- `hj-team human mirror <run.H#>=<delivery_id> [...] --json` closes pointers whose ADE decision is answered or dismissed. Idempotent; sends nothing.
- `hj-team human hook --hook plain|claude|codex|agy|cursor`: Herdr only. Pi reads plain text; the other adapters consume one native hook event on stdin. Only a persisted, single-choice `AskUserQuestion`, `request_user_input`, `ask_question` or `AskQuestion` gets a denial with the card ID. Unsupported input, missing terminal identity, ambiguous runs or storage errors leave the original prompt in charge. Permission dialogs and ordinary chat are not routed.
  - Restore on Pi session/tree/compaction boundaries, Claude/Codex `SessionStart` (including compact), Cursor IDE `sessionStart`, and agy `PreInvocation` on changed IDs or a detected transcript compaction. Codex requires hook trust via `/hooks`. Cursor has no post-compaction injection event.
  - Reminders contain IDs, not prose. Reads never acknowledge delivery. Active ADE cards follow the recipient stamp; ADE owns pin completion. For hj-team, `done` still means delivered. New answers remain eligible for reminders through receipt and `get` until the current delivery is marked applied. Already delivered legacy answers do not reappear.
- MCP `team_human`: the same queue for agents.

  | `action` | Required | Result |
  | --- | --- | --- |
  | `ask` | `question` | Queues the item and returns at once with its `id` (`<run\|inbox>.H<n>`) |
  | `list` | none | Items this session raised, with answers |
  | `get` | `id` | The answer, marked as delivered; `state: "open"` when there is none. For a pointer, reads the answer from ADE ([§5](#pointers)) |
  | `applied` | `id` = exact `answer.delivery_id` | Records completion once for this answer only. A replaced or dismissed answer is rejected. The original session or the stamped PO receiving a role's answer may record it. |
  | `withdraw` | `id`, `note` | Dismisses a question that is no longer needed |

  Optional for `ask`: `context`, `options[]` (objects), `recommend` (option `id`), `why`, `reason`, `whilePending`, `proceedWith`, `category`, `slice`, `report`, `url`, `resume`, `key`, `runId`.
- `hj-team decision log "<topic>" --importance <3-8> --decision "<chosen>" [--by po|advisor|human|<role>] [--why "<rationale>"] [--options "<alternatives>"] [--slice <S#>] [--human <H#>] [--force] [--run <runId>] [--from <role|parent>] [--json]`
  - Importance routing contract, for choices that fit none of the `human add --reason` values: with live non-quota-exhausted `advisor`, `0–3` PO fast (`3` logged) · `4–8` `advisor` (logged) · `9–10` user (`human add`); without `advisor`, `0–7` PO fast (`3–7` logged) · `8–10` user (`human add`). Decisions with `importance < 3` return `{ logged: false, skipped: true }` without writing; PO/advisor logging `importance >= userMin` without `--force` is rejected with a `CliError` pointing to `hj-team human add`. Allocates `D<n>`, appends `kind: "decision"` to `events.jsonl` (ignored by `deriveSlices`), and regenerates `runs/<runId>/decisions.md` (with lazy sync on `decision list` / `status` for pre-existing runs). Non-dismissed linked `H#` entries stay visible alongside `D#`; PO-resolved `H#` entries record `human (via po)`.
- `hj-team decision list [--run <runId>] [--cwd <dir>] [--all-runs] [--min-importance <n>] [--by <who>] [--json]`
  - Lists all derived `importance >= 3` decisions (defaulting to `--min-importance 3`), across the current run (live or ended) or all runs (`--cwd` / `--all-runs`, prefixing `runId` in multi-run output), lazily syncing `runs/<runId>/decisions.md` when missing.
- `hj-team status [runId] [--all-slices] [--open] [--light] [--json]`
  - Reads live terminals via `hc connect` `terminal.list` filtered by `hc.team.run`, merges latest `events.jsonl` entries (including open `humanItems`), includes `turn` on live roles, and passively parses `contextPct` (`>= 65%` or `turn >= 25` sets `contextHeavy: true` with a `refreshCommand`). Explicit `hj-team status <runId>` also surfaces ended runs (`live: false`, slices, open `humanItems`). When `dynamicModels` is enabled, also checks recently exited terminals for quota exhaustion (`exitedQuotaRoles`).
  - Default text output acts as a compact live meter: 1 line per role with inline `context%`/`turn` telemetry (`78% 32t!`), `slices (<run>):` showing **only open slices** plus done/closed counts (pass `--all-slices` for full slice history), `open (<run>):` when unclosed `fixing`/`needs-human`/`awaiting-po` slices exist, `human (<run>):`, `context (<run>):` (only when heavy roles exist), `workflow (<run>):`, compact `other presets (<run>):` summary (>4 roles collapse to preset names + `hj-team roles`), and a single-line `PO dispatch (<run>):` footer with `PO.md` and `hj-team po-brief` pointers (`PO fallback (<run>):` prints only when quota exhaustion is detected). `--json` returns the full structured array of runs including all `slices`, `humanItems`, `otherPresetRoles`, and `workflow: { lines, head, intake, sliceRole }`. `--open` omits finished slices from `slices` and adds `openSliceCount` / `doneSliceCount` / `closedSliceCount`; `--light` skips the role-picker lists (`availableRoles`, `otherPresetRoles`, `scalableRoles`).
  - MCP `team_status` runs `status --light --open` and returns `{ count, runs }` with only live meters, open slices, facts, waivers, open human items, and inbox counts. Prose over 300 characters is cut, and the mark names where the full text is: `team_board`, or `hj-team human list` for human items. Every MCP tool result puts an object in `structuredContent`, because clients reject any other type.
- `hj-team stop <runId> [--json]`
  - Finds all live terminals with label `hc.team.run=<runId>`, runs `hc kill` + `hc rm` on each, returns stopped addresses.

### 3.4 Live Server Scanner (`hj-team servers`)
- `hj-team servers [--run <runId>] [--spaces '<json-array-of-space-folders>'] [--json]`
- Pure attribution function exported from `skills/hj-team/scripts/hj-team.mjs` (or `./servers.mjs` imported by it) so unit tests verify it directly on `tests/fixtures/servers-snapshot.json`:
  - `parsePs(psText)` using `ps -axo pid=,ppid=,args=`
  - `parseLsofListen(lsofText)` using `lsof +c 0 -nP -iTCP -sTCP:LISTEN -F pcn` (ignores unknown field prefixes, deduplicates `(pid, port)`)
  - `attributeListeners(terminals, psMap, listeners)`:
    - Skips remote terminals (`address.includes("/")`)
    - Rule (a): drops ports `>= 49152`
    - Traces `pid -> ppid` up to first matching `hc` terminal `pid`
    - Rule (b): within each terminal, drops listeners whose ancestor PID (below the terminal PID) is also a listener in that same terminal
    - Returns `{ byTerminal, unattributed }`
  - `probeTls(port, timeoutMs = 300)` with `(pid, port)` disk cache at `~/.local/state/hj-team/tls-cache.json` (TTL 10m):
    - `tls.connect({ host: "127.0.0.1", port, rejectUnauthorized: false })`
    - Extracts first `DNS:` entry in `subjectaltname` that is not `localhost` and has no `*`
    - Formats URL: omits `:443` for `https` and `:80` for `http`
    - `hj.url` / `hj.urls` terminal labels take precedence over probed URLs
  - Detached (`unattributed`) listeners: 1 batched `lsof -a -d cwd -p <pids> -Fpn` call; matches cwd against live terminal/space folders if provided.
  - `--json` output shape (consumed by `hj-agents`):
    ```json
    {
      "byTerminal": {
        "t6m": [
          { "url": "https://productservice-local.systemiic.com:4431", "port": 4431, "protocol": "https", "host": "productservice-local.systemiic.com", "pid": 60470, "comm": "next-server" }
        ],
        "t4z": [
          { "url": "https://productservice-local.systemiic.com", "port": 443, "protocol": "https", "host": "productservice-local.systemiic.com", "pid": 49441, "comm": "next-server" }
        ]
      },
      "detached": [
        { "url": "http://localhost:8000", "port": 8000, "protocol": "http", "host": "localhost", "pid": 16873, "comm": "python3.14", "cwd": "/path/to/app" }
      ],
      "updatedAt": 1795250000000
    }
    ```
  - Entries per terminal are sorted by `port` ascending and deduplicated by `url`.

---

## 4. Herdr Mod Contracts

### 4.1 `hj-agents` (`herdr/hj-agents/`)
- Pure helper module `model.js` (zero `"herdr"` / `"gpui-kit"` imports) tested in `tests/herdr-mods/hj-agents.test.mjs`.
- Polls `exec("hj-team", ["servers", "--json"], { timeout: 5000 })` every 12s (throttled immediate refresh ≥2s when agent/terminal state changes), skipping when `checking()`, `props()?.sortMenu`, `narrow()`, or `window()?.active === false`.
- Only calls `cx.notify()` when JSON string actually changed. Backoff to 60s on failure (e.g. `hj-team` not installed), keeping last good snapshot or empty.
- Module-scoped snapshot & in-flight guard shared across copies.
- Renders server rows (`id: srv-${addr}-${port}`):
  - Directly under parent agents that own servers
  - Nested under each sub-session (`subRow`) that owns servers (one extra indent level)
  - In a `Shell Servers` section (or inside matching space in grouped mode) for non-agent live shells (`fish`, `zsh`, program children without agent status) that own servers, plus `Detached` servers whose `cwd` matches a live space folder
  - Max 3 URLs shown per owner by default + clickable `+N more` expander; fold counts (`subs.length`) count sub-sessions only (not server rows).
  - Row click opens URL (`open` on macOS, `xdg-open` on Linux, `cmd /c start` on Windows); small terminal icon button focuses owner terminal (`pane.focus` if in `panes()`, else `terminal.peek`).

### 4.2 `hj-team` & `hj-tabs` (`herdr/hj-team/`, `herdr/hj-tabs/`)
- `hj-team/mod.json`: `{ "place": "none", "title": "Agent Team Presets" }`.
- `hj-tabs`: renders `Teams` panel button whenever `find(root, "teams")` exists in layout, and passes `[...new Set([...enabled, ...(hasTeams ? ["teams"] : [])])]` to `syncPanel`.
- `hj-team/model.js` (pure JS, zero Herdr imports) tested in `tests/herdr-mods/hj-team.test.mjs`.
- `hj-team/main.js`:
  - Guards all `exec` and `watchFolder` with `checking()` and dialog-role check (`props()?.dialog`).
  - `watchFolder(this.presetsDir || home() + "/.herdr/hj-team")` using the `presetsDir` returned by `hj-team preset list --json` (so `HERDR_MOD_HJ_TEAM_DIR` / `HJ_TEAM_PRESETS_DIR` are automatically respected) with catch + 30s fallback timer; reloads immediately when watch starts.
  - Two tabs: `Presets` and `Runs`.
  - `Presets`: 2-line scrollable preset list (up to five visible rows, sorted by override state, then `lastUsed` and name), `Models` button in header (editing `_routes.json` with `--expected-sha` and `_models.md` with focused-agent sync), Launch Bar (explicit Parent picker defaulting to active space's `program.agent` or `none`, role toggles/counters, `with servers` toggle, `Launch` button opening the Launch modal with Runners/Models pool checkboxes, per-launch `Dynamic models` toggle (on by default), fallback preview, and launch execution with `timeout: 240000`), Project override badge, versions as small labels on a line under the Project row (`global vN`, then `project v<baseVersion>.<version>` when an override exists, in a warning color when `outdated`; `↑` on the list badge when `outdated`), changed roles/servers and docs, an `Update` button that runs `update-project` when the override is outdated, scope-specific manual/agent edits, and a fingerprint-bound removal confirmation. Broken overrides disable launch.
  - Edit/New dialog (`openOverlay({ mod: "hj-team", kind: "dialog", modal: true, width: 640, height: 560, props: { dialog: "edit", preset, isNew, globalSha } })`): uses `EditorState.new({ language: "json", value })` + `Editor`, validates & saves via `exec("hj-team", ["preset", "save", "--json", text, ...(isNew ? [] : ["--update", "--expected-id", origId, "--expected-sha", origSha])])`, or saves project-scoped edits through `overlay save --merged` with both SHA guards. It displays JSON-path validation errors inline and sets `setShared("hj-team.select", savedId)` on success.
  - `Runs` & Flow window (`dialog: "run-flow"`): groups local `terminals()` by `labels["hc.team.run"]`, shows `events.jsonl` slice boards, displays each role's status + activity, click focuses (`pane.focus` or `terminal.peek`), `Stop` button opens confirm dialog (`dialog: "confirm-stop"`) before calling `exec("hj-team", ["stop", runId], { timeout: 60000 })`, and the Flow window displays a flush right-hand sidebar of Decision Cards ([§5](#5-decision-card-v1)) that belong to the current parent's runs and terminals, toggled from the top header.

---

## 5. Decision Card v1

A Decision Card is how any store shows a human decision. `ade decision list --json` and `hj-team human list --cards --json` both return `{ "v": 1, "cards": [...] }`; hj-team adds `pointers`. The canonical example is `tests/fixtures/decision-cards.json` in this repository, and the Rust, hj-team and Herdr tests all check against it. Change the fixture, both producers and this section together.

### Ownership

The store that asked keeps the question, the answer and the delivery receipt. Readers keep no copy.

| Item | `key` | Answer stored in |
| --- | --- | --- |
| Report `::decision` | `ade:<artifact>:<block>` | The decision pin in the artifact's comments |
| Report `::form` (one per report) | `ade:<artifact>:form` | The artifact's `form.json` |
| Question in a run | `hc:<run>:H<n>` | `runs/<run>/events.jsonl` |
| Question outside a run | `hc:inbox:H<n>` | `inbox/events.jsonl` |

Read and snoozed marks belong to the screen (Herdr shared state) and never affect an answer or its delivery.

### Fields

Every field is always present; an absent value is `null` or `[]`.

| Field | Value |
| --- | --- |
| `v` | `1` |
| `key` | Unique card ID, as in the table above |
| `owner` | `ade` · `hj-team` |
| `kind` | `decision` · `form` · `action` (login, secret, permission, verify, other) |
| `category` | As in `human add`; `decision` for ADE cards |
| `state` | `open` · `answered` · `done` · `dismissed` |
| `rev` | First 16 hex characters of the SHA-256 of the question and option labels. Send it back with the answer. |
| `question`, `context` | Text. An hj-team card without `--context` shows `--action` as `context`. |
| `options[]` | `id`, `label`, `summary`, `gain`, `cost`, `next` (what follows the choice), `revert` (how to undo it) |
| `recommend` | `{ id, why }` |
| `while_pending` | `hold` (work waits) · `proceed` (work continues). ADE cards are always `hold`. |
| `proceed_with` | The option `id` being built while `while_pending` is `proceed`, or `null` |
| `defer` | `{ when, what }`: the deadline and what happens if nobody answers. hj-team puts `--impact` in `what`. |
| `reason` | `preference` · `scope` · `authority` · `irreversible` · `access` · `null` |
| `importance` | `0`–`10` or `null` |
| `source` | `{ run, slice, project_root, parent, from }` |
| `recipient` | `{ address, machine, created_ms, name }`: the terminal that gets the answer, captured when the question was asked. `null` means the answer is only fetched with `team_human get`. |
| `report` | `{ id, block, title, version }` |
| `url`, `artifact` | Links from `human add` |
| `created_ms`, `updated_ms` | Epoch milliseconds |
| `answer` | `{ choice, text, at_ms, by, delivery_id, delivery }`; `delivery` is an object or `null` ([below](#delivery)) |
| `linked` | Pointers to this card, as `<run>.H<n>`. Producers emit `[]`; the reading client fills it. |

### States

```
open ──answer──▶ answered ──finish──▶ done
  │                 ▲                   │
  │                 └──── replace ──────┘
  └──dismiss──▶ dismissed ──replace──▶ answered
```

`answered` becomes `done` when the agent has the answer:

| Item | Done when |
| --- | --- |
| `::decision` | The agent resolved the decision pin, or the answer was recorded with `--via agent` |
| `::form` | The delivered feedback is resolved and still matches the current responses |
| hj-team | `delivery.state` is `delivered`, `team_human get` fetched it, or it was recorded with `--via agent` |

### Answer rules

- One decision has one answer. A second answer is not an error: ADE returns `already: true`, hj-team `alreadyResolved: true`, each with the first answer. The caller that gets this sends nothing.
- Replacing needs the current answer's `delivery_id`, and each replacement gets a new one. A replaced answer never comes back, even if the new one is deleted; the card returns to `open`.
- An answer is saved before delivery starts and is kept when no agent is there to receive it.
- Delivery IDs contain exactly one dot: `<artifact>.<suffix>` for ADE, `<run|inbox>.H<n>-<k>` for hj-team, where `k` counts that item's answers from 1. `<run|inbox>.H<n>` names the question and is not a delivery ID.
- Submitting a form does not send it. `ade decision deliver-form` does, once per set of responses.

### Delivery

`answer.delivery` is `null` when nothing is to be sent: an older record, a dismissal or an unsent form. Otherwise it is an object, so test `delivery?.state` and never compare `delivery` itself with a string:

| Field | Value |
| --- | --- |
| `state` | `unclaimed` → `claimed` → `sent` → `delivered` |
| `route` | How it was sent: `hc-send` (typed into the terminal) or `notice-file` (picked up by the agent's hook); `null` before a claim |
| `token` | The claim holder's token |
| `claimed_ms`, `age_ms` | When the claim was taken, and its age when the list was read |
| `recipient` | `{ address, machine, created_ms }` of the terminal it was actually sent to, recorded by `deliver claim --recipient`. It can differ from the card's `recipient`. `null` when the sender did not record one. |
| `comment` | `{ exists, resolved, outdated }`; `resolved: true` means "do not send" |

The other fields match `deliver status --json`; that output includes `recipient` from hj-team but not from ADE, so read it from the card. A card list therefore carries all that recovery needs; do not run `deliver status` per answer. `claim` and `refresh` are refused once an answer is replaced, dismissed or fetched. An answer recorded with `--via agent` is `delivered` with `route`, `token` and `recipient` `null`. `team_human get` also makes it `delivered` but keeps those three from an earlier claim, if there was one.

An undelivered answer is recovered from the card list alone, by `delivery.state`:

| State | Action |
| --- | --- |
| `unclaimed` | Claim and send when the recipient is live; otherwise ask the person to pick an agent |
| `claimed`, under 60 seconds | Wait until `claimed_ms` + 60 seconds |
| `claimed`, older | Claim again and send; if the recipient ended, ask the person to pick an agent |
| `sent` by `hc-send` | Never send again; record the `delivered` receipt |
| `sent` by `notice-file` | Never send again directly. Watch the notice of the recorded `recipient`, and take it back for `hc send` only when that agent is idle |
| `sent` without `recipient` | Written by an older version. Show that delivery cannot be confirmed; do not send |
| `sent` by `notice-file`, recipient ended | Keep the answer and stop checking. Sending it again is the person's choice and stores the same answer with `--replace`, under a new `delivery_id`. A form has no `--replace`, so it offers no resend; change and resubmit the responses instead |
| `delivered` | Nothing |

- **Claim**: a sender must hold it, so one screen sends however many are open.
- **Screens**: `deliveryActionState` in `herdr/lib/agent-delivery.js` turns this table into what a card shows: `pending`, `reason`, and `retry` (`select` to pick an agent, `resend` to store the answer again, or `null`). Every screen uses it.
- **Watching**: one screen holds a 30-second lease to watch both stores, recover deliveries and run `human mirror`. It shares only the lease and a change signal, never cards or answers; the others then reload.
- **Notice lease**: taking back a notice file needs a lease on that `delivery_id`, held for up to 60 seconds. A screen that finds another holder's lease does not send.
- **Remaining duplicate**: a sender that stops after sending and before writing the receipt, or never learns whether its send arrived, can cause the same message to arrive twice once the claim expires. Messages carry a `Decision:` id for the agent to recognize.

### Pointers

`--report <artifact>#<block>` on a `::decision` block makes `H<n>` a pointer: the run records that a slice waits, and ADE owns the question and answer. hj-team lists it under `pointers` as `{ id, link, state, run, slice, parent, recipient }` and never as a card, and leaves it out of `decisions.md` and decision counts. The answer is saved and delivered by ADE, then `human mirror` closes the pointer without a message.

`team_human get` on a pointer runs `ade decision get --ack`. It uses `ADE_BIN` and `ADE_STORE` when set, then `cli` and `store` from the 보고서 settings (`~/.herdr/hj-artifacts/config.json`), then `~/.local/bin/ade` or `ade` on `PATH`. `--ack` marks the answer delivered only when the caller is the report's author terminal and the answer is not reserved for another agent. For anyone else it only reads. It never resolves the pin, so the card stays `answered` until the agent finishes the work.

### ADE commands

```
ade decision list [--state open|answered|active|all] [--since-ms N] --json
ade decision get <artifact>:<block> [--ack] --json
ade decision answer <artifact>:<block> --rev R [--choice <id>] [--text T] [--replace <delivery_id>] [--via agent] --json
ade decision dismiss <artifact>:<block> --rev R --json
ade decision deliver-form <artifact> --json
```

`list` defaults to `open`; `active` is `open` and `answered`; `all` includes `done` and `dismissed`. `answer` needs `--choice` or `--text` and returns `{ state, already, delivery_id, answer }`, with exit code 0 when `already` is true. A changed question fails with `stale decision` and saves nothing.
