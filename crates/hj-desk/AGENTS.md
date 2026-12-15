# hj-desk

An app in Rust (GPUI through gpui-kit) that joins tickets, branches, worktrees, pull requests and agents into one list of work.

Read [GLOSSARY.md](./GLOSSARY.md) before you name a type, a label or a setting. It fixes each word and lists the words to avoid.

A **Desk** is the top tab (`config::Desk`). A **Herdr space** is `herdr::Space`. The GPUI window type is `HjDesk`; `app/src/desk*` keeps its module paths because they organize the Desk UI.

## Crates

| Crate | Owns | Boundary |
| --- | --- | --- |
| `core/` (`hj-desk-core`) | Domain types, every action as data, git and Herdr commands, the settings file, the stored Snapshot | No UI, no HTTP. A service is a trait here: `TicketProvider` in `ticket.rs`, `Forge` in `forge.rs`. |
| `providers/` (`hj-desk-providers`) | One file per service: `jira.rs`, `linear.rs`, `bitbucket.rs`, `github.rs`, `slack.rs`. Sign-in in `connect.rs`, keychain in `secret.rs`. | Every request goes through the `Http` trait in `http.rs`. |
| `app/` (`hj-desk`) | The window: `Backend` and `Snapshot` in `src/model.rs`, the panes in `src/desk/`, the demo in `src/demo.rs` | Drawing reads the `Snapshot` and calls no service. |

## Data flow

```
config.json → Config → Backend → model::load → Snapshot → panes
```

- `core/src/config.rs` reads the settings file into `Config`: Desks, their Trackers, Projects and Views, and the Repositories. Saves use `desks`; reads also accept the legacy `spaces` key. The CLI uses `hj-desk desk` and `--desk`.
- `app/src/model.rs` builds `Backend` from `Config`: a command runner, the Trackers (`providers::trackers`) and one Forge per Repository (`providers::forge`).
- `model::load(config, backend, prs)` returns one `Snapshot`. `core/src/workitem.rs` derives the Work Items inside it from branches, Worktrees, pull requests and Herdr terminals. Work Items are derived on each load and stored nowhere else.
- The panes in `app/src/desk/` (`tickets.rs`, `work.rs`, `graph.rs`, `detail.rs`) draw from `HjDesk.snapshot`.
- `HjDesk::refresh(RefreshKind)` in `app/src/desk.rs` renews the Snapshot off the UI thread. `Keep` re-reads local state, `Fetch` also asks the services, `Reload` also re-reads the settings and connections.
- Summary items use `core/src/feed.rs`; `model::feed::load_feed` runs bounded read-only work separately after Ticket Views and pull requests settle, with no timer.
- The Snapshot is saved to `<state_dir>/snapshot/<desk-slug>.json` through `core/src/store.rs`, so the next launch opens on it. Names that normalize to a different slug include a stable hash suffix. Events ask for a Refresh: `core/src/watch.rs` reports git changes, and `core/src/herdr/events.rs` reads Herdr's agent events.

## Actions

Every action a person can take is data in `core/src/action.rs`. The app only shows it and runs it.

```
pane → Target → action::menu → MenuItem → action::plan → Vec<Step> → exec::run
```

- `Target` is the thing acted on: a Ticket, a branch, a commit, a Worktree, a pull request, an Agent and so on.
- `menu(target, env)` lists the `MenuItem`s for it. An id is `noun.verb`, or `noun.verb:parameter`. An item may carry a form, a confirmation or a disabled reason.
- `plan(id, target, answers, env)` turns one item into `Step`s: a command, a `TicketOp`, a `ForgeOp` or a `ViewOp`.
- `core/src/exec.rs` runs the steps. A `TicketOp` goes to the Tracker that owns the Ticket's Project; a `ForgeOp` goes to the Repository's Forge.
- `HjDesk::invoke` in `app/src/desk/menus.rs` joins the two. Context menus and the command palette read `action::menu`, so a new item appears in both with no UI change.

An action names a `Target` and an operation, never a service. One id serves every Tracker: `ticket.comment` plans `TicketOp::Comment`, and `exec` calls `TicketProvider::add_comment` on whichever Tracker owns the Ticket.

### Add an action

1. In `menu()`, add the item under its `Target` arm: `m.add("noun.verb", "Label…")`, with `.ask(fields)` for a form.
2. In `plan()`, add the arm that returns its `Step`s.
3. If it needs a new side effect on a service, add a `TicketOp` or `ForgeOp` variant, handle it in `exec.rs` (`run_one` and `describe`), add the method to the trait, and implement it in `core/src/fixture.rs` and in each provider file.
4. Add a test in `core/tests/actions.rs`. Its harness makes a temp git repository and in-memory Tickets and pull requests, then `desk.ok(&target, "noun.verb", answers)` runs the action for real.
5. For each provider method you added, add a test in that provider file's `mod tests` (see the next section).

Two tests guard the list itself: `every_offered_item_has_a_plan` in `core/tests/actions.rs`, and `core/tests/parity.rs`, which checks `docs/parity/map.tsv` against the action ids.

## Add a tracker or a forge

1. Add the variant to `Tracker` or `ForgeRef` in `core/src/config.rs`.
2. Add `providers/src/<service>.rs` and implement `TicketProvider` or `Forge` over `&dyn Http`.
3. Wire it in `providers/src/lib.rs`: `ticket_provider` for a Tracker, `forge` for a Forge.
4. Add its sign-in to `providers/src/connect.rs`. A token is stored in the keychain only after the service accepts it.
5. Test it in the file's `mod tests` with `http::testing::Fake`: give it the canned answers, call the method, then assert the requests in `fake.calls()`. `linear.rs` and `jira.rs` show the shape; for example `comments_and_assignment_use_issue_and_viewer_ids` proves the Linear comment request.

## Performance invariants

Check these before marking a slice ready (recurring `perf-reviewer` findings):

- Never scan all repos/branches/items or rebuild large strings on GPUI repaint or per-keystroke paths; precompute/index on Snapshot refresh or selection change only.
- Bound every in-memory cache (LRU/FIFO cap) and never cache transient network/5xx/timeout errors as permanent misses.
- Keep heavy bodies (review comments, diff payloads, inline attachments) lazy-loaded on demand; do not eager-load them on startup or across hidden rows.
- Keep idle tick / background refresh work at zero when nothing changed (ADR 0001).

## Checks

Run from the repository root. All three must pass before you report.
Use `RUSTUP_TOOLCHAIN=1.100.1` from outside `crates/hj-desk`, where rustup cannot see its `rust-toolchain.toml` pin.

```sh
cargo test --offline --manifest-path crates/hj-desk/Cargo.toml --workspace
cargo clippy --offline --manifest-path crates/hj-desk/Cargo.toml --workspace --all-targets
rustfmt --edition 2024 --config-path crates/hj-desk <each file you touched>
```

Clippy must print no warning. Format only the files you touched. UI tests in `app/` use `#[gpui_kit::test]`.

For a gpui-kit API, read its source under `~/.cache/hj-desk/gpui-kit`. UI spacing lives in [.interface-design/system.md](./.interface-design/system.md).

## Demo and e2e bundle

- `--demo` (or `HJ_DESK_DEMO=1`) opens the app on in-memory Trackers, Forges and a sandbox git repository. It calls no live service.
- `sh crates/hj-desk/e2e/bundle.sh` builds `crates/hj-desk/e2e/build/HjDesk.app` with its own bundle id, apart from the installed app. `npm test` in `crates/hj-desk/e2e` builds it and runs `tests/*.e2e.ts` against `--demo`.
- The e2e MCP server is opt-in. From the repository root, start `claude --mcp-config crates/hj-desk/e2e/mcp.json`. Do not register it in a root `.mcp.json`: the repository root is also the Claude plugin root, so that file ships to every project.
- To try real settings safely, pass a throwaway file: `--config <path>` or `HJ_DESK_CONFIG=<path>`.
- The installed app in `~/Applications` and `~/.config/hj-desk/config.json` belong to the owner. Leave both alone; build and run only the e2e bundle.

## Trackers and forges of an employer are read-only

A Desk may point at an employer's tracker, forge or chat. From an agent session, only read from them. Exercise every write path (a Status move, a comment, an assignment, a branch push, a pull request, a merge, a chat message) on one of these three:

- the in-memory fixtures in `core/src/fixture.rs`,
- the `--demo` mode,
- a throwaway git repository under a temp dir.

If a check seems to need a live write, stop and ask the owner.

## Decisions

Read these before you change how state is kept or how work starts.

- [ADR 0001](./docs/adr/0001-desk-core-owns-state.md): one persisted Snapshot per Desk, renewed by events. Read it before you add a cache, a timer or a second client.
- [ADR 0003](./docs/adr/0003-start-work-opens-a-herdr-tab.md): Start Work opens a tab in the Repository's Herdr space. Read it before changing Start Work, Open in Herdr, or how terminals match Work Items.
