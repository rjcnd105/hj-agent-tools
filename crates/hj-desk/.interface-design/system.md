# hj-desk interface system

The values in this file win over values in briefs or older code. When code and
this file disagree, the code is the defect. Units are logical px at rem = 16; a
GPUI spacing step is 4 px (`p_1` = 4, `p_3` = 12, `h_6` = 24, `h_10` = 40).

## Intent

- **Who.** One developer between a Jira ticket, a git branch, an agent terminal
  and a pull request. They open hj-desk to see what moved and to take the next
  step on one item, many times a day.
- **Task.** Find the item, read its state, act on it. The selected item and its
  state lead; chrome and counts follow.
- **Feel.** A calm, tight workbench in the spirit of Linear: dense rows, quiet
  borders, one accent per state, nothing that shifts when data arrives.

## Foundations

**Base unit: 4 px.** Use it for pane and control spacing. Compact row pitch,
chips and hairlines are specified separately. Work takes its type and density
cues from the Herdr sidebar; room for actionable controls sets its row pitch.

| Density step | Value | Use |
| --- | --- | --- |
| micro | 4 | icon to label, chip to chip, label to its control |
| control | 8 | between cells in a row, between buttons, cell padding in the graph |
| panel | 12 | pane content inset, card padding, between fields |
| section | 16 | dialog padding, between groups inside a scroll view, body to footer |
| major | 24 | between unrelated blocks in a reading view (rare) |

**Depth: borders only.** Panes, headers, cards and lists separate with a 1 px
`theme.border` line. No shadows on panes or cards; the kit's own overlay shadow
on dialogs, menus and the palette stays as it is. Selection and hover use the kit
list background, never a border.

**Radius.** `theme.radius` for buttons, inputs, chips and list rows;
`theme.radius_lg` for dialogs, the palette and setup cards. Do not mix
`rounded_md` and theme radii in one component.

**Type.** Keep rem at 16 independently of the two Desk font sizes. The roles
are shared from `desk.rs`.

| Role | Size / weight / colour |
| --- | --- |
| Pane, card and Detail titles | 11 (`UI_FONT`) / 600 / foreground |
| Interface labels, reading text and row primary | 11 (`UI_FONT` / `ROW_FONT`) / 400 / foreground; branch names and paths in mono |
| Row meta, counts, ages, hashes and chips | 10 (`ROW_META_FONT`) / 400 / muted unless state-coloured |
| Section label (Description, Commits) | 10 / 600 / muted |
| Field label | 10 / 500 / muted |
| Popup and context menu items | 11 / 400 / foreground |
| Overlay text: palette rows, dialog body, inputs and buttons inside a dialog | 12 / 400 / foreground |
| Dialog title | 13 / 600 / foreground |
| Tooltip | 11 / 400; shortcut 10 / muted |

Popup and context menus use the same 11 px text as the rows they open from.
The palette and dialogs use 12 px for reading and input. No text in the app
is larger than 13. A kit default of 14 (`text_sm`) or 16 is a defect wherever
it shows.

**Kit control text scale.** In `vendor/gpui-component/src/sizing.rs`,
`input_text_size`, `button_text_size`, and `table_cell_size` default both
`Size::Small` and `Size::Medium` to `text_sm()` (14 px). Because `Size` is
context-free, patch `sizing.rs` monotonically once (bundled into S97 and
recorded in `HJ-DESK-PATCHES.md`):

- `Size::XSmall` → `px(10.)` (`ROW_META_FONT`)
- `Size::Small` → `px(11.)` (`UI_FONT` — fixes every pane `Input`, `Textarea`, `Checkbox::small()`, `Button::small()`, and `Select` at once)
- `Size::Medium` → `px(12.)` (`OVERLAY_FONT` — matches dialog/overlay controls and buttons)
- `Size::Large` → `px(13.)` (`DIALOG_TITLE_FONT` — ceiling 13 px; zero 14/16 px defaults anywhere)

In overlays that use compact `Checkbox::small()` (14 px box), pass
`.text_size(px(12.))` when pairing with `Medium` overlay inputs, or keep the
form's controls uniformly `Small` (11 px).

**Tabular numbers.** Every dynamic figure — counts, badge numbers, PR counts,
ahead/behind (`↑1 ↓2`), ages, timestamps, and commit hashes — uses tabular
figures (`FontFeatures::tnum`) so columns never jitter when data refreshes.

Weight and colour carry hierarchy before size. Never use regular weight for a
title.

**Text overflow.** Rows never wrap. Every variable text in a row is
`flex_1 min_w_0 truncate` or has a `max_w` with `truncate`, and the full text is
in the tooltip or the accessibility label. Branches, Worktrees, remote refs,
paths, and long author names/emails truncate in the **middle** so namespace and
tail remain identifiable.

## States, loading & errors

- **Interactive states are mandatory.** Every clickable or focusable control
  must visually distinguish default, hover, pressed, selected, focus ring, and
  disabled. Disabled controls keep their position at kit disabled opacity and
  explain *why* in their tooltip (never inside the label).
- **Cold start & refresh.** Paint the persisted Desk Snapshot on frame 1 so the
  layout never jumps or opens on blank panels. Never show multiple spinners
  simultaneously across panes: an in-flight refresh uses one quiet 12 px spinner
  in the toolbar Refresh slot (or the single pane header actively fetching).
- **Empty states.** Top-left aligned (`p_3`, `gap_2`), 11 / muted explanation
  followed by a single Small outline action button (e.g. `Connect repositories`,
  `Clear filter`). Never expose raw CLI commands as the primary empty state when
  an in-app action exists.
- **Errors & partial success.** A status-bar error clears automatically when
  the user switches Desk or when the next action succeeds. When a multi-step
  action partially succeeds (e.g., PR created, Ticket status move skipped),
  report what succeeded and what was skipped rather than a blanket failure.

**Running Activity.** Keep the 22 px Footer in place. After 300 ms the oldest
running action takes the left slot: a static 12 px Loader in muted foreground,
the 11 px action and Repository, then the hook or step. Truncate the action
before the detail; keep the right-side fetch time visible. Show tabular elapsed
seconds from 5 s, once per second, outside the accessible name. The action
opens its Git logs in the same Desk, Reviews for a review, or Activity otherwise.
A separate `+N` opens Activity; count other running and queued actions, including
Repository fetches awaiting a slot. Never open the drawer automatically.
Running Git log rows use the same static icon; action rows show elapsed seconds
from 5 s. Neither surface requests animation frames.

While a user-started Git, wt or shell command runs, place a separate compact,
muted `Stop` button next to the Footer label and at the end of its Activity row.
Tab reaches each button; Enter or Space stops only that action. The label still
opens its log. Change both buttons to disabled `Stopping…` immediately and keep
the lane occupied until the command exits. Record `Cancelled` without a failure
toast. Queued actions and background reads have no Stop button.

## Motion

Motion is felt, not watched. High-frequency workbench actions stay instant.

| Interaction | Duration | Easing / property | Reduce Motion |
| --- | --- | --- | --- |
| List cursor move, View/Desk tab switch, tree fold/unfold, palette open/filter | **0 ms** | none (instant) | 0 ms |
| Popovers, dropdowns, context menus, tooltips | **120 ms** | ease-out, opacity only (no scale from 0) | 0 ms |
| Dialogs (Settings, Action form, Confirmation) | **150 ms** in / **100 ms** out | ease-out, opacity only | 0 ms |
| Toasts | **180 ms** in / **120 ms** out | ease-out, opacity + 4 px Y settle | opacity only |

Never animate width, height, padding, or layout geometry. Respect macOS Reduce
Motion everywhere.

## Native macOS behaviour

- **Titlebar.** Drags the window from empty space; macOS traffic lights inset
  at `x = 8`; double-clicking empty titlebar space respects the macOS zoom
  setting.
- **Standard shortcuts.**
  - `⌘,` Settings · `⌘W` standard macOS window close only — **never** bind `⌘W`
    to Desk tab deletion (closing a Desk tab deletes its config; Desk deletion
    stays strictly on the tab `×` button and tab context menu with danger
    confirmation) · `⌘F` focus Filter · `⌘K` Actions palette · `⌘R` Refresh
  - `⌘1` Tickets · `⌘2` Work · `⌘3` Detail · `⌘4` Graph · `⌘5` Summary (`FocusSummary`)
  - `⌘Z` Undo / `⇧⌘Z` Redo for git actions — scoped strictly to `"Desk && !Input"`
    and ignored while any dialog or palette is open, so text input undo/redo is
    never hijacked
  - `⌘J` open Needs-You popover · `⌘L` toggle Log drawer · `⌘\` toggle Summary panel (`ToggleSummary`)
  - `⌘{` / `⌘}` / `⌃Tab` / `⌃⇧Tab` switch Desk tabs
  - `⌘↑` / `⌘↓` first/last row in focused list (`Home`/`End` equivalent)
  - `⌥↑` / `⌥↓` previous/next Repository header in Work (when >1 Repository)
- **Keyboard lists & popovers.** Every list supports `↑/↓`, `⌘↑/⌘↓` (`Home`/`End`),
  `←/→` fold/unfold, `Space` check/toggle, `Return` open/run, `Esc` dismiss or
  clear filter, and type-to-select when the list has focus. Context menus follow
  macOS positioning, hover-open submenus, and `Esc` dismissal.
- **Selectable & copyable text.** Detail reading surfaces (Ticket key, title,
  description, comments, Commit SHA, parent SHAs, diff lines, PR branch/URL,
  Agent address and output tail) allow text selection or provide an inline copy
  button.

## Words

- **Sentence case** everywhere except explicit uppercase table/section headers
  (`GRAPH`, `BRANCH / TAG`, `BRANCHES`, `ORIGIN`, `TAGS`, `STASHES`).
- **One verb per intent.** Never show two synonymous actions side by side (e.g.
  `Open in Herdr` alongside `Go to agent in Herdr`, or `Reply in one line…`
  alongside `Send a message…`).
- **Glossary terms only (`GLOSSARY.md`).** Use **Desk** (never `Space` for a
  Desk tab; `Space` means a Herdr space only), **View** (never `Filter` for a
  saved Ticket tab), **Repository**, **Active Repository**, **Work Item**,
  **Agent**, **Server**, **Summary** (never `Activity log` or `Inbox` for the
  right-side collaboration feed). Never mention an unshipped screen name (such
  as "Needs You") in disabled reasons or hints before that surface ships.

## Window layout

| Element | Value |
| --- | --- |
| Window chrome inset (titlebar, toolbar) | 8 left and right (`px_2`), matches the traffic lights at x 8 |
| Pane content inset | 12 (`px_3`) left and right in headers; compact Work and Tickets rows use 8 |
| Titlebar | 32 high; traffic lights and controls centered. Desk tabs 24 high; adjacent `+` and All Desks are separate 20 × 20 ghost buttons outside the scrollable tab strip. |
| Toolbar (`desk-toolbar-row`) | 28 high, `gap_1` (4) between buttons, divider `mx_1` 1 × 16; see Toolbar |
| Toolbar buttons | Small, 24 high; icon-only buttons 24 × 24; icons 14 |
| Footer (`desk-status`) | 22 high, no vertical padding, inset 8, text 11; 18 × 18 Activity button and 15 px Needs-You pill. The snapshot fetch time is at the right edge. |

The selected Desk tab uses the kit's Folder surface without a filled strip
behind inactive tabs. Inactive tabs use a quiet hover tint and hairline
separators. Keep the accessible full name and cap long names with middle
truncation. The selected tab's close control and each Desk's Needs-You badge
remain inside their own tabs.

Panes, left to right (`desk-pane-split`):

| Pane | Default | Range |
| --- | --- | --- |
| Left column (Tickets, Work, Worktrees, Pull requests) | 352 (22 rem) | 320 – 480 |
| Centre (Graph, Refs or Changes) | rest | min 416 |
| Detail | 416 (26 rem) | 352 – 640 |
| Summary (4th column, R67) | 288 (18 rem) when viewport ≥ 1360 (default open ≥ 1440) | 256 – 416 (16 – 26 rem); < 1360 renders as 320 px right-edge overlay over Detail |

**Summary adaptive column (`>= 1360 px`) vs overlay (`< 1360 px`).** On wide
viewports `>= 1360 px` (`85 rem`), Summary docks as the 4th child of
`desk-pane-split` (`.visible(show_docked)` + `.fixed()`), preserving
`Left >= 320`, `Centre >= 416`, `Detail >= 352`, and `Summary >= 256`. While
docked, the side panes keep their widths as the window grows; the Graph takes
the new space. Near the breakpoint, resize limits share the space left over
after reserving all four minima. On narrow viewports `< 1360 px` (`1280` down to `1100`), Summary stays hidden in the split
and opens as a **320 px** (`max_w 85%`) right-edge overlay sheet between the
toolbar and status bar (`border_l_1`, `theme.background`, kit overlay shadow)
over `Detail`. Initial open state (`summary_open: Option<bool>`, in-memory
window state, not persisted) resolves to `viewport >= 1440 px`.

**Left vertical split (`desk-left-split`).** Tickets → Work → Worktrees → Pull
requests. Pull requests keeps its **208 px** default or its manually set height
first. Worktrees starts collapsed and first opens to **152 px** (header plus
five rows); Tickets / Work split the remainder **55 / 45** by default. Heights
and disclosure state stay per Desk in window memory. Each pane reserves its
32 px header; only the list scrolls as space tightens. A splitter draws the
single 1 px seam between panes, with a 4 px hit area on each side. A collapsed
header has no bottom rule; an open header has a 1 px rule above its body.

## Pane header

Tickets, Graph, Detail and Summary share a 32 px header with one aligned
1 px bottom rule. Work, Worktrees and Pull requests also use 32 px; the Diff
scope and Reviews headers can wrap their controls. Bulk bars are 28 px, and the
Tickets grouping and Summary filter sub-bars are 24 px.

- Use `px_3` and `gap_2` in headers, with contents centered. Titles are 11 / 600;
  counts and secondary text are 10 / muted unless state-coloured.
- Tickets View tabs start at a 12 px inset. The right-aligned `+` is a sibling
  of the tab strip, centered on the same axis inside the 28 px header.
- Header icon buttons: ghost, 24 × 24, with the last one 12 px from the pane edge.
- Chips and status tags are 15 px high, with 10 px text and 4 px horizontal
  padding. Reserve stronger fills for actionable states; icon-only marks can
  use narrower padding.

## Rows

| List | Row height | Inset | Notes |
| --- | --- | --- | --- |
| Tickets (groups and tickets) | 24 | 8 | one pitch for the uniform list; leaves room for deploy/status badges |
| Work repo and item | 24 | 8 | chevron at 8, names at 24; two trailing status icons on Work Items (S105 / R66) |
| Work Item descendants | 21 | 36 | `NAME_X + 12`, compact tree rows |
| Work ref sections and refs | 21 | 8 / 24 | chevron at 8; label and ref text at 24 (aligned with Work Item names) |
| Graph commit and Refs | 21 | 12 | `ROW` in graph.rs |
| Detail file and commit lists | 24 | 12 | whole rows only, see Detail |
| Log (Activity, Automation) | 24 | 12 | 10 px text |
| Palette | 32 | 12 | |
| Menu item | one height for every item, plain and submenu | kit | see Menus |

Standalone action buttons in headers and toolbars remain 24 px high.

## Chips

- Work: 15 high with 4 horizontal padding. Graph refs: 16 high with 4
  horizontal padding and 2 between text and icons. Ref names use the row
  text role; keys and hashes use mono.
- `max_w 128`, `truncate`; the full text in the tooltip.
- Chips sit 4 apart (`gap_1`) when adjacent.
- One filled chip per row at most; everything else is outline or plain muted text.
  Graph refs use lane colour. Elsewhere filled colour means state: warning =
  blocked, info = working or open PR, success = merged or passed, danger =
  failed or declined.

## Work list

The Work list lives in the left column, 352 wide by default, with an 8 px left
inset and a 16 px right gutter (`pr_4`) for the scrollbar. Counts and controls
stay clear of the scrollbar. Sections with no visible entries are omitted.
The 26 px `work-header` keeps a 152 × 20 px XSmall `work-filter` at the 12 px
trailing inset. The text uses `UI_FONT` at regular weight and a muted 12 px
search icon. While filtering, matching paths are temporarily expanded in
place of the normal disclosures; clearing restores the previous folds.
`No branches match` uses a Small outline `Clear filter` that clears only
`work-filter`. If `desk-filter` still rules out all Work rows, show the existing
`No work matches` state with a separate action for clearing the global query.
Switching Desk tabs restores that Desk’s Work query and results together.

**S105 (R66, supersedes R13 checkboxes):** Work removes the leading Worktree /
Dev server checkbox columns and the Repo-row header icon columns so every row
shares one clean tree rail. Creating/removing a Worktree and starting/stopping
a Dev server live in the Work Item right-click context menu (and `Return` /
`⌘K` palette), not inline checkboxes or `Space`.

Column grid, measured from the pane's left edge:

| Column | x | Width | Holds |
| --- | --- | --- | --- |
| Disclosure rail | 8 | 12 | Repo and Ref section chevrons |
| N / Ref (unified reading edge) | 24 | flex | Repo name, Work Item branch name, Ref section label, top-level refs |
| Child | 36 | flex | Agent, Server and PR sub-rows under a Work Item |
| Remote branch | 56 | flex | remote name and its nested branch names |
| Status rail (Work Item far right) | right − 52 | 36 (`16 + 4 + 16`) | Worktree + Dev server read-only icon slots, ending flush before the 16 px scrollbar gutter |

In work.rs: `INSET = 8`, `SCROLLBAR_GUTTER = 16`, `CHEVRON = 12`, `GAP = 4`,
`NAME_X = REF_X = INSET + CHEVRON + GAP` = 24, `CHILD_X = NAME_X + 12` = 36,
`REMOTE_REF_X = REF_X + 2 * (CHEVRON + GAP)` = 56, and `STATUS_SLOT = 16`.

| Row | Geometry |
| --- | --- |
| Repo | chevron 12 at 8, then (when >1 Repository) 8 px Repository mark + repo name 11 / 600 and head 10 / muted at 24; blocked/stale chips, hidden menu, and tabular count right (no WT/SRV header icons) |
| Item | 24 high; 2 px warning bar at `x = 0` when an Agent is blocked; branch name in 11 px UI font at `NAME_X = 24`; trailing cells + right-aligned 2-icon status rail clear of the 16 px scrollbar gutter |
| Item sub-row: agent, server, PR | 21 high; text starts at `CHILD_X = 36`; metadata and badges use 10. PR number, target branch, and counts keep their own cells. The title truncates first; a target wider than 72 px uses a middle ellipsis and keeps its full name in the tooltip and accessibility label. Approvals and comments use a 12 px icon and number each; a tooltip and accessible name spell out both counts. |
| Section (Local, Remote, Stashes, Tags) | chevron 12 at 8; label 10 / 600 / muted at `REF_X = 24`; tabular count right. Worktree indicators and pull request sub-rows stay inside Work Items. |
| Ref under a section (local branch, stash, tag) | 11 px UI font aligned with the section label at `REF_X = 24` |
| Remote group | One row per remote, folded by default: chevron at `REF_X = 24`, cloud icon, then name; its branches align at `REMOTE_REF_X = 56` and omit the remote prefix visually, keeping full ref identity for actions and accessibility |
| Problem line | 10 / warning, at `NAME_X = 24` |

**Right-aligned 2-icon status rail (Work Item rows — S105 / R66):**

| Slot (left → right) | ID | Lucide icon | Size / slot | Active treatment | Inactive treatment | Tooltip |
| --- | --- | --- | --- | --- | --- | --- |
| 1. Worktree | `work-wt-indicator` | `folder-git-2` (`AssetIcon::FolderGit2`) | 12 px centred in 16 × 16 slot | Linked Worktree: `theme.foreground`; Main Worktree: `theme.muted_foreground` | Hidden (empty 16 × 16 slot reserved so columns stay vertically aligned and clean rows have zero icon noise) | `"Worktree · {folder}"` / `"Main worktree · {folder}"` |
| 2. Dev server | `work-srv-indicator` | `server` (`AssetIcon::Server`) | 12 px centred in 16 × 16 slot | Running: `theme.success` | Hidden (empty 16 × 16 slot reserved) | `"Dev server running · {url}"` (or `"Dev server running"`) |

- Both slots are **non-interactive status indicators** (`flex_none`, `gap_1` = 4 px between slots, flush before the 16 px scrollbar gutter `pr_4`). Clicking anywhere on the row selects the Work Item; right-clicking (or pressing `Return`) opens the context menu to create/remove a Worktree or start/stop a Dev server.
- Active icons expose `Role::Image` with an accessible label (`"Worktree"`, `"Main worktree"`, `"Dev server running"`), and the row's accessible label appends active states when present.

Long ref and Worktree names use a middle ellipsis so the starting namespace and
ending name remain recognizable. The full name remains available to assistive
technology.

**Item row overflow order.** The branch name is the row's identity and keeps a
minimum width of **128**. Trailing cells yield before the branch name:

1. Trailing cells, left to right: ticket key chip (only when the branch name
   does not already contain the key), divergence as plain text (`↑1 ↓2`, 10 /
   muted tabular), and the 36 px 2-icon status rail (`folder-git-2`, `server`).
   Agent state is the 2 px blocked bar plus the agent sub-row; PR details live
   in their sub-rows. Do not repeat them as chips on the item row.
2. When an item links more than one ticket, show the first key and a `+N` meta
   count; the rest go in the tooltip.
3. Trailing cells are `flex_none` (`max_w 128` for key chip, `max_w 88` for
   divergence, fixed `36` for the 2-icon rail); the name is
   `flex_1 min_w(px(128.)) truncate`. If the row is still too narrow, the key
   chip hides before the name drops below 128.

## Tickets pane

Top to bottom, inside the left column's Tickets panel:

| Block | Value |
| --- | --- |
| Header (views TabBar, or the "Tickets" title when no views) | 28, full-width 1 px bottom rule; first tab starts at x = 12, `+` is 24 × 24 at inset 12, vertically centered alongside the View labels |
| Group-by buttons (`tickets-groups`) | 24 high, immediately below the header; 20 px ghost buttons, `gap_1`, `px_3`. Ticket View cache status, when applicable, appears next to the Snapshot fetch time in the Footer. |
| 4 px space, then the list | |
| Group row | 24, chevron 12 at 8, label after the icon and status dot (when present), count right (tabular) |
| Ticket row | 24, key at 8, mono 10 / muted, title 11 truncate, trailing Repo mark dots (6 px, 4 apart, see Multi-Repository), Agent icon and PR chip (15 high), 4 apart |
| Status indicator (non-Status group views such as Sprint) | quiet 6 px status-category dot + 10 / muted label (or compact 15 px outline tag); never tall solid filled pills stacked down the column |
| Bulk bar (`tickets-bulk`) | 28, `border_t_1`, inset 12; visible from one selected row, muted tabular count, primary `Start with Agent…`, ghost `Actions`, and ghost `Clear` for multiple rows. Keep Start with Agent visible but disabled with a reason if no Repository is connected. |
| Connect card (`tickets-connect`) | `p_3`, `gap_2`; command never wraps (mono, truncate, copy button right) |

## Worktrees pane (below Work — R119 / S166)

One 24 px row per Worktree, in Desk Repository order, with each main Worktree
first and the rest sorted by path. The folder name leads; the muted mono branch
or `Detached HEAD` and short SHA yields space at 320 px. Folder and branch use
middle ellipsis. Show a Repository mark and id only in multi-Repository Desks,
`Main` only on main Worktrees, and `locked` / `prunable` when present. A dirty
dot requires a Draft in the Snapshot. Tooltip and accessible name include the
full path, branch or HEAD, Repository, kind, and status.

The 32 px header uses a 12 px inset with a muted 10 px tabular result count
and a chevron on the right. The Desk Filter applies; Work's `In Graph` and
`Filter branches…` do not. Click or Return selects a Worktree in Detail;
right-click opens its action menu. Collapsing the pane keeps the Detail open
and returns focus from the list to the chevron.

## Pull requests pane (left column, below Worktrees — R60 / S92)

Shows every pull request across all Repositories in the Desk in one place.

- **Header:** 32 high, `px_3`, title `"Pull requests"` 11 / 600, open count 10 / muted tabular, then collapse chevron.
- **Groups:** `Yours`, `Review requested`, `Others`, and `Recently closed` (collapsed by default); empty groups omitted; sorted by most recent activity (fallback: id desc).
- **Row:** 24 high, 8 left inset and 16 right gutter (`pl_2().pr_4()`) so trailing counts and icons stay clear of the vertical scrollbar; left state glyph + title (11 / 400, `min_w 112` end-truncate so the title stays readable at 320 px) + muted `#id` and `source → target` (middle-truncated branches, yielding before the title) + muted Repository tag with 8 px mark when Desk has >1 Repository; right tabular build glyph, review state, comment count when >0; tooltip shows author and age.
- **Notice & empty rows:** `px_3` (12 left/right, aligned with header title), Small outline `Connect` button, and a 1 px `border_b_1` when PR rows follow below.
- **Behaviour:** single click selects PR in Detail and updates Active Repository; double-click opens in browser; right-click opens PR registry menu; arrow keys, Return, Space, and the Desk-wide toolbar Filter (`desk-filter`) apply.

## Graph, Refs & Changes pane (centre)

| Element | Value |
| --- | --- |
| Header | pane header, 28: `Graph \| Refs \| Changes` switch (ButtonGroup Small outline, 24 high; `graph-show-changes` added in S69-B) at 12, Active Repository mark (when >1 repo) + repo name / switcher 11 / muted, flex, commit count 10 / muted right; `Loading…` before the first page, no count on error |
| Graph scope | Small ghost menu (`graph-scope`) beside commit count, labeled `Recent`, `Current`, or `All`. Recent includes active work and the 20 newest local and 15 newest remote branches; Current shows HEAD and base; All includes all branch and tag roots. |
| Column header row | 21, 10 / 600 muted, `border_b_1`; GRAPH (`graph-column-lanes`) \| BRANCH / TAG (`graph-column-refs`) \| DESCRIPTION \| AUTHOR \| DATE \| COMMIT |
| Commit row | 21 (`ROW`), inset 12, cells 8 apart; table scrolls horizontally if the columns cannot fit |
| Lanes | Fixed 12 px pitch, at most 12 lanes, clipped to GRAPH. Extra lanes share the rightmost lane that fits, with muted connectors. 8 px filled nodes, 10 px HEAD ring, 1.5 px lines with rounded turns; eight chart and named theme colours. |
| Lane band | lane colour from the node to the right edge of GRAPH, inset 2 px vertically; alpha 0.12, 0.3 on hover, 0.5 on selection. Matching 2 px accent at the left of BRANCH / TAG only when a ref or lane hint is visible. |
| Commit limit | The initial page has at most 500 commits in date order, children before parents. If more exist, the header count has `+` and the compact footer shows `Showing latest N commits` with `Load 500 more` (`graph-load-more`). Scrolling and selecting an older branch never request another page. |
| Stash rows | Graph never walks `--all` or `refs/stash`, so synthetic `index on …` commits never appear. Stashes stay in Work and Refs. |
| Multi-select (R64 / S101) | `⌘-click` toggles commit, `⇧-click` selects contiguous range from anchor, `Esc` collapses to anchor commit. Selected rows share `list_active` fill plus a 2 px primary accent on the `GRAPH` leading edge when 2+ commits are selected; Graph header shows `{N} selected` (10 / muted) beside commit count. Context menu and palette title read `{N} commits` and offer `Cherry-pick {N} commits onto {head}…` (oldest-first, stops on conflict). |
| Horizontal overflow | when window width forces table overflow, keep `DATE` and `COMMIT` reachable via a visible thin horizontal scrollbar or edge fade; never silently half-clip a column |
| Branch / Tag | 120 wide by default (tightened from 180 to remove empty gap before DESCRIPTION; drag-resizable 72 – 320); show the HEAD branch, local branch, remote, or tag in that order, plus a `+N` count with the remaining refs in its tooltip |
| Ref chips | 15 high, 4 px horizontal padding, 2 px gap, `ROW_META_FONT` in the UI font, 12 px icons, radius from theme, lane-colour fill and no border. Long names truncate in the middle. |
| Ref icons | HEAD: leading check and stronger fill; local: trailing laptop; remote-only: muted bare branch name and trailing cloud; local with matching upstream: laptop then cloud; tag: leading tag. Tooltips and accessibility labels retain the full ref names |
| Lane hint | on hover or selection, ref-free rows show a muted, non-interactive branch hint when the lane has a name; the commit's accessibility label also names the branch |
| Description | 11, `flex_1`, end-truncate; merge commits muted. At Graph viewport widths ≤480 px, reserve at least 148 px for Description, give unset Branch / Tag 112 px, and give unset Date / Commit their minimum widths. User-set widths and the horizontal scrollbar still apply. |
| Author filter | funnel 4 px after the label; label and funnel use the primary colour for `AUTHOR · n` when active. Selection is in memory per repository and Graph scope. Filtered history has nodes only. |
| Author picker | 280 wide, 6 inset, popover surface with the kit ring and shadow; focused 26 px search with a leading 12 px icon. Footer gives `↑↓ move · Space choose · ↵ done` beside Only me and Clear. Escape clears search before closing. |
| Picker author row | 26 high, up to eight visible; 14 px checkmark slot, 16 px initials tinted by the author's latest loaded lane, regular row text, muted 10 px `you` tag, email and tabular count. Your row first, then descending loaded commit count; long names and email use middle ellipsis. Fill marks hover or keyboard position (first row on open); the checkmark marks selection. |
| Author / Date / Commit columns | 72 / 64 / 56 wide by default (drag-resizable; see Column resize below), muted; Author uses `ROW_FONT`, Date and Commit use 10. Date shows fetch-relative age with full timestamp in the tooltip, Commit shows six hex digits in mono |
| Draft row (S69) | directly above that Worktree's `HEAD` when dirty: hollow node in the same lane with a dashed connector, branch chip and muted `Draft`, mono `{n} files +{a} −{d}` in the metadata columns. A changed Draft count does not alter row geometry. |
| Compare drag (S69) | commit row to commit row opens Changes directly; the drop token fills the target row and the node becomes a hollow ring. A mono drag pill displays the two short SHAs in compare order. Ref-chip drops keep their menus, with Compare first. |
| Empty state | `"No repository in {desk}"` 11 / muted plus a Small outline `"Connect repositories"` button, `p_3`, `gap_2`, top-left aligned |

Column resize (R65 / S104):

| Column | Default | Min | Max | Drag handle (boundary & delta) | Handle ID |
| --- | --- | --- | --- | --- | --- |
| `GRAPH` | 104; 56 at viewport widths ≤480 | 56 | 240 | right edge (`GRAPH \| BRANCH / TAG`, `+dx`) | `graph-resize-lanes` |
| `BRANCH / TAG` | **120** (tightened from 180) | 72 | 320 | right edge (`BRANCH / TAG \| DESCRIPTION`, `+dx`) | `graph-resize-refs` |
| `DESCRIPTION` | `flex_1` (fills remainder) | 96 | — | absorbs deltas from all 5 handles | — |
| `AUTHOR` | 72 | 64 | 220 | left edge (`DESCRIPTION \| AUTHOR`, `-dx`) | `graph-resize-author` |
| `DATE` | 64 | 48 | 140 | left edge (`AUTHOR \| DATE`, `-dx`) | `graph-resize-date` |
| `COMMIT` | 56 | 48 | 96 | left edge (`DATE \| COMMIT`, `-dx`) | `graph-resize-commit` |

- **Handle geometry & states:** 8 px hit width (4 px each side, centred in the 8 px `COLUMN_GAP`, full 21 px header height, zero extra layout width) with `col-resize` (`CursorStyle::ResizeLeftRight`) on hover and held while dragging. Paint a 1 px vertical hairline (`theme.border`) inside the header at rest; use `theme.primary` when hovered or dragged. While dragging, paint a 1 px full-height vertical accent guide (`theme.primary`) from the column header top down through the commit list viewport (`graph-scroll`) with 0 ms tracking; `Esc` cancels the active drag and restores the pre-drag width.
- **Reset & context menu:** Double-clicking any resize handle resets that column to its default width (`GRAPH` returns to topology auto-sizing). Right-clicking anywhere on the column header row opens a kit context menu with `"Reset column widths"` (resets all 5 columns; disabled at kit disabled opacity with tooltip `"Columns are already at default widths"` when no column is overridden).
- **Live layout & scope:** Custom widths persist atomically on drag release and reset to `state_dir/graph-columns.json` (never `config.json`; `GRAPH` follows the viewport default until dragged, independent of repository and history loading). Every resizable header cell uses `min_w_0 truncate`; handle mouse-down stops propagation so dragging near `AUTHOR` never toggles the author filter popover. Dragging updates how many fixed-pitch lanes fit, `BRANCH / TAG` ref chip `max_w` (keeping `+N` `flex_none`), and `graph-horizontal-scroll` `min_width` live on every frame.

Changes mode (S69-B, third centre-pane tab `graph-show-changes`):

- **Why centre pane:** Detail (416 px) is too narrow for code diffs. Changes and the File Viewer use the kit's virtualized unified `Diff` with pinned headers, collapsed context, two line-number columns on patches, and **12 px mono**. Signs and semantic success/danger tints distinguish additions and deletions. Syntax colours are deferred (D9).
- **Layout:** 26 px minimum scope bar (`Draft | Branch` when dirty, 11 px semibold scope label, `{n} files +a −d` in 12 mono) over `h_resizable("changes-split")` with a 240 px file list (200–360 px range, full-width 24 px rows). Below 600 px the toggle `diff-files-toggle` opens a 240 px overlay with the kit overlay shadow and a right border; selecting a file dismisses it. Review actions are added by the review slice.
- **Navigation:** Clicking any file row in Detail (staged, unstaged, or commit file) opens `Changes` scrolled to that file; `Esc` returns to the previous centre tab without losing selection or scroll. Detail keeps staging, commit metadata, and the commit form.

Refs mode:

| Element | Value |
| --- | --- |
| Section header row (BRANCHES, ORIGIN, TAGS, STASHES) | 21, 10 / 600 / muted, uppercase via the label text, count after the label, `theme.sidebar` fill; group remote branches per remote name (`ORIGIN 5`, `UPSTREAM 2`) rather than one flat `REMOTES` section |
| Ref row | 21, inset 12, icon 16 then name 11 truncate (remote rows strip the `{remote}/` prefix visually, matching Work, keeping full ref identity for actions/a11y), then notes right: PR `#n` 10, `↑a ↓b` 10 / muted, "Upstream missing" 10 / warning, age 10 / muted |
| Note column | `max_w 212`, truncate |

## Detail pane

| Element | Value |
| --- | --- |
| Header | pane header, 28; title 11 / 600 truncate; primary `Start…` (Small 24, unlinked Ticket only) 8 before "…" button 24 x 24 at the right inset |
| Reading body (`detail-ticket-scroll`) | `p_3`; blocks 16 apart (`gap_4`); every section heading and body block shares the same x = 12 left edge (never extra inner indent on Description) |
| Ticket head | compact 15 px status chip (never 28 px default `Tag`) + open-link icon (24 x 24 ghost), 8 apart; title 11 / 600; meta 10 / muted; 8 between lines |
| Linked work (Ticket Detail) | 24 px rows under `Linked work` (10 / 600 / muted): 8 px Repository mark + repo id (10 / muted) + branch (11 mono truncate) + Worktree icon (12) + PR chip (15) + Agent badge (15); clicking reveals the branch and updates Active Repository |
| Section label to its content | 4 |
| Description paragraphs | split on blank lines; 8 between paragraphs; 11 with line height 20; Markdown headings/lists/code/inline images render cleanly on the 10–13 px scale |
| Comments | 12 between comments; author 10 / 600, time 10 / muted |
| Comment composer | `border_t_1`, `p_3`, `gap_2`, textarea at 11 px (`UI_FONT`), Submit Small 24 right |
| Commit details (a commit selected in the graph) | header shows 7-char mono SHA + inline copy button (never raw 40-char SHA); message 11 / 600 above key/value grid, 8 below it; key / value grid: key column 72, 10 / muted; value 10 (local relative + absolute timestamp, mono 7-char clickable parent SHAs); rows 20 high, 8 between key and value; do NOT repeat the selected commit in a redundant `Commits` row; changed files below as a 24 px list with `A`/`M`/`D`/`R` status badges; clicking a file opens the centre-pane `Changes` tab scrolled to that file (S69-B) |
| Multi-commit details (2+ commits selected in Graph — S101) | header reads `"{N} commits selected"` with inline Small primary `Cherry-pick {N}…` beside `…`; body lists the selected commits oldest-first as 24 px rows (`7-char mono SHA · subject truncate · age 10/muted`) |
| Pull request details | compact 15 px status chip (`Open`/`Merged`/`Declined`) + author 10 / muted + inline Small 24 buttons (`Approve`, `Merge`, `Open` icon) on one bar; title 11 / 600; mono `head → base` 10 / muted; Reviewers, Linked Tickets, and flush-left Description aligned on x = 12 |
| Agent details (an Agent selected in Work) | never `No additional details`: shows status chip (`working`/`blocked`/`idle`/`done`), Herdr address (10 mono), last 20 lines of terminal output in a quiet inset mono block (10 px, copyable), and an inline 1-line reply input + Send (Small 24) + `Go to agent` button. **ADR 0001:** terminal output is read on demand via `hc read {address}` on selection / `status` / `turn` events and held in memory only — never stored in `Snapshot` or polled on a timer |
| File list (staging & commit files) | sized to its rows (24 each, section headers 24); never filtered by the Desk toolbar `ui.filter` (S100); clicking any staged, unstaged, or commit file opens the centre-pane `Changes` tab at that file (S69-B); commit form follows directly with no free space between; ref chips in `Commits` keep `min_w 40` or collapse directly into `+N` so an empty rounded box never draws |
| Commit form | `p_3`, `gap_2`; summary input Small 24 at 11 px (`UI_FONT`) + tabular `n/72` counter 10 / muted; description textarea 3 lines at 11 px; `Generate`, `Amend`, `No verify`, `Push` (14 px `.small()` checkboxes at 11 px text) and `Commit` primary Small 24 on one 24 px row, 8 apart |

## Summary panel (right column / overlay — R67)

Reverse-chronological feed of recent Ticket comments/status updates and
Repository pull request comments, reviews, state changes, and failed builds
across one or all Desks (aligned with `S106` architecture spec). Strictly
decoupled from toolbar `desk-filter` (`D1`).

- **Titlebar toggle (`titlebar-summary`):** Pinned at the far right of the
  Titlebar (right of `titlebar-profile`), `24 × 24` Small ghost button
  (`PanelRightClose` with `theme.secondary` active tint when open; `PanelRight`
  when closed), optional 6 px `theme.info` unseen dot. Tooltip & a11y label:
  `"Hide Summary (⌘\\)"` / `"Show Summary (⌘\\)"` (plus `", N new"` when unseen
  > 0).
- **Header (`summary-header`):** 28 high, `px_3`, `gap_1`, `border_b_1`:
  `"Summary"` (`11 / 600`), compact Small scope toggle (`summary-scope`:
  `"All Desks"` / `"This Desk"`, omitted when `≤ 1` Desk), optional 12 px
  `summary-stale` warning icon with tooltip, flex spacer, and item count
  (`10 / muted / tnum`). Three 24 × 24 Small ghost buttons at the trailing
  edge: `summary-refresh` (`RefreshCw`, spinner and disabled while reading),
  `summary-rules` (`SlidersHorizontal`), and `summary-close` (`PanelRightClose`,
  12 px inset). Refresh only reads Summary sources in the displayed scope.
- **Summary collection rules:** 360 px dialog with Sources, Events, and
  Lookback window blocks. Small checkboxes, a Small Jira JQL input with filter
  help, and Small day buttons (active choice primary); default footer actions.
- **Kind filter strip (`summary-filters`):** 24 high, `px_2`, `gap_1`,
  `border_b_1` (matching `tickets-groups`): `All` (`summary-kind-all`),
  `Tickets` (`summary-kind-tickets`), `PRs` (`summary-kind-prs`) Small ghost
  buttons (20 px high, active `theme.secondary` fill; full hover/pressed/focus
  states).
- **Feed cards (`summary-item-{ix}`, inside virtualized variable-height `list` +
  `Scrollbar::vertical`):**
  - **Framing & states:** `pl_3` (12 left), `pr_4` (16 right, clear of the 16 px
    scrollbar gutter), `py_2` (8 top/bottom), `gap_0p5` (2 px between rows),
    `border_b_1` (`theme.border`), zero card drop shadows. Hover uses
    `theme.list_hover`; keyboard cursor or active target uses `theme.list_active`
    plus a 2 px left `theme.primary` accent bar.
  - **Row 1 — Meta (`16 px`, `gap_1`, `10 / muted / tnum`):** 12 px kind icon
    (embedded via `icon_assets!`: `MessageSquare` comment, `Check` `success` /
    `TriangleAlert` `warning` review, `CircleX` `danger` failed build,
    `GitPullRequest` / `GitMerge` / `GitPullRequestClosed` PR state, or 6 px
    status-category dot for Ticket status) + mono `ABC-1` or tabular `#12`
    target id (`10 / 600 / foreground`, `flex_none`) + middle-truncated context
    tag (Desk name in `All Desks` mode + 6 px Repository mark & repo id for PRs,
    yielding before id and age) + flex spacer + relative age (`3m ago`,
    `flex_none`, full local timestamp in tooltip) + optional 6 px `theme.info`
    unseen dot (clears on click or acknowledge).
  - **Row 2 — Subject (`16 px`):** Ticket or PR title (`11 / 500 / foreground`,
    single-line `truncate`, full text in tooltip).
  - **Row 3 — Preview (up to 2 lines, `11 / 400 / muted_foreground`, line-height
    `15 px`):** inline `author` (`10 / 600 / foreground`) + normalized
    plain-text `excerpt` (or verdict text `"Approved"` / `"Changes requested"` /
    `"Build failed"` when excerpt is empty); inline PR review comments add a
    mono `10 / muted` middle-truncated `location` line (`src/retry.ts:48`, full
    path in tooltip).
- **Navigation & interaction:**
  - Single-click (or `Return`/`Space` in `DeskSummary`) jumps to the target's
    Desk and opens the Ticket (deep-scrolling `Detail` to the target comment
    with a 2 px left accent on `detail-comment-{id}`) or PR (updating Active
    Repository & Graph). Docked mode (`>= 1360 px`) keeps `Summary` open for
    sequential triage; narrow overlay mode (`< 1360 px`) **auto-dismisses** and
    focuses `Detail`.
  - Double-click jumps in-app and opens `item.url` in browser; right-click opens
    a kit context menu (`Jump to item`, `Open in browser`, scope switch).
  - Keyboard (`DeskSummary`): `↑`/`↓` moves cursor without switching Desks;
    `⌘↑`/`⌘↓` (`Home`/`End`) first/last; `Return`/`Space` jumps; `Esc` closes
    narrow overlay.
- **Loading & empty states (`p_3`, `gap_2`, top-left aligned, `11 / muted` +
  single Small outline action button):**
  - Cold loading (no cached feed): 3 static skeleton cards (zero idle frames).
  - Unconnected: `"Connect a Tracker or Forge to see recent updates."` +
    `Connect` (`summary-empty-connect`).
  - Filtered empty: `"No updates match this filter."` + `Show all updates`
    (`summary-empty-reset`).
  - 14-day empty: `"No recent comments or pull request updates in the last 14
    days."` + `Refresh` (`summary-empty-refresh`).

## Notifications, Needs-You & Toasts

Aligned with `s83-85-spec.md`:

- **Bell & Needs-You popover (`inbox`).** Clicking `titlebar-bell` (or pressing
  `⌘J`) opens the Needs-You popover (**420 wide**, `max_h 512`, border 1, kit
  popover shadow, anchored under the bell 4 px below the titlebar), never an
  empty Activity drawer. Header (`inbox-header`, 40 high, `px_3`) shows
  `Needs you`, counts (`2 blocked · 1 done`), and `Mark all seen` (when ≥2 done).
  Cards list blocked Agents first, then unseen `done` Agents: title row 24 high
  (state chip + `{Desk} · {what}` + agent name), 5-line terminal box (10 px
  mono, 16 px rows, read on demand via `hc read {address}` on events — held in
  memory only, never in `Snapshot` or on a timer), and one 24 px action row with
  one filled primary button (`Send` beside 1-line reply, `Merge pull request…`,
  or `Go to agent`). Footer (`inbox-open-log`, 32 high) links to `Activity log`.
- **Cross-Desk attention & status bar.** Each Desk tab shows a count badge
  (`desk-{key}-needs`: `min_w 15`, 15 high, round, 10 / 600; warning fill
  when blocked else `theme.secondary`; omitted at zero). The status bar chip
  (`desk-needs-you`, 15 high) speaks for the **active Desk only** (`Shop · 1 blocked`,
  `Shop · 1 blocked · 2 done`, `Shop · 2 done`; hidden when the active Desk has
  nothing — cross-Desk items show on their own Desk tab badge and in the bell).
- **Toasts.** Positioned **bottom-centre, 8 px above the status bar**
  (`theme.notification.placement = Anchor::BottomCenter`, `margins.bottom = 30`),
  clear of the titlebar, toolbar, status bar and Tickets bulk controls. Use
  compact 11 px text and show at most two toasts at once. Remote writes and lasting local
  changes get one success toast per action (with a count for bulk moves); it closes
  after 5 seconds. Action errors stay until dismissed, show the first useful error
  line and link to the matching Activity entry. Staging, checkout, fetch, read,
  open, focus, copy and background searches do not toast on success. Keep the
  interim warning for newly blocked Agents until Needs You ships; finished Agents
  never toast.

## Multi-Repository (S93: C3, C4, C5, MR-6, MR-8)

Every rule below applies when a Desk lists two or more Repositories. A Desk with
one Repository hides Repository marks and keeps the single-Repository layout.

### Repository mark (C4)

One owner function (`repo_mark(desk, repo_id, cx)` in `model.rs` / `desk.rs`)
computes the colour from the Repository's zero-based index in `Desk.repos`
(modulo 6) and selects the light or dark hex via `cx.theme().mode.is_dark()`.
No pane derives its own colour.

| Index (mod 6) | Name | Light hex | Dark hex | Avoids |
| --- | --- | --- | --- | --- |
| 0 | Indigo | `#4F46E5` | `#818CF8` | PR/status info cyan-blue |
| 1 | Plum | `#9333EA` | `#C084FC` | Agent warning amber |
| 2 | Teal | `#0D9488` | `#2DD4BF` | Success/merged emerald |
| 3 | Copper | `#C2410C` | `#FB923C` | Danger crimson & amber |
| 4 | Berry | `#BE185D` | `#F472B6` | Danger red |
| 5 | Slate-olive | `#4D7C0F` | `#A3E635` | Success green |

- **Sizes:** **8 px circle** (`size_2`) beside the Repository id in the toolbar
  picker, Graph header switcher, Work repo header, Detail "Linked work", Start
  form rows, and Pull Requests table; **6 px circle** (`size_1p5`) in dense
  Ticket rows.
- **Never colour alone:** pair with the Repository id text everywhere it fits.
  Where only the dot fits (Ticket rows), attach a tooltip and accessibility
  label naming each Repository id and branch.

### Multi-Repository writes & tooltips (C3)

- Toolbar tooltips for Fetch, Pull, Push, Branch, Stash, Pop, and Terminal end
  with ` · {repo}` when the Desk has >1 Repository.
- The Push toast names the Repository: `Pushed {branch} · {repo}`.

### Ticket row across Repositories (C5)

- Trailing cells on a Ticket row, left to right (`gap_1`, 4 px):
  1. **Repository dots:** one 6 px mark dot per Repository holding a Work Item
     for that Ticket, ordered by `Desk.repos`. Up to 3 dots; if >3, show 2 dots
     plus `+{n}` (10 / muted). Tooltip lists `{repo}: {branch}` per line.
  2. **Agent indicator:** one 16 px icon for the most urgent Agent state across
     all linked Work Items (`blocked` > `working` > `done` > `idle`).
  3. **PR chip:** one 15 px chip showing the most urgent pull request state
     across all linked Repositories (`Changes requested` / `Failed` danger →
     `Open` info → `Approved` / `Merged` success → `Closed` muted). When more
     than one PR is linked, append `+{n}` (`#7 +1`, 10 tabular) and list all PRs
     in the tooltip.

### Start Work across Repositories (MR-6)

- **Single mapped Repository:** keep the existing 480 px Start form unchanged.
- **Two or more mapped Repositories:** dialog widens to **520 px** (`padding 16`,
  `gap_3`), structured top to bottom:
  1. `Branch name` (shared Small input, 12 px overlay mono).
  2. `Repositories` table (`gap_1`):
     - Column header (20 high, 10 / 600 / muted): `Repository` (flex) | `Base`
       (88 px) | `WT` (28 px centred) | `Server` (40 px centred) | `Agent`
       (36 px centred).
     - One 28 px row per mapped Repository in `Desk.repos` order:
       - Leading 14 px checkbox + 8 px Repository mark + repo id (12 / 400).
       - `Base` Small input (88 px, 11 mono, prefilled with that repo's default base).
       - `WT`, `Server`, `Agent` 14 px `.small()` checkboxes (disabled when the
         Repository checkbox is off; `Server` disabled if repo has no dev server).
     - **Already-started Repository:** row renders disabled at kit disabled
       opacity; `Base`–`Agent` columns collapse to a single right-aligned
       `Already started` (10 / muted) label with tooltip naming the existing
       branch.
  3. `Move the tickets to {status}` (14 px `.small()` checkbox, 12 px label).
  4. `Start in Herdr` agent/preset choice row (same primary-fill selection as
     single-repo). When an `hj-team` preset is selected and more than one
     Repository has `Agent` checked, show inline 10 / warning text
     `"Select Agent for only one repository."` directly under the table, also as
     the accessible status and the description of the disabled `Start` button.
     Enable `Start` again when exactly one `Agent` checkbox is checked and the
     form is otherwise valid.
  5. `Task for the agent` (12 px overlay textarea; disabled when `none` is chosen
     or zero `Agent` boxes are checked).

### Work list multi-Repository navigation (MR-8)

- `⌘↑` / `⌘↓`: jump to first / last visible row in Work (matches `Home`/`End`
  and macOS standard lists).
- `⌥↑` / `⌥↓`: jump to previous / next Repository header when the Desk shows
  more than one Repository.
- `⌥-click` on a disclosure chevron: fold or unfold all sibling sections (or all
  Repositories when clicking a Repository chevron).

## Log panel

- 192 high (`h_48`), `border_t_1`.
- Tab bar: underline Small, 28 high (`h_7`), `px_3`, `border_b_1`.
- Content starts 8 below the tab bar (`pt_2`), rows 24, `px_3`, `gap_2`, 10 px text.
- Empty text: 10 / muted, `px_3 py_2`.

**Activity tab.** Use one virtualized list of 24 px rows. Put running actions
(oldest start first) above queued actions in queue order, then completed entries
(newest first). A running row shows a static 12 px Loader in muted foreground,
the action and Repository, and the hook name or current step. Align tabular
seconds at the right from 5 s, sharing the Footer clock. Keep elapsed time out
of the accessible name. A queued row reserves the icon space and reads
`Queued` instead of showing a step or time.

Tab and Shift-Tab reach the Footer `+N` and the live row buttons, scrolling
in either direction to reveal the next row. Enter or Space activates them.
`+N` shows the top of Activity. Running rows open the same Git logs, Reviews
or Activity destination as the Footer. When a row opens Reviews, keep focus
in the panel so ⌘L still closes it. A failure link reveals its completed
entry below the live rows. Never open the panel on its own.

## Dialogs

| Element | Value |
| --- | --- |
| Padding | 16 (kit default) |
| Widths | small form 360, confirmation 420, action form 480, settings 760 |
| Title to body | built-in dialog name and alert description retain kit sizing so accessibility names are preserved; body blocks 12 apart (`gap_3`) |
| Paragraphs in a confirmation | 8 apart (`gap_2`) |
| Field | label 10 / 500 / muted, 4 to the control, help text 10 / muted 4 below the control; fields 12 apart |
| Body to footer | 16 |
| Footer buttons | Medium 32 high, 8 apart, right-aligned; Cancel outline, submit primary or danger |

**Settings.** Nav 176 wide, `pr_2`, `border_r_1`; nav rows 28 (`h_7`) and the
"All desks" group label share the same text x (nav + 8). Content `p_4`,
`gap_3`. All UI copy uses `Desk` / `All desks` / `Rename desk…` (never `Space`).
Checkboxes in Settings use `.small()` with 12 px overlay labels (never 14 px).
Deploy rules live under `Automation` (not split into `Connections › Slack`).
The dialog body has a **fixed height** of
`min(560, viewport height - 240)` so the footer and Close button do not move
between sections; the content pane scrolls. Provider cards: `p_3`, `gap_2`,
8 apart, one line of status text that truncates with a tooltip, buttons Small
right-aligned, so every card is the same height (72).

## Palette

- Dialog 560 wide, 96 from the window top, `theme.radius_lg`.
- Search input 32 high, inset 12.
- List `max_h 352` = 11 rows of 32; rows 32, text inset 12, group headers 24, 10 / 600 / muted.
- A titled registry section gets its own group: `{selection} — {section}`.
  Untitled actions keep the selection heading alone. Search matches the
  selection and the action's label and id, not its disabled reason.
- A disabled action keeps its muted label. Its reason is trailing, 10 / muted,
  right-aligned and truncated beyond 240; its accessible name includes the
  full reason.
- Footer hint row 28, `border_t_1`, `px_3`, `gap_3`.

## Toolbar

The toolbar is one row of commands: left of the spacer acts on the **Active
Repository**, and right of the spacer (`[Actions] [Filter] [Refresh]`) is
**Desk-wide** (S100 D1). The 28 px toolbar matches the pane headers, and the
22 px Footer is quieter. Use icons for commands found by position; keep labels
where they help someone find or recognize the action.

| Element | Value |
| --- | --- |
| Row | 28 high, `px_2`, `gap_1` (4), `items_center`; 24 px buttons have about 2 px clearance above and below. |
| Button | kit Small, Ghost, 24 high; icon-only 24 x 24; icon 14 (`size_3p5`), `muted_foreground`, foreground on hover |
| Divider | 1 x 16, `theme.border`, `mx_1`; one between groups, never inside a group |
| Count on Pull and Push | 10 / 400 / tabular, 2 after the icon, only when behind or ahead is above 0; the button grows, the icon does not move |

Groups, left to right. A divider stands at each `|`.

`[Repository › Branch] [PR]` `|` `[Undo] [Redo]` `|` `[Fetch] [Pull ▾] [Push]` `|` `[Branch] [Stash] [Pop]` `|` `[Terminal]` — spacer — `[Actions] [Filter] [Refresh]`

| Button | Visible | Icon (Lucide) | Tooltip and accessibility label |
| --- | --- | --- | --- |
| Repository picker (`toolbar-repo`) | label, 11; `max_w 144`, `min_w 72`, end truncation | `folder`; the Repository mark instead when the Desk has more than one Repository | "Repository {id}" |
| Branch picker (`toolbar-branch`) | label, 11, mono; `max_w 164`, `min_w 96`, middle truncation | `git-branch` | "Branch {name}"; "No branch checked out" when the head is detached |
| PR (`toolbar-pr`) | `#{number}`, 10 | none | "Pull request #{number} · {state}" |
| Undo, Redo | icon only | `undo-2`, `redo-2` | "Undo {what} (⌘Z)", "Redo {what} (⇧⌘Z)" |
| Fetch | icon only | `arrow-down-to-line` | "Fetch"; ⌥-click "Fetch all repositories" |
| Pull | icon, count when behind | `arrow-down` | "Pull · fast-forward" |
| Pull options (`toolbar-pull-menu`) | caret 12 in a 16 x 24 Ghost button, 0 gap to Pull | `chevron-down` | "Pull options" |
| Push | icon, count when ahead | `arrow-up` | "Push" |
| Branch (`toolbar-branch-create`) | icon only | `git-branch-plus` | "Create branch…" |
| Stash, Pop | icon only | `archive`, `archive-restore` | "Stash changes…", "Pop stash" |
| Terminal | icon only | `square-terminal` | "Open in Herdr" |
| Actions (`toolbar-actions`) | icon and label "Actions", 11 | `search` | "Actions (⌘K)" |
| Filter (`desk-filter`) | input, Small, `min_w 96`, `max_w 200`; placeholder `"Filter Desk"` | | accessible name `"Filter Tickets, Work, Worktrees and Pull requests"`, tooltip `"Filter Tickets, Work, Worktrees and Pull requests (⌘F)"` — narrows the left column (`Tickets`, `Work`, `Worktrees`, `Pull requests`) only; `Graph`/`Refs`/`Changes` stay Active-Repository-scoped, `Detail` drops `ui.filter` on files and keeps selection unchanged, and `Summary` stays decoupled (S100 D1) |
| Refresh (`desk-refresh`) | icon only | `refresh-cw` | "Refresh (⌘R)" |

- Pickers keep their names because the name is the state: it says which
  Repository and branch every other button acts on. Actions keeps its word
  because it is the way into everything that has no button.
- Every other button is icon-only. Each keeps its accessibility label and a
  tooltip with the command name and its shortcut. A button never loses its
  identifier (`toolbar-fetch` and so on).
- Fetch and Refresh never share an icon. Fetch brings commits from the remote;
  Refresh reads the Desk again.
- The Pull split has no outline. An outlined control among Ghost buttons reads
  as the primary action, and Pull is not more important than Push.
- A disabled button keeps its place at kit disabled opacity; its tooltip gives
  the reason ("Pull · no upstream"). A Desk with no Repository shows the picker
  as "No repository", hides the branch picker and disables the rest.
- When the Desk has more than one Repository, the tooltips of Fetch, Pull, Push,
  Branch, Stash, Pop and Terminal end with the Repository name
  ("Pull · fast-forward · shop"). With one Repository the name is noise.
- **Filtered empty states (S100 D1):** When `desk-filter` (`!filter.trim().is_empty()`)
  matches nothing in a left-column pane, show pane-specific copy (`No tickets
  match “{filter}”`, `No work matches “{filter}”`, `No pull requests match
  “{filter}”`) with a left-aligned (`items_start`, `p_3`, `gap_2`) Small
  **outline** `"Clear filter"` button (`tickets-clear-filter`,
  `work-clear-filter`, `pr-clear-filter`), never ghost or full-width stretched.

**Narrow window (PO decision D7, `window_min_size = 1100`).** The row never
wraps and never clips a button. It gives up width in this order:

1. Filter shrinks from 200 to 96, then the pickers shrink to their `min_w`
   (flex, no breakpoint).
2. Row under 880 wide: Actions drops its label and becomes icon-only.
3. Row under 760 wide: Undo, Redo, Branch, Stash and Pop move, in that order
   and with a separator between the two groups, into a More menu (`ellipsis`,
   tooltip "More"), which takes the place of the Branch group. Their dividers go
   with them.

The `880` / `760` breakpoints stay defensive and are verified via
`#[gpui_kit::test]` at `860` / `740` px viewports, while live `--demo` design
captures run at `1440 × 900` and `1100 × 640` (where the full icon-only row
fits without hiding commands). The pickers, Fetch, Pull, Push, Terminal,
Actions, Filter and Refresh are always in the row.

## Menus (popup and context)

- Registry popup width: `min_w 180`, `max_w 320`. Checkout, merge, rebase and
  fast-forward truncate the selected branch in the middle so the verb and
  branch tail stay visible. A disabled item gives the reason in a tooltip,
  never as a sentence inside the label.
- Popup row geometry is set once in the vendored kit
  (`vendor/gpui-component/src/menu/popup_menu.rs`, `menu_item.rs`) and listed in
  `HJ-DESK-PATCHES.md`. No menu in the app sets its own.

  | Element | Value |
  | --- | --- |
  | Item row | `min_h 22`, `px_2` (8), no vertical padding beyond centring |
  | Item label | 11 / 400, foreground; disabled at `muted_foreground` |
  | Leading icon or check slot | 14, 6 before the label; every row in a menu that has one keeps the slot |
  | Shortcut | 10 / 400 / muted, right-aligned, at least 16 after the label |
  | Submenu chevron | 12, right-aligned, muted |
  | Section label | 10 / 600 / muted in a 22 row, `px_2` |
  | Separator | 1 px `theme.border`, `my_1` (4), full width of the popup padding box |
  | Popup | padding 4 (`p_1`), `theme.radius`, kit overlay shadow |

  The kit default is a 26 row with 14 px text. In an 11 px window that is two
  steps up, and a 30-item menu grows taller than the window.
- Plain items, submenu triggers and single-line custom items share one height.
  Two-line Agent items grow to fit their contents, even in a scrollable menu.
- `max_h = window height - 16`, scrollable. A titled section begins with a
  non-interactive label (10 / 600 / muted) in the kit's standard row geometry;
  untitled sections still use separators.
- Work Items, branches and Tickets start with Agent & Workspace. For branches
  and Worktrees, actions with confirmations are grouped last under Destructive.
- Keep the first level stable: the Git section starts with the two comparisons,
  checkout and (for local branches) pull and push. Keep the branch or tag name,
  commit SHA and Worktree path directly copyable on their respective targets.
- Fold related variants (creation, merge/rebase, links, graph visibility,
  secondary copies, deletion) one level deep. A lone choice stays direct.
  The Actions palette searches the individual commands without opening a submenu.

## Tooltips

Set once in the vendored kit (`vendor/gpui-component/src/tooltip.rs`).

| Element | Value |
| --- | --- |
| Text | 11 / 400 (`UI_FONT`), one line; wraps at `max_w 280` |
| Padding | `px_2` (8), `py_1` (4); 22 high on one line |
| Shortcut | 10 / 400 / muted, 8 after the text |
| Surface | `theme.radius`, kit popover fill and border, kit `shadow_md` |
| Motion | kit default delay and fade; no slide when Reduce Motion is on |

A tooltip names the control and gives its shortcut, or the reason a control is
disabled. It is the same size as the label it explains: a tooltip that is larger
than the toolbar it annotates reads as an alert.

## Desk setup card

- Card 480 wide, centred, `gap_3`.
- Title `"Set up {desk}"` 11 / 600; subtitle 11 / muted.
- Provider rows: `p_3` (symmetric 12), `gap_3`, `border_1`, `theme.radius_lg`;
  title 11 / 500, description 10 / muted, Small outline button right.

## Squint test

At a blur, the window should read as columns separated by hairlines, an even
28 px header band across every pane top, and quiet rows. Nothing but the
selected row, a blocked bar and filled state chips should pull the eye.
