# hj-team preset schema v1

[Shared contracts](contracts.md) define the wire format. Run `hj-team schema` for the machine-readable schema or pipe a complete preset to `hj-team preset validate --stdin`. Validation failures point to the field with a JSON Pointer and a message.

## Preset fields

| Field | Required | Type and constraints | Default |
| --- | --- | --- | --- |
| `schemaVersion` | Yes | Integer `1`. | — |
| `id` | Yes | String matching `/^[a-z0-9][a-z0-9-]{0,31}$/`. | — |
| `version` | No | Integer ≥ 1; the global preset version. `hj-team preset save --update` bumps it when the content changes, so do not edit it by hand. | `1` when absent |
| `name` | Yes | Non-empty string, at most 80 characters. | — |
| `description` | No | String, at most 400 characters. | `""` |
| `po` | No | String, at most 1500 characters. Preset-specific operating protocol for the parent (PO) agent; launch prints it in `PO.md` under `## Preset PO protocol` and in the parent launch notification. | — |
| `preview` | No | Object `{ url?: "http(s)://..." }` (conventionally set in project overlay). | — |
| `servers` | No | Array of server objects. | `[]` |
| `roles` | Yes | Array of 1–12 role objects. | — |

The root must be an object. Unknown top-level keys are rejected. Built-in seeds live in `presets/<id>.json`. The global user store resolves to `HERDR_MOD_HJ_TEAM_DIR` when set and non-empty, else `HJ_TEAM_PRESETS_DIR` for compatibility, otherwise `~/.herdr/hj-team` (folder-linked from `files/workspace/.herdr` in `nix-dots`). Each preset is stored as `<id>.json`.

### Server fields

| Field | Required | Type and constraints | Default |
| --- | --- | --- | --- |
| `id` | Yes | String matching `/^[a-z0-9][a-z0-9_-]{0,15}$/`; unique among servers. | — |
| `command` | Yes | Non-empty array of non-empty strings. | — |
| `cwd` | No | Relative path string without `..` segments. | `"."` |

### Role fields

| Field | Required | Type and constraints | Default |
| --- | --- | --- | --- |
| `id` | Yes | String matching `/^[a-z0-9][a-z0-9_-]{0,23}$/`; unique among roles and not `"parent"`. | — |
| `title` | Yes | Non-empty string, at most 60 characters. | — |
| `route` | One of `route` or `command` | String matching `/^[a-z0-9][a-z0-9-]{0,31}$/`; names a key in `<presetsDir>/_routes.json`. | — |
| `command` | One of `route` or `command` | Non-empty array of non-empty strings; literal argv escape hatch. | — |
| `default` | No | Boolean; whether the role is selected when no explicit role list is given. | `true` |
| `readOnly` | No | Boolean; instructs the role to work read-only. | `false` |
| `verify` | No | Boolean; `true` marks a review role (replies `--verdict pass|fail` and settles slices); `false` marks a work role. | `false` |
| `after` | No | Array of same-preset non-verify role IDs whose slices this role receives (`verify: true` reviews them, empty = all writable roles; `verify: false` takes over passed/ready slices as new slices; must form a DAG). | `[]` |
| `scalable` | No | Boolean; allows launching `1..N` instances (`--roles <id>=<N>`). | `false` |
| `paired` | No | Boolean or bundle ID string (`/^[a-z0-9][a-z0-9_-]{0,23}$/`); `true` binds instances 1:1 by ordinal to the single `scalable` target in `after` (requires `scalable: true`, `after.length === 1`). A string binds 2+ `scalable` roles into a peer 1:1 co-scaled bundle without requiring `after` (co-scales on launch/scale-out and pairs `send`/`ready` strictly by ordinal). | `false` |
| `worktree` | No | Boolean; creates an isolated `jj workspace` or `git worktree` per role instance. | `false` |
| `ownServer` | No | Boolean; runs dedicated `preset.servers` per role instance with distinct ports. | `false` |
| `skills` | No | Array of non-empty strings. Skill existence is not checked. | `[]` |
| `tools` | No | Brief hints. `@review-tools` selects available search commands for the checkout; `@project-checks` lists installed `_check.mjs` and existing package checks. Other strings are literal. | `[]` |
| `owns` | No | Array of non-empty strings specifying the role's scope. | `[]` |
| `talksTo` | No | Array of role IDs in the same preset, excluding the sender's own ID. | `[]` |
| `checkpoints` | No | Array of non-empty strings specifying observable checks. | `[]` |
| `instructions` | Yes | Non-empty string. | — |

Each stored role must set exactly one of `route` and `command` (`oneOf`). For any argv, use an executable basename and one JSON string per argument, including any model and effort flags. Launch resolves the executable to an absolute path and ensures `--no-daemon` for `codex`. For token discipline, keep 2–3 default-enabled roles, with optional specialists set to `"default": false`. The 2–3 role guideline is not a schema limit. `owns`, `readOnly`, `skills`, and `checkpoints` are brief directives, not sandbox enforcement. `talksTo` is routing guidance; `parent` remains a special send target, not a role ID. Roles with `route: "looper"` or `id: "looper"` (`verify: false`) run as continuous optimization loops alongside the pipeline: they do not enter analysis intake, do not auto-trigger `after: []` verifiers or `reporter`, and receive the looper brief workflow.

## Model routing file

`<presetsDir>/_routes.json` is a companion file, not a preset. Its Schema v1 object has `schemaVersion: 1`, a `reviewed` date string (`YYYY-MM-DD`), an optional `models` catalog object, and a `routes` object keyed by route name (same pattern as `role.route`).

Each entry in `models` defines a curated model selectable in the Launch modal and fallback resolver: `harness` (`claude`, `pi`, `agy`, `codex`, ...), `command` (base argv; may contain `{effort}`), optional `effortFlag` (`--effort`, `--thinking`), `efforts` (supported effort levels), `readOnlyArgs` (e.g. `["--exclude-tools", "edit,write"]`, `["--disallowedTools", "Edit,Write,NotebookEdit"]`, `["--sandbox", "read-only"]`), `tier` (integer ≥ 1), and `note`. When a role's primary argv or `route.readOnly` enforces CLI tool restrictions, fallback requires the replacement to preserve `readOnlyArgs` (candidates without enforceable read-only flags are skipped).

Synced models join the catalog without being written to this file: Pi `enabledModels` (from `$PI_CODING_AGENT_DIR` or `~/.pi/agent/settings.json`; glob entries are skipped) and the full `claude-*` IDs in Claude Code's `model`, `fallbackModel`, `modelSettings`, and `*MODEL` env values (from `$CLAUDE_CONFIG_DIR` or `~/.claude/settings.json`; aliases such as `opus` are skipped). A Pi model is identified as `provider/model`, whether its argv says `--provider p --model m` or `--model p/m`, so a `models` entry whose command selects the same model replaces the synced one. A bare name (`gpt-6.2-sol`) in a fallback `model`, `--allow-models`, or `--exhausted` names that model on every provider, in catalog order. A Pi route or fallback `command` with a bare `--model` and no `--provider` is bound at load to the provider of the first synced Pi model with that name; one with `--provider` stays pinned. `routes save` rejects a fallback `model` that names no synced, declared, or routed model; loading does not, so dropping a model from a harness's settings never breaks loading.

Each route has a `command` (non-empty array of non-empty strings), optional `why` string, optional `readOnly` boolean, and optional `fallbacks` array (`{ model, effort?, command?, note? }`) used in order when the primary model/harness is excluded via `launch --allow-harnesses`/`--allow-models` or rotated mid-run via `hj-team fallback`.

```json
{
  "schemaVersion": 1,
  "reviewed": "2026-11-21",
  "routes": {
    "implement": { "command": ["pi"], "why": "Use the locally configured implementation model." }
  }
}
```

Preset save and validation reject an unknown route at `/roles/<i>/route` and list available names. In the resolved views from `hj-team preset list` and `hj-team preset get <id> --merged`, a routed role keeps its `route` and gains a resolved `command` (or a `routeError` if unknown). Use the raw preset for editing; the resolved view is not the stored schema.

See [Shared contracts §1](contracts.md#1-preset-json-schema-v1) for the `hj-team routes [--json]` output and `hj-team routes save` flags. `<presetsDir>/_models.md` records the evidence behind assignments; it is not parsed as configuration.

## Project overlay

The overlay folder is `docs/agent-presets/<id>/` relative to the Git root, or the specified working directory outside Git. `shared.md` and `roles/<role-id>.md` provide project context; `tools/` holds project-local executable helpers. Field overrides go in the partial `preset.json`:

- `name`, `description`, and `po` replace the global values if present.
- `preview` merges by key. Use `null` to delete an inherited `description`, `po`, `preview`, `servers`, a key inside `preview`, or a field of an inherited role. A new role and a replacement server must be valid without null markers.
- `servers` merge by ID. A matching entry replaces the whole server; a new entry appends it. `{"id":"x","remove":true}` removes server `x`.
- `roles` merge by ID. A matching entry shallow-merges its fields; a new entry appends a role. Within a role, `command`, `skills`, `tools`, `owns`, `after`, `talksTo`, and `checkpoints` replace their arrays rather than concatenating them. Use `[]` to clear an optional array. `{"id":"x","remove":true}` removes role `x`; `"default": false` keeps it available for explicit selection.
- An overlay role may set `route` or `command`, never both. Setting `route` removes the inherited `command`; setting `command` removes the inherited `route`. Setting neither leaves the base selection intact.
- `version` and `baseVersion` are overlay bookkeeping, not preset fields: `baseVersion` records the global preset version the override was last synced with, and `version` counts the override's revisions since then; together they read `v<baseVersion>.<version>`. Neither changes the merged preset; `overlay save` and `update-project` maintain them.
- `id`, `schemaVersion`, and inherited role/server order are fixed. New rows follow surviving inherited rows. `overlay save --merged` rejects a target that cannot be represented in that order.
- The merged preset is revalidated before launch. Remove references to deleted roles from other roles' `talksTo` and `after` arrays in the same overlay. A newly appended role or a replaced server still needs all required fields.

## Complete examples

These examples use route names from the built-in `presets/_routes.json`.

### Implementation and review (shared routes)

```json
{
  "schemaVersion": 1,
  "id": "implementation-review",
  "name": "Implementation and Review",
  "description": "코드 변경을 구현하고 독립 리뷰를 받을 때. 기본: 개발, 리뷰.",
  "roles": [
    {
      "id": "dev",
      "title": "Developer",
      "route": "implement",
      "owns": ["src/**", "tests/**"],
      "talksTo": ["reviewer"],
      "checkpoints": ["The focused tests exit 0."],
      "instructions": "Implement the task within your owned paths, pass the focused tests, then submit with `hj-team ready`, which sends the diff to the reviewer."
    },
    {
      "id": "reviewer",
      "title": "Reviewer",
      "route": "deep-review",
      "readOnly": true,
      "verify": true,
      "instructions": "Inspect the diff and test evidence. Report findings with file paths and line numbers."
    }
  ]
}
```

### Web QA squad (literal command for an optional role)

The accessibility specialist pins its own Codex argv so its read-only sandbox does not depend on a shared route.

```json
{
  "schemaVersion": 1,
  "id": "web-feature-squad",
  "name": "Web Feature Squad",
  "description": "웹 기능을 구현하고 브라우저에서 검증할 때. 기본: 개발, Web QA, 코드 리뷰. 선택: 접근성 점검. 서버: bun dev.",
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
      "route": "implement",
      "default": true,
      "readOnly": false,
      "skills": [],
      "owns": ["src/**"],
      "talksTo": ["web-qa", "reviewer"],
      "checkpoints": ["typecheck 통과", "관련 단위 테스트 통과"],
      "instructions": "할당된 기능을 구현하고 단위 테스트를 통과시킨 뒤 `hj-team ready`로 제출한다. web-qa와 reviewer에는 자동으로 전달된다."
    },
    {
      "id": "web-qa",
      "title": "Web QA",
      "route": "browser-qa",
      "default": true,
      "readOnly": true,
      "verify": true,
      "skills": ["ego-browser", "ego-recorder", "input-replay"],
      "talksTo": ["dev"],
      "checkpoints": [
        "The project overlay's required browser journeys pass.",
        "Gesture replay reports the expected final item with no missed input."
      ],
      "instructions": "Read the project QA overlay, discover the live server URL for this run, and report journey and gesture evidence."
    },
    {
      "id": "reviewer",
      "title": "Reviewer",
      "route": "deep-review",
      "default": true,
      "readOnly": true,
      "verify": true,
      "instructions": "Review the frontend diff for regressions and report findings with file paths and line numbers."
    },
    {
      "id": "a11y",
      "title": "Accessibility Specialist",
      "command": ["codex", "-s", "read-only"],
      "default": false,
      "readOnly": true,
      "verify": true,
      "checkpoints": ["Keyboard focus reaches and leaves each new control in order."],
      "instructions": "Audit keyboard navigation and focus in the changed flows. Report the steps to reproduce each finding."
    }
  ]
}
```
