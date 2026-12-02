# Start Work opens a tab in the Repository's Herdr space

This decision supersedes [ADR 0002](./0002-work-item-is-a-herdr-space.md). A started Work Item is identified in Herdr by its Worktree folder. Start Work creates that Worktree first when needed, then opens a new tab in the Repository's Herdr space with the Agent in the Worktree folder. A read-only review found 12 spaces pinned by Repository or project and up to 23 tabs in one space; a space per Work Item would crowd the sidebar and disrupt the owner's space shortcuts.

## Consequences

- Match a local Herdr space by the Repository's main Worktree path. Prefer the active matching space, then the first match in sidebar order. If none matches, create a space at that path and leave its default shell tab in place. Leave the owner's existing space names, folders, order, and open spaces unchanged.
- Start Work labels the new terminal with `hj-desk.branch` and `hj-desk.tickets` and leaves Herdr unfocused. With no Herdr window, keep the labels-only terminal fallback.
- A Start across Repositories is one Start per Repository: a branch, a Worktree and a tab in each Repository's own Herdr space.
- Match a terminal to the deepest Worktree containing its working directory, regardless of its Herdr space or tab. Labels break ties; they do not override the folder. Terminals in spaces created under ADR 0002 still match without migration.
- Open in Herdr focuses a tab hj-desk opened for the Work Item, identified by its labels. Otherwise it focuses a terminal in the Worktree, preferring a selected tab and then the active space. Herdr exposes current selection, not focus history. If there is no matching terminal, offer Start instead.
