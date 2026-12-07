# Repository Guide

Monorepo of personal CLI tools, Herdr mods, `hj-desk`, and agent skills.

## Bounded contexts (read the matching glossary before editing)

- Multi-context index and term collisions: [GLOSSARY-MAP.md](./GLOSSARY-MAP.md)
- Herdr `hj-*` mods and shared UI helpers (`herdr/`): [GLOSSARY.md](./GLOSSARY.md)
- Native GPUI desktop app (`crates/hj-desk/`): [crates/hj-desk/GLOSSARY.md](./crates/hj-desk/GLOSSARY.md) and [crates/hj-desk/docs/adr/](./crates/hj-desk/docs/adr/)
- Multi-harness team orchestration (`skills/hc-team/`, `herdr/hj-team/`): [skills/hc-team/GLOSSARY.md](./skills/hc-team/GLOSSARY.md) and [skills/hc-team/references/contracts.md](./skills/hc-team/references/contracts.md)

## Module entry points

- `skills/hc-team/scripts/hc-team.mjs`: thin CLI entrypoint and public re-exports; domain modules live in `skills/hc-team/scripts/lib/` (`core`, `presets`, `runtime`, `workflow`, `projections`, `sim-ledger`, `lifecycle`, `slices`, `ops`) alongside `blackboard.mjs`, `broker.mjs`, `model-pool.mjs`, `meta-audit.mjs`, and `servers.mjs`.
- `herdr/hj-team/`: `model.js` re-exports pure domain models (`flow-model.js`, `live-model.js`, `runs-model.js`, `editor-model.js`); `main.js` renders the Herdr panel UI.
- `crates/hj-desk/`: read [crates/hj-desk/AGENTS.md](./crates/hj-desk/AGENTS.md) for crate ownership (`core/` owns domain state and persisted `Snapshot`; `providers/` owns external HTTP adapters; `app/` owns GPUI views and `Backend`). Place new pane tests in sibling `*_tests.rs` or `<pane>/tests.rs` files rather than growing inline `#[cfg(test)] mod tests`.
- `tools/<name>/`: upstream `git subtree` copies; pull upstream via `just tool-pull <name>` instead of editing here.
- `crates/hj-desk/vendor/`, `crates/hj-desk/e2e/.e2e/`, `herdr/hj-review/lezer/`, and lockfiles are excluded from default search via `.rgignore`; pass `--no-ignore` only when inspecting vendored code intentionally.

## Verification

- Structure, search surface, glossary links, and file-size ratchets: `node scripts/check-structure.mjs`
- `hc-team` CLI and daemon tests: `node --test tests/hc-team.test.mjs tests/hc-team-v2.test.mjs`
- Herdr mod tests: `node --test tests/herdr-mods/*.test.mjs`
- `hj-desk` workspace (run inside `crates/hj-desk/`): `cd crates/hj-desk && cargo fmt --all -- --check && cargo clippy --offline --locked --workspace --all-targets -- -D warnings && cargo test --offline --locked --workspace`
- Build and install targets live in [justfile](./justfile).

## Structural invariants

- Keep first-party source files within the line and inline-test budgets enforced by `node scripts/check-structure.mjs`.
- Split along real domain or write-set boundaries so concurrent agents do not serialize on one file; avoid single-caller forwarding wrappers.
- Update the context glossary when introducing or renaming a domain term.
