# One Work Item is one Herdr space

**Superseded by [ADR 0003: Start Work opens a tab in the Repository's Herdr space](./0003-start-work-opens-a-herdr-tab.md).**

The owner works in the Herdr app all day, and hj-desk has to feel like part of it. So Start Work makes one Herdr space whose folder is the Work Item's Worktree, or selects that Herdr space when it already exists. The folder is the identity on both sides: the agents in that Herdr space are the Work Item's Agents, and starting twice never makes a second Herdr space.

## Considered Options

- **Terminals with labels only.** hj-desk did this first: it started each agent as a bare Herdr terminal and tied it to its branch with labels. It was dropped because the work then had no place in the Herdr window. The owner had to find the right terminals by hand, and nothing grouped a ticket's agents.
- **One Herdr space for all of hj-desk, one tab per Agent.** It keeps the Herdr sidebar short. It was dropped because a Herdr space has one folder, so agents of different Worktrees would share a folder that belongs to none of them, and the sidebar would no longer show which work is live.

## Consequences

- A Work Item needs a Worktree before it can have a Herdr space, so Start Work creates the Worktree first.
- A Work Item matches a Herdr space by folder alone. Moving a Worktree breaks the match until work is started again.
- Bare terminals with labels remain only as the fallback for when no Herdr window is open.
