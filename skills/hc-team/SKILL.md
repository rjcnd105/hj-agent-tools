---
name: hc-team
description: Create or edit multi-harness team presets ("프리셋 만들어줘"), manage project overrides and overlay docs ("프로젝트 docs 프리셋 초기화해줘"), launch or coordinate a preset squad ("팀 프리셋 실행해줘", PO slice dispatch, async QA/review fan-out), or refresh shared model routing ("새 모델 나왔어", "모델 라우팅 갱신해줘") with hc-team.
---

# hc-team

A single preset can mix `claude`, `codex`, `pi`, `agy` (Antigravity), and other interactive CLIs. Pick the agent, model, reasoning effort, skills, and tools per role; all roles coordinate through the same `hc-team` commands.

Creating or editing a preset does not launch it.

## Create or edit a preset

Prefer `route` for new roles. `<presetsDir>/_routes.json` maps capability needs such as `plan`, `implement`, `deep-review`, `investigate`, `browser-qa`, and `design-review` to full harness argv, including model and effort flags. Name routes for the work, not the model: one edit to the route updates all roles that reference it. Use a literal `command` instead for a role that needs its own argv. Run `hc-team routes` to see the mappings, which preset roles use them, and which roles use literal commands.

For the two-line preset switcher, write a short Korean `description` that opens directly with when to choose the preset (no `언제:` prefix), followed by `기본: ...`, and optionally `선택: ...` and `서버: ...`. When the parent agent must run the preset differently from the default slice loop (who gets dispatched, what to relay, what to audit), put that protocol in the optional top-level `po` string; launch shows it in `PO.md` and the parent launch notification.

1. Turn the request into a role list. For each role, identify the outcome, model route or literal command, skills, concrete `tools` (preferred CLIs/scripts so the role avoids trial-and-error), writable paths or read-only scope, same-preset `talksTo` targets, and observable checkpoints. Keep global presets strictly project-, branch-, brand-, and session-memory-agnostic: never hardcode repository names, ticket prefixes, branch names, brand tone, or repo-specific scripts/paths in global presets. Put all project-specific conventions, commands, and domain context in the project's `docs/agent-presets/<id>/` overlay instead. For each dev server, identify its command and relative working directory (or leave `servers` to the project overlay).
2. Read [Schema v1](references/schema.md) for fields, limits, and full examples. Write one JSON object. Keep 2–3 roles enabled by default; set `"default": false` on extra specialists. Use argv arrays such as `["bun", "dev"]`, not shell strings. Store executable names, not absolute binary paths: launch resolves them and adds `--no-daemon` to `codex` if needed. `owns`, `readOnly`, `skills`, `tools`, and `checkpoints` guide the brief (`hc-team launch` also resolves `skills` to installed `SKILL.md` paths, links `<presetsDir>/_tools.md` if present, and lists scripts in `docs/agent-presets/<id>/tools/`); they do not enforce a sandbox.
3. For a new ID, pipe the JSON to `hc-team preset save --stdin` (or pass it as the value of `--json`). If the ID exists, pick a new ID or use the edit flow only when the user asked to update it.
4. For an edit, read the global preset with `hc-team preset get <id> --json` (omit `--merged`). Patch the requested fields, keeping the ID and unrelated fields, then pipe the full JSON to `hc-team preset save --stdin --update`. The explicit `--update` is required for overwrites. For a project-only change, follow the overlay procedure below; never save the merged view as the global preset.
5. Fix validation errors at the reported JSON Pointer. Verify the saved ID and default roles with `hc-team preset list --cwd <repo> --json`: check the resolved `presetsDir`, compare `globalPreset` with the save, and check `preset` for the effective project values.

## Configure this machine

Global presets and `_routes.json` live in `~/.herdr/hj-team/` (synced across machines) and must stay machine-independent (executable basenames only, never machine-specific paths). Per-machine binary paths and env vars live in `~/.config/hc-team/machine.json` (overridable via `HC_TEAM_MACHINE_CONFIG`), which is NOT synced across computers.

When setting up a new computer or fixing executable/env launch errors ("이 컴퓨터 hc-team 세팅해줘"):

1. Run `hc-team machine show --json` to inspect every executable referenced by `_routes.json` and global presets (`claude`, `codex`, `pi`, `agy`, `hc`, etc.).
2. Verify where each agent CLI is actually installed on this computer. Prefer direct binary paths over shims (`mise/shims`, `asdf/shims`) when available so non-login GUI launches do not break on shell-only env vars.
3. If non-login GUI sub-sessions on this computer require specific environment variables, put them in `env` inside `machine.json`.
4. Save via `hc-team machine save --stdin` (or `hc-team machine detect --write`), then verify under minimal `PATH`: `PATH=/usr/bin:/bin hc-team launch <preset> --dry-run --json`.

## Refresh model routing

For “새 모델 나왔어” or “모델 라우팅 갱신해줘”, use the `presetsDir` returned by `hc-team preset list --json`. Its `_models.md` is a human-readable record of model strengths, weaknesses, invocation, evidence, and local observations; `_routes.json` controls launches.

1. Check which models and flags are actually available locally with `pi --list-models`, `agy models`, and the relevant CLI `--help`. Never guess from memory.
2. Search the web for dated community feedback and benchmarks; compare them with the observation log in `<presetsDir>/_models.md`.
3. Update the relevant `<presetsDir>/_models.md` entries and their `확인:` dates.
4. Propose a `route: before -> after` table. List the affected preset roles from `hc-team routes` and get the user’s go-ahead before saving.
5. Set `reviewed` to today and pipe the full updated routing JSON to `hc-team routes save --stdin`.
6. Smoke-check one affected preset with `hc-team launch <id> --dry-run`; confirm the selected role resolves to the intended argv.

## Initialize a project overlay

Run `hc-team init-project <preset> --cwd <repo> --json`. Under the Git root (or the specified directory if outside Git) it creates `docs/agent-presets/<preset>/` with:

- `preset.json`: partial overrides. Read the [merge rules](references/schema.md#project-overlay) before editing.
- `shared.md`: project context all roles need.
- `roles/<role>.md`: role-specific context, commands, and expected evidence.
- `tools/README.md`: a place to document project-local helpers stored in `tools/`.

The command leaves existing files intact and reports `created` and `skipped`. A settings-only override does not need initialization.

The global preset and the project override are versioned separately. The global `version` goes up when `preset save --update` changes its content. The overlay's `preset.json` keeps the override's own `version` and the global `baseVersion` it was last synced with. When `overlay show` reports `outdated: true`, run `hc-team update-project <preset> --cwd <repo> --json`. It keeps the override's content, adds starter docs for roles that are new in global, records the new `baseVersion`, and restarts the override `version` at 1. The UI shows the pair as `v<baseVersion>.<version>`, so an override synced to global v2 and edited twice since reads `v2.2`. If it reports `stale` rows for roles or servers that global removed, review them and rerun with `--prune` to drop them. It never deletes `orphanDocs`.

1. Read `hc-team overlay show <preset> --cwd <repo> --json`. Use its authored `mergedPreset` for editing; the launch view from `preset get --merged` includes resolved commands and defaults.
2. Change the requested fields in the **full** merged preset. Pipe it to `hc-team overlay save <preset> --cwd <repo> --merged --stdin --expected-global-sha <globalSha>`. If `overlaySha` is not null, append `--update --expected-sha <overlaySha>`. Both save modes replace the entire config file; sending only the changed fields in raw mode loses unrelated overrides.
3. For a broken config, fix the full `overlayPreset` (or the original file if parsing failed) and save **without** `--merged`, using the same SHA guard. Re-read `overlay show` and check `state` and `summary`.
4. To remove an override, review `hc-team overlay remove <preset> --cwd <repo> --json`. Only after confirmation, repeat with `--yes --expected-plan <planSha>`. To reset settings but keep docs, use `--config-only --yes --expected-plan <configPlanSha>` instead. If a fingerprint conflicts, review a fresh plan before confirming.

### Web QA overlay

`init-project` seeds a richer role file when the role ID contains `qa` or its skills include `ego-browser`, `ego-recorder`, or `input-replay`. In `roles/web-qa.md` (or the selected QA role's file), record:

| Section | Include |
| --- | --- |
| Environment | Base URLs by environment, expected server ID, and dev server command. For the current run, discover the live URL with `hc-team servers --run <runId>` instead of waiting for a handoff. If no URL appears, check server status before testing. |
| Login | A pointer to the test account or fixture and how to sign in. Keep credentials and tokens out of the overlay and reports. |
| Journeys | A starting route, steps, expected outcomes, and known flaky areas. Identify the evidence to capture per journey. |
| Browser checks | Use `ego-browser` for navigation and visible-state checks; name the key elements, error states, and screenshots to capture. Read that skill before driving the browser. |
| Recordings | List `ego-rec` recording IDs, covered journeys, and automation paths. Follow `ego-recorder`; verify a prepared script with `ego-rec test <automation.mjs>`. |
| Gestures | For each carousel, horizontal scroller, or snap target, record its route, CSS selector, gesture (wheel, trackpad flick, or swipe), viewport/device, and expected active item or scroll position. Use `scripts/replay.mjs` from the installed `input-replay` skill to measure the outcome. |

Keep at most one active `web-qa` role per machine, including across runs. The shared ego browser's tabs and CDP controls can collide. Check existing runs before starting QA. While another role is using the shared browser, use `--roles` to select only roles that can work without it.

## Launch and coordinate a run

1. Preview the selection with `hc-team launch <preset> --cwd <repo> --roles dev,web-qa --dry-run --json`. Omit `--roles` to use default-enabled roles; use IDs from that preset. Choose an agent terminal with `--parent <addr>` or use `--no-parent` when the operator will monitor the run. By default the parent is `$HC_TERMINAL_ID` if set, otherwise none.
2. When asked to run the squad, launch with `hc-team launch <preset> --cwd <repo> --roles dev,web-qa --task "Implement and verify the requested feature" --with-servers --json`. Omit `--with-servers` if no server needs starting. Servers start first; a readiness timeout is non-fatal. Every selected role (count >= 1) spawns immediately as a **resident session**, receives a brief path, and stays alive for follow-up tasks until the team is disbanded (`hc-team stop <runId>`) or its parent session closes (roles launch with `--parent` and without `--outlive-parent`, so `hc` ends them automatically when the parent closes). Do not `hc kill`/`hc rm` resident roles between tasks or spawn ad-hoc sub-sessions for roles already active in the run; reuse them via `hc-team send`. For dependent work, name the expected handoff in the receiving role’s instructions. Keep the returned `runId` and check each role's `sent` and `reason`. Partial success is not rolled back.
3. **PO dispatch protocol (parent session):** Every launch writes `runs/<runId>/PO.md` and prints next-step hints. `PO.md`'s `## Default Workflow`, the launch note, and `hc-team status` give every launched role a stage, so the PO uses each one without being asked. Read-only, non-`adhoc` roles that no pipeline connects (a triage, an advisor) form an analysis stage in preset order. If no read-only pipeline root leads, the first of them takes new work; otherwise it runs after that root. Each later analysis role takes over the previous result automatically. The last one returns to the PO; when the stage takes new work, that delivery carries a `Next stage` hint to split the result for the writers with `--upstream S<n>`. Unconnected writers take PO slices, and a reporter receives every finished slice. A role added mid-run joins these stages: `launch --run` (also the hj-team add-role button), scale-out, and `spawn` rewrite `PO.md`, and `spawn`'s `next` names the new role's stage. Spawned roles are `adhoc`, so they take slices but never become the analysis head. When the run has an analysis head, a PO handoff sent straight to a writer without `--upstream` still goes through but prints a `workflowHint` warning. Follow 5 steps: (1) send new work to the analysis head first when the run has one; otherwise, and for the split result, default to splitting user requests into small, independently verifiable slices and dispatching immediately via `hc-team send <writer> "<small goal>" --accept "<observable check>" --run <runId>` (you may queue S1, S2 back-to-back; S2 waits until S1 calls `ready`); (2) never manually relay between writers and `verify: true` roles — when a writer runs `hc-team ready S<n> "<route & how to verify>" --run <runId>`, the CLI captures the slice diff, resolves the live preview URL, fans out in parallel to all live verify roles, notifies parent once on `ready`, and notifies parent again on `settled`; (3) handle PO-only work (scope/priority decisions, splitting, clarifying questions, user updates, final judgment) directly; (4) add an unlaunched role from the current preset via `hc-team launch <preset> --run <runId> --roles <role> --task "<task>" --json`; (5) if a task needs a role outside the current preset, first check roles across all other presets (`PO.md`, `hc-team status`, or `hc-team roles`) and import a matching role via `hc-team spawn --run <runId> --from <preset>.<role> [--id <uniqueId>] [--task "<task>"] --json` (inherits full skills, tools, `verify` flag, and joins the same async slice/ready workflow); only spawn a raw ad-hoc specialist (`--id <id> --agent <route> --task "<task>"`) when no preset role matches.
4. **Slice ready, multi-stage handoff, 1:1 pairing, & verdicts:** Any non-verify role (including read-only planners/investigators with `--accept`) finishes a slice and runs `hc-team ready S1 "<summary>" --run <runId>` (pass `--artifact <file|dir>` for plans/specs, `--next-accept "<downstream check>"` when downstream `after` roles take over, `--url <url>` to override, `--no-preview` for non-UI slices, or `-- <pathspec>...` to scope the diff). Review roles (`verify: true`) inspect only that slice's `accept`, `preview` URL, `diff`, and/or `artifact`, then reply immediately via `hc-team send <author> "<verdict + evidence>" --run <runId> --slice S1 --verdict pass|fail`. When a role sets `paired: true` (with `scalable: true` and a single scalable `after` target), launching or scaling its target (`--roles fixer=3` or `--run <id> --roles fixer`) automatically spawns matching 1:1 ordinals (`fixer-k` ↔ `reviewer-k`), and `ready` routes strictly to the matching ordinal instead of N:1 fan-out. When all live reviewers pass (or immediately on `ready` when no reviewers watch the author), downstream non-verify roles declaring `after: [<author>]` automatically receive a child slice (`upstream: S1`). A `ready` from a role that no preset role reviews or continues closes on delivery to the parent agent. A live report role (`route: "report"` or ID `reporter`) automatically receives every finished slice as a report child slice, so the PO relays the report link without being asked; `PO.md` states this rule whenever a reporter is launched. Slices close once passed and cap at 3 rounds per PO intervention.
5. Inspect progress, live roles, derived slice board, and `availableRoles` with `hc-team status [runId]` (from a parent terminal, `hc-team status` with no arguments shows only that parent's runs plus dispatch hints) and live URLs with `hc-team servers --run <runId>` (automatically includes project-scoped dev servers alongside run-labeled servers). To add or replace a role, use `hc-team launch <preset> --run <runId> --roles web-qa --task "Verify the feature" --json`. Target only the role you need; leave successful roles running.
6. Keep resident roles alive across tasks until the user disbands the team (or the parent session closes). When disbanding, `hc-team stop <runId>` kills and removes all live terminals labeled for that run, including its servers and ad-hoc spawned roles.

See §3 of the [shared contracts](references/contracts.md) for exact command signatures and JSON output.
