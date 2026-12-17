---
name: hj-team
description: Create or edit multi-harness team presets ("프리셋 만들어줘"), override a preset or add its docs for one project ("이 프로젝트에서만 바꿔줘"), launch or coordinate a preset squad ("팀 프리셋 실행해줘", PO slice dispatch, async QA/review fan-out), refresh shared model routing ("새 모델 나왔어", "모델 라우팅 갱신해줘"), or queue a decision only the user can make, in or out of a run ("요청함에 올려줘", `team_human`) with hj-team.
---

# hj-team

Multi-harness agent squad orchestration (`claude`, `codex`, `pi`, `agy`, etc.). Roles pick their own agent/model/skills/tools and coordinate through `hj-team`. Creating or editing a preset never launches it.

Use `hj-team --help` or [shared contracts §3](references/contracts.md) for full CLI flags and JSON envelopes, and [Schema v1](references/schema.md) for preset/overlay JSON rules.

## Create or edit a preset

Prefer capability `route` names (`plan`, `implement`, `deep-review`, `strict-review`, `looper`, `investigate`, `browser-qa`, `design-review`) from `<presetsDir>/_routes.json` over literal `command` arrays so one route update refreshes every role. Run `hj-team routes` to inspect current mappings.

Write a short Korean `description` opening directly with when to pick the preset (no `언제:` prefix), followed by `기본: ...` and optional `선택: ...`, `서버: ...`. Put preset-specific PO overrides in optional top-level `po` (shown in `PO.md` and the launch notice).

1. Map the request to roles: outcome, route/command, skills, concrete `tools`, writable paths or `readOnly`, `talksTo`, and checkpoints. Keep global presets strictly project-, branch-, brand-, and repo-agnostic — place project specifics in `docs/agent-presets/<id>/`.
2. Read [Schema v1](references/schema.md). Write one JSON object with 2–3 default-enabled roles (`"default": false` on extra specialists) and argv arrays using executable basenames (not absolute paths). `owns`, `readOnly`, `skills`, `tools`, and `checkpoints` shape the brief (and resolve `SKILL.md`, `_tools.md`, and overlay `tools/`), not a hard sandbox.
3. New preset: pipe JSON to `hj-team preset save --stdin`.
4. Edit global preset: read `hj-team preset get <id> --json` (omit `--merged`), patch requested fields, and pipe to `hj-team preset save --stdin --update`. Never save a merged overlay view as the global preset.
5. Fix any JSON Pointer validation errors, then verify with `hj-team preset list --cwd <repo> --json` (check `presetsDir`, `globalPreset`, and effective `preset`).

## Configure this machine

Global presets and `_routes.json` live in `~/.herdr/hj-team/` (synced across machines; basenames only). Per-machine binary paths and env vars live in `~/.config/hj-team/machine.json` (`HJ_TEAM_MACHINE_CONFIG`, unsynced).

1. Run `hj-team machine show --json` to inspect every referenced executable.
2. Point binaries at direct paths over shell shims (`mise/shims`, `asdf/shims`) when available so non-login GUI launches work cleanly.
3. Put required non-login GUI env vars under `env` in `machine.json`.
4. Save via `hj-team machine save --stdin` (or `hj-team machine detect --write`) and verify under minimal PATH: `PATH=/usr/bin:/bin hj-team launch <preset> --dry-run --json`.

## Refresh model routing

Use `presetsDir` from `hj-team preset list --json`. `<presetsDir>/_models.md` logs model strengths, invocation, and observations; `_routes.json` controls launches. Models in Pi `enabledModels` and Claude Code `settings.json` join the catalog on their own (`syncedModels` in `hj-team routes --json`), and a Pi route written without `--provider` follows Pi's scope, so add `models` entries only to override a synced one or to list a model no harness setting names.

1. Verify locally available models/flags via `pi --list-models`, `agy models`, and CLI `--help`.
2. Check current dated benchmarks/community feedback against `<presetsDir>/_models.md`.
3. Update `_models.md` entries and `확인:` dates.
4. Present a `route: before -> after` table with affected roles from `hj-team routes` and get user approval before saving.
5. Set `reviewed` to today and pipe updated routing JSON to `hj-team routes save --stdin`.
6. Smoke-check one affected preset via `hj-team launch <id> --dry-run`.

## Override a preset for one project

Project overrides live in `docs/agent-presets/<preset>/` under the Git root (create only files with real content): `preset.json` (written only via `overlay save`; see [merge rules](references/schema.md#project-overlay)), `shared.md`, `roles/<role>.md`, and `tools/` (`tools/README.md`).

Global and overlay configs version independently (`v<baseVersion>.<version>`). When `overlay show` reports `outdated: true`, run `hj-team update-project <preset> --cwd <repo> --json` (add `--prune` after reviewing any `stale` rows; never deletes `orphanDocs`).

1. Read `hj-team overlay show <preset> --cwd <repo> --json` and edit its authored `mergedPreset`.
2. Pipe the full edited `mergedPreset` to `hj-team overlay save <preset> --cwd <repo> --merged --stdin --expected-global-sha <globalSha>` (add `--update --expected-sha <overlaySha>` when `overlaySha` is non-null).
3. For a broken overlay, fix `overlayPreset` and save without `--merged` using the same SHA guard, then re-read `overlay show`.
4. To remove an override, inspect `hj-team overlay remove <preset> --cwd <repo> --json`, confirm with the user, and rerun with `--yes --expected-plan <planSha>` (or `--config-only --yes --expected-plan <configPlanSha>` to keep docs).

### Web QA overlay

For QA roles (`qa` in ID or `ego-browser` / `ego-recorder` / `input-replay` skills), put project facts in `roles/web-qa.md` as needed: **Environment** (base URLs, server ID, discover live URLs via `hj-team servers --run <runId>`), **Login** (fixture pointer only, no secrets), **Journeys** (routes, steps, expected outcomes, evidence), **Browser checks** (`ego-browser`), **Recordings** (`ego-rec` IDs and `ego-rec test <automation.mjs>`), and **Gestures** (`input-replay` `scripts/replay.mjs` targets).

Keep at most one active `web-qa` role per machine across all runs because the shared ego browser's CDP/tabs collide.

## Ask the user without stopping

The user answers in the Decision Inbox (요청함), often hours later. Queue the question with the `team_human` MCP tool (CLI: `hj-team human add`), in a run or a standalone session, and keep working; never end a turn waiting for an answer in chat.

Queue a choice the user owns, whatever its importance. The `reason` is `preference` (taste, wording or design no evidence can settle), `scope` (what gets built or comes first), `authority` (money, outside commitments, deploys), `irreversible`, or `access` (their login, secret or permission). When a choice is reversible and the evidence already favors one option, take it and log it instead.

`whilePending: "proceed"` builds the recommended option now; `"hold"` stops only the part that depends on the answer. `authority`, `irreversible` and `access` always hold.

Read [Decisions](references/decisions.md) before your first `ask`, when an answer arrives, when the user answers in chat, or when an ADE report holds the question.

## Launch and coordinate a run

1. **Preview & launch**: preview with `hj-team launch <preset> --cwd <repo> [--roles a,b] --dry-run --json`, then launch with `--task "<goal>" [--with-servers] [--allow-harnesses <list>] [--allow-models <list>] [--no-dynamic-models] --json`. Keep an explicit subset scoped to the requested roles; never fill out a preset automatically. Default `--parent` is `$HC_TERMINAL_ID` (use `--no-parent` for human-monitored runs). Launched roles stay resident until `hj-team stop <runId>` or parent exit — reuse them via `hj-team send` instead of killing between tasks or spawning duplicate ad-hoc subagents. Check each role's `sent`/`reason` (partial success is not rolled back).
2. **Workflow & slice dispatch**: `launch` writes `runs/<runId>/PO.md` with the run's live stage graph.
   - Start new work at the analysis head when one is live, then split into small, independently verifiable slices via `hj-team send <writer> "<goal>" --accept "<observable check>" [--upstream S<n>] --run <runId>` (back-to-back slices queue automatically and start on the previous `ready`).
   - **Parallel throughput**: fan out independent slices and upfront read-only stages concurrently. On concurrent shared-checkout work, pass `--owns <globs> --strict-owns` on `send` and `--run <runId> -- <pathspecs>` on `ready`, split new modules from shared wiring, and isolate per-worker build dirs for focused checks; enable `worktree: true` when frequent overlaps justify disk cost (~15 GiB/role for Cargo).
   - Writers (and read-only artifact roles with `--accept`) finish a slice by running `hj-team ready S<n> "<summary>" [--artifact <path>] [--next-accept "<check>"] [--no-preview] --run <runId> [-- <pathspec>...]`. The CLI captures diffs/artifacts, resolves preview URLs, fans out to live `verify: true` roles (or 1:1 `paired` ordinals), auto-hands off to downstream `after` takers and live `reporter` roles, and notifies parent on `ready` and `settled` — no manual relay.
   - Verifiers reply per slice with `hj-team send <author> "<verdict + evidence>" --slice S<n> --verdict pass|fail --run <runId>`.
   - Add unlaunched preset roles via `hj-team launch <preset> --run <runId> --roles <role> --json`; import cross-preset roles via `hj-team spawn --run <runId> --from <preset>.<role> --json` (browse via `hj-team roles`); spawn raw ad-hoc specialists (`--id`, `--agent`) only when no preset role fits.
   - Close withdrawn, superseded, or directly resolved slices explicitly via `hj-team close <S#> "<reason>" --run <runId>` (plain `result` messages never close a slice; closing an active slice auto-dequeues the next queued slice).
3. **Live meter, context hygiene & fallback**:
   - `hj-team status [runId]` prints each role's inline `context%`/`turn` meter and open slices by default (`--all-slices` for full history); `hj-team servers --run <runId>` lists live URLs.
   - When a role's context becomes heavy or polluted (stale assumptions, looping, degraded output), replace it cleanly on the same model with curated context via `hj-team refresh <role> --run <runId> --context "<curated brief>" [--context-file <path>] [--no-resume] [--keep-tail] --json` (stages before swap; preserves worktree, edits, and servers; drops old history by default).
   - Dynamic models default on. `hj-teamd` handles reported quota failures. If still blocked, check `status` and use `hj-team fallback <role> --run <runId> --if-quota-at <address> --json` for that runner.
   - **Looper & measurement**: add optional `looper` (`--roles ...,looper`) for hands-on bottleneck fixes, guardrails, and wave meta checks; measure runs/baselines with `meta-audit`, `meta-sweep [--save]`, and `meta-ledger` (MCP `team_meta_audit`).
4. **Compaction resilience**: PO ownership persists across compactions. Run `hj-team po-brief` (or re-read `runs/<runId>/PO.md`) to re-hydrate live runs, roles, open slices, and human items. Automated hooks (`hj-team po-brief --hook claude|codex|agy`) ship in `hooks/hooks.json` and `extensions/hj-team-po.ts`.
5. **Decisions**: user-owned choices go to the queue ([above](#ask-the-user-without-stopping)); any role may queue one, and the PO can withdraw it. Route the rest by importance:
   - With live `advisor`: **0–3** PO · **4–8** `advisor` · **9–10** user.
   - Without `advisor`: **0–7** PO · **8–10** user.
   - Whoever settles a choice of importance ≥ 3 logs it once with `hj-team decision log` ([how](references/decisions.md#log-a-decision)).
6. **Disband**: `hj-team stop <runId>` stops and removes all live terminals and servers labeled for the run.
