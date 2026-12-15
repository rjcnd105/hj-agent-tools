# Glossary Map

## Contexts

- [Herdr Mods](./GLOSSARY.md): the `hj-*` panels and dialogs this repo adds to the Herdr app, and the settings that shape them
- [hj-desk](./crates/hj-desk/GLOSSARY.md): the app that joins tickets, branches, worktrees, pull requests and agents into work
- [hc-team](./skills/hc-team/GLOSSARY.md): multi-harness agent team orchestration, presets, runs, slices, leases, and verification routing

## Relationships

- **hj-desk → Herdr**: hj-desk never runs an agent itself. It asks Herdr to run and show one, and reads agent state back from Herdr. A Work Item's Worktree identifies its terminals; Start Work opens a tab in the Repository's Herdr space ([ADR 0003](./crates/hj-desk/docs/adr/0003-start-work-opens-a-herdr-tab.md)). "Space" means a Herdr space in both contexts; the top tab of hj-desk is a Desk.
- **Herdr Mods → hj-desk**: a panel mod that shows hj-desk data reads the Snapshot of a Desk. It keeps no copy of its own ([ADR 0001](./crates/hj-desk/docs/adr/0001-desk-core-owns-state.md)).
- **hc-team → Herdr**: hc-team spawns and addresses Role terminals through Herdr (`hc`), attaching run, role, preset, and parent labels so Herdr Mods can render live Run state.
- **Herdr Mods (`hj-team`) ↔ hc-team**: `hj-team` edits global Presets, project Overlays, and Routes that `hc-team` validates and executes, and reads live Run status from `hc-team` state and Herdr labels.
- **Herdr Mods (`hj-inbox`, `hj-team`, `hj-artifacts`) → hc-team and ADE**: all three show the same Decision Cards. A card's answer is stored once, by the store that asked: hc-team for a Human Need, ADE for a report's decision or form ([card contract](./skills/hc-team/references/contracts.md#5-decision-card-v1)).

## Words that differ between contexts

- **Project**: in Herdr Mods and hc-team, the repository a space or Run is working in. In hj-desk, the tickets that share a key prefix, such as `ABC` in `ABC-123`. An hj-desk Project is never a repository; hj-desk calls that a Repository.
- **Overlay**: in Herdr Mods, `hj-team`'s Project Data for one Project. In hc-team, the project-local file merged onto a global Preset at launch. Both refer to the same artifact from the UI and CLI sides.
- **Worktree**: in hj-desk, the folder holding one checkout of a Repository for a Work Item. In hc-team, an optional isolated git worktree or jj workspace created per Role inside a Run.
- **Decision**: in hc-team, a recorded choice inside a Run, whoever made it. In the Decision Inbox, a choice still waiting for or answered by a person. In an ADE report, the `::decision` block that asks for one.
- **Mailbox / Inbox**: in hc-team, the Mailbox is a Role's queue of deferred peer messages, read by agents. In Herdr Mods, the Decision Inbox is the person's list of Decision Cards. Never call the Decision Inbox a mailbox.
- **Agent**: in hj-desk, any coding agent terminal running in a Worktree. In hc-team, a live Role session inside a Run (idle or working on an assigned Slice).
