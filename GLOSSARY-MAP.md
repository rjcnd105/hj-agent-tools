# Glossary Map

## Contexts

- [Herdr Mods](./GLOSSARY.md): the `hj-*` panels and dialogs this repo adds to the Herdr app, and the settings that shape them
- [hj-desk](./crates/hj-desk/GLOSSARY.md): the app that joins tickets, branches, worktrees, pull requests and agents into work

## Relationships

- **hj-desk → Herdr**: hj-desk never runs an agent itself. It asks Herdr to run and show one, and reads agent state back from Herdr. A Work Item's Worktree identifies its terminals; Start Work opens a tab in the Repository's Herdr space ([ADR 0003](./crates/hj-desk/docs/adr/0003-start-work-opens-a-herdr-tab.md)). "Space" means a Herdr space in both contexts; the top tab of hj-desk is a Desk.
- **Herdr Mods → hj-desk**: a panel mod that shows hj-desk data reads the Snapshot of a Desk. It keeps no copy of its own ([ADR 0001](./crates/hj-desk/docs/adr/0001-desk-core-owns-state.md)).

## Words that differ between contexts

- **Project**: in Herdr Mods, the repository a space is working in. In hj-desk, the tickets that share a key prefix, such as `ABC` in `ABC-123`. An hj-desk Project is never a repository; hj-desk calls that a Repository.
