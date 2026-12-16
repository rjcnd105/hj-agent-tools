# hj-desk

The app that shows one person's tickets, branches, worktrees, pull requests and agents as one list of work, and starts and follows that work from one window.

## Language

### Where work is asked for

**Desk**:
One context of work, such as an employer or a personal account, shown as one top tab. It groups that context's **Trackers**, **Projects** and **Views**, the **Repositories** it shows, and its **Automation**.
_Avoid_: workspace, profile, account. Use [Herdr space](#who-does-the-work) only for Herdr's own grouping.

**Tracker**:
One connected account of a ticket service, such as a Jira site or a Linear workspace, where a **Desk**'s **Tickets** live.
_Avoid_: Issue tracker, provider, board, backlog

**Project**:
The **Tickets** of one **Tracker** that share a key prefix, such as `ABC` in `ABC-123`, together with the workflow they follow.
_Avoid_: Repository, board, team, prefix

**Ticket**:
One piece of requested work in a **Project**, known by its key, such as `ABC-123`.
_Avoid_: Issue, task, card, story

**Ticket Body**:
The text, formatting and attachments in a **Ticket** description or comment.
_Avoid_: Raw markup, description (when comments are also meant)

**Status**:
One named step in a **Project**'s workflow. The same name in another **Project** is a different Status.
_Avoid_: State, column, stage

**View**:
A saved **Ticket** query on one **Tracker**, shown as one tab inside its **Desk**.
_Avoid_: Filter, saved search, board, list

### Where work is done

**Repository**:
A git repository on this machine where the **Tickets** of some **Projects** are worked on. A **Desk** shows the ones it lists.
_Avoid_: Project, repo, codebase, checkout

**Active Repository**:
The one **Repository** of a **Desk** that the Repository toolbar controls, the Graph and Repository-wide commands act on. Selecting something inside another **Repository** makes that one active.
_Avoid_: Current repository, selected repository, toolbar repository

**Forge**:
The service that hosts a **Repository**'s pull requests.
_Avoid_: Git host, remote, provider, origin

**Work Item**:
One branch of a **Repository** seen whole: its **Tickets**, pull requests, and any **Worktree** with its **Agents** and **Servers**. In Herdr, the **Worktree** folder identifies the Work Item, including when the **Worktree** has no branch.
_Avoid_: Task, job, workstream, branch (when the whole is meant)

**Multi-ticket Branch**:
A branch whose name carries more than one **Ticket** key, so that one **Work Item** serves all of those **Tickets**.
_Avoid_: Combined branch, batch branch, epic branch

**Branch Summary**:
The English words after the **Ticket** keys in a branch that Start Work creates. An **Agent**'s one-shot form writes them from the **Tickets**' titles and descriptions; without its answer, the first **Ticket**'s title stands in.
_Avoid_: Branch title, branch description

**Worktree**:
A folder that holds one checkout of a **Repository**. A **Work Item** has at most one.
_Avoid_: Checkout, working copy, clone, workspace

**Draft**:
A **Worktree**'s uncommitted state, including untracked files, seen as one commit whose parent is HEAD.
_Avoid_: WIP, working copy, stash, staged changes

**Staged**:
The part of a **Draft** that differs between HEAD and the Git index. **Unstaged** changes to the same file stay out of the commit.
_Avoid_: Full diff, selected files

**Unstaged**:
The part of a **Draft** that differs between the index and the files in the **Worktree**, including untracked files.
_Avoid_: All changes, untracked files (when tracked edits are included)

**Start Work**:
The one step that turns chosen **Tickets** into **Work Items**: in each chosen **Repository** a branch, and by choice a **Worktree**, a **Server** and an **Agent**. Started from a branch in the Graph, Worktrees or Work, it keeps that branch, gives it a **Worktree** if it has none, and takes its **Tickets** from the branch name.
_Avoid_: Create branch, kick off, begin, check out

**Filter**:
The live text query of a **Desk** that narrows its **Tickets**, its **Work Items** and refs, and its pull requests across every **Repository** in the **Desk**, in memory and without changing the selection. It does not filter Detail or the Graph, which keeps its own per-**Repository** filters.
_Avoid_: Search, global filter, Graph filter, View (a **View** is a saved **Ticket** query on a **Tracker**)

### Who does the work

**Terminal**:
One program that Herdr runs and reports on. It is an **Agent** when it reports a status, and a **Server** when it advertises a URL.
_Avoid_: Pane, process, session, shell

**Agent**:
A coding agent at work in a **Worktree**. Herdr runs it and shows it; hj-desk asks for it and follows its status. A member of an hc-team run works for the **Agent** that leads it, so a **Ticket** offers only the leading **Agent**.
_Avoid_: Bot, assistant, worker, session

**Server**:
A development server running in one **Worktree**, with a port and a URL of its own.
_Avoid_: Preview, service, instance, dev process

**Herdr space**:
A group of **Herdr tabs** rooted at one folder. The **Repository**'s Herdr space is rooted at its main **Worktree**. "Space" alone always means this.
_Avoid_: Desk, workspace, project, folder

**Herdr tab**:
A tab inside a **Herdr space** that contains one or more **Terminals**. A terminal in the tab can work in a different **Worktree** from the space's root.
_Avoid_: Space, pane, Work Item

**Context Packet**:
The short text an **Agent** receives when work starts: the **Tickets**, the branch, the **Worktree**, the pull request and the tools it may use.
_Avoid_: Prompt, briefing, task, instructions

**Git with Agent**:
An **Agent** started on one branch for one git task, such as a rebase or a cleanup. Its **Context Packet** is the Graph around the branch, its base and upstream, and the **Worktree** status, read just before the start, so the **Agent** does not survey the **Repository** again.
_Avoid_: Start in Herdr, git assistant, git packet

### Keeping it true

**Activity**:
One action hj-desk carries out for a person, including its wait in the queue. Starting or removing a review is an Activity; the **Agent**'s own work and a **Refresh** are not.
_Avoid_: Job, task, operation, process, progress

**Automation**:
A **Status** move hj-desk makes on its own when work on a **Ticket** reaches a known point: work starts, its pull request opens, or its merge is deployed. Each **Project** names the **Status** for each point.
_Avoid_: Workflow, trigger, hook, bot

**Deploy Rule**:
The **Automation** for the third point: when a chat channel says a branch was deployed, the **Project**'s **Tickets** merged into that branch move to a named **Status**.
_Avoid_: Release rule, deploy hook, channel rule, watcher

**Snapshot**:
Everything hj-desk knows about one **Desk** at one moment. The window draws from it and asks no service while drawing.
_Avoid_: State, cache, model, store

**Summary**:
The right-side feed of recent **Ticket** and **Repository** pull request activity across one or all **Desks**, newest first. Selecting an item opens its Ticket or pull request in **Detail**.
_Avoid_: Activity log (commands and **Automation**), Needs you (**Agent** attention), Timeline, Inbox

**Refresh**:
One renewal of the **Snapshot**, as wide as the change that caused it: local state only, the services as well, or the settings and connections too.
_Avoid_: Reload (for every kind), sync, poll, update
