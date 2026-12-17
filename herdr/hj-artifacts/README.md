# Artifacts for Herdr

`just herdr-mods` copies the mod and its shared JS helpers into the app home. Open **보고서** from the Herdr command palette, or run `herdr-app do mod.open --name hj-artifacts`. The same action opens, selects, or leaves the tab for the active space. Set **저장 폴더** and **CLI 경로** from the gear or Mod Configs.

To add the entry button to a personal layout, insert this block into `tabs-row.children` after `tabs` and before `skillshare-toggle`:

```json
{
  "id": "artifacts-entry",
  "type": "block",
  "content": { "mod": "hj-artifacts", "props": { "role": "button" } },
  "size": { "px": 100 }
}
```

To bind `⌘⇧A`, add `"cmd-shift-a": "mod.open:hj-artifacts"` to `keys.json` under `global` if the chord is free. Installation does not overwrite the personal layout or key bindings.

`⌘[` is Herdr's previous-agent key, so it leaves the tab. To make it go back from a report to the list, add `"mod:hj-artifacts": { "cmd-[": "hj-artifacts.leave" }` to `keys.json`. In the list it still shows the previous agent.

## Reading a report

Cards render the report’s status, title, verdict and first overview block from `ade list`’s `row.face`. The block wraps at the card width and is clipped at the bottom. If there is no projected block, the card shows the report’s lead when available. Without a usable face, the title, verdict, and ask come from the list row.

Open a card with a click or `Return`. The viewer loads schema 1 from `ade view`, starts at the overview, and continues into the full report in the same scroll area. Finding sections (`##`) carry numbered headings; `## 부록` renders as a collapsible reference drawer (collapsed by default in scroll mode, auto-expanded when jumping to an appendix pin or block), and `## 출처` renders as a muted reference footer with direct click / `⌘`-click source link chips (right-click copies the address). Markdown links across the report and Q&A answers open directly on click (`http(s)` in the browser; `file://` and workspace files in the system opener, with `⌘`-click opening in the background on macOS, an explicit path confirmation bar for files outside the report's workspace `cwd`, and executable scripts/apps blocked). In full body view, clicking a `::states` summary band group filters the table below to that group, and clicking a `::decision` option previews it before you confirm ([Decisions and forms](#decisions-and-forms)). Use `⌥↓` / `⌥↑` to move between headings, `1`–`5` to jump to a finding, `0` to return to the overview, and `Esc` or the mouse's back button to return to the grid. A new version of the open report loads automatically, including when returning to the tab. `⌘R` reloads it on demand. Opening a report marks only the version that was loaded as seen; a newer version can still show the unread dot. Images come from the CLI's app-relative cache; if Mermaid could not be compiled at publish time, the viewer shows the source and the warning instead.

**내 차례** shows reports that need a decision or have an ask, newest first across authors, with confirmed reports last. The CLI applies `list --my-turn` before pagination, together with space scope and search. The settings gear offers **이어 읽기** and **한 절씩 읽기**, and **읽기 가이드** (off by default). Step mode starts at step `0` (개요); `⌥↓` or `Space` advances and `⌥↑` or `Shift+Space` goes back. Long sections can scroll within a step.

The report body uses the same width rules for video previews and images. A video shows the short looping preview when available, otherwise its poster, otherwise a placeholder with the stored file name. Click the video to open the original in the system's default player using `ade open`. The overview can show a still poster; neither the overview nor cards display the animation. Use the same block pin control as for an image.

## Confirming and deleting reports

Right-click a card for its menu. Opening a report only clears its unread dot; **읽음 (확인했음)** also marks the card **✓ 확인했음** and moves it behind every unconfirmed report. A confirmed report leaves **활성** for **종료 · 확인했음** even while its author is live. **확인 취소** restores its usual place. The mark applies to that version on this machine, so a new version returns to the usual order.

**삭제…** asks first. **취소**, a click outside the dialog or `Esc` closes it without deleting anything. **영구 삭제** removes every stored version, attachment, comment and decision record, and cannot be undone. The original files and drafts outside the store stay.

Both actions apply to the version shown on the card when you opened the menu. If a newer version has been published since, nothing changes and the list refreshes; read the new version, then try again.

## Decisions and forms

The viewer, the history panel, the Decision Inbox (요청함) and the team flow window show the same answer, because ADE stores one answer per `::decision` block.

Click an option or **이 안 선택** to preview what follows from it, then **선택 확정 · 보내기** to confirm. **취소**, a click outside or `Esc` drops the preview. **직접 답변** takes an answer in your own words; `⌘↵` saves it. Confirming saves the answer first and then tries to deliver it, so the answer is kept even when no agent is there to receive it. To change an answer, confirm another option or write a new one: it replaces the old answer and is delivered as a new message. A decision dismissed in the inbox shows **제외됨** and can be answered the same way. If another screen answered first, the viewer keeps that answer and tells you.

A question pinned to an option row is only a question. It never counts as choosing that option.

Submitting a form saves your responses; **에이전트에게 전달** sends them. Pressing it again never sends the same responses twice: it shows their delivery state, such as **이미 전달됨**. If they were never sent because the agent ended, choose a recipient and press it again. To send responses that were already sent, change and resubmit them.

Delivery status appears under the decision in **히스토리** or under the form's feedback. **다시 시도** sends an answer that never went out to the recipient you choose. **다시 보내기** appears when the agent ended before reading a decision; it saves the same answer under a new id and sends that.

A decision's answer is stored as a pin but shown only as a decision, not among the pins. It cannot be resolved, reopened or deleted there; change it on the decision itself.

The **보고서** button in your layout also sets the Dock badge to the number of open Decision Inbox cards and shows a toast when new decisions block work, even while the window is hidden. Decisions that arrive together share one toast, and sensitive questions are not previewed in it ([details](../hj-inbox/README.md#dock-badge-and-toasts)). Turn them off with **요청함 배지** (`decisionBadge`) and **새 결정 알림** (`decisionToast`); both are on by default, and answers are delivered either way. Without the button in the layout there is no badge or toast.

Decisions need an `ade` with `ade decision`. With an older one the options stay readable, and the block says **답변하려면 ade를 업데이트하세요**.

## History, pins, and feedback

Open **히스토리** from the report toolbar or press `h`. The same panel opens as a sheet in a narrow pane. It shows version changes, choices, questions from the terminal, pins, and whole-report feedback in time order. **전체**, **의견**, **핀**, **선택**, and **질문** filter the stream. **질문** includes logged Q&A and ask threads; **미해결** hides resolved top-level threads, not answers under an expanded entry. Attached threads appear under their visible entry instead of repeating in the stream. A version divider with attached feedback can also be expanded. If the entry is hidden, its comments remain as feedback. Reports from an older CLI still open without history. Choices and Q&A alone do not open the panel automatically.

Click an entry to expand it. A collapsed Q&A shows the answer’s first line; expanding it renders the whole answer as Markdown. Click **↗** to jump to its block; on a version row, repeated clicks cycle through its surviving changed blocks. A full-report block with choices or Q&A has a **◆** (with a count when there is more than one). Click it to see that block’s history and pins; **이 블록 ×** clears the filter. With focus in the panel, use `↑` / `↓` to move, `Enter` to expand or collapse, and `b` to jump to the block. These keys go to the composer while it has focus.

On a choice, **왜?** asks for its reasoning; on a Q&A, **더 쉽게** asks for a simpler answer. Both send once and show **답 기다리는 중** until a refresh shows that the ask was resolved or deleted. **질문** opens an entry-specific composer. Expanded choices display the currently applied option (`현재 적용`) alongside each alternative card; to request a different option, click the alternative (or **이 대안으로 변경**) and then **변경 요청 보내기**. While a switch request is open, the requested option shows **변경 요청 중** and duplicate switching is locked. **숨기기** likewise requires two clicks and calls `ade log hide`; it does not delete the threads. Click **취소**, click outside the confirmation button, or press `Esc` to cancel. Questions and change requests use the normal comment delivery queue and recipient selection. Dismissing the recipient picker cancels the waiting action. A preset question is not sent if an unresolved ask appears while the picker is open.

In the full report, right-click a paragraph or row for **질문·의견 남기기** or a preset question (`이해 안 됨`, `더 깊게`, `예시`, `근거`). Press Esc or click outside to dismiss. Hover gives a subtle tint; the reading guide makes it stronger. The gutter `+` still pins a block or typed row, and selecting text shows the selection toolbar. Existing prose pins can use a range reported by the host; no selection is needed for history. The overview shows neither pins nor history markers. Row indices are zero-based in the block’s `ade view` JSON, not in the Markdown source. Pins the CLI can no longer place are marked **이전 버전** in the stream, with no jump link.

A live author receives comments by default. When the author ends, choose a live recipient in this space; a comment waits for that choice, while a decision is saved without it. Use `c` to pin the current block, `n` / `p` to move among pins, `e` to resolve or reopen a pin, `f` for report feedback, `r` for the picker, and `g` to go to the recipient. `⌘↵` sends; `Esc` closes the editor and keeps the draft. Entry drafts are saved as `entry:<id>`. The mod invokes `ade` for history/comment mutations; it does not write history or comment records directly.

Draft text is written to the mod's localStorage 400 ms after typing, flushed on close, and removed after the CLI saves the comment. An older editor's timer cannot replace a newer draft. A draft on an older row or quote remains readable under **저장된 초안**; start a new pin on the current version rather than silently moving the old draft. Comment records and delivery claims are written through `ade`. The configured CLI must support `ade decision list --state active`, `ade deliver claim --route`, `status --json`, `refresh`, `release`, `sent`, and `delivered`; decision delivery also uses `claim --recipient`. On restart the mod reconciles pending local entries with ADE before sending. Decisions and form responses keep a separate local queue and are recovered from `ade decision list` even when that queue is lost ([delivery rules](../../skills/hj-team/references/contracts.md#delivery)). A passive `sent` receipt only means the notice was queued: the mod watches it for hook drain and takes it back for HC delivery if the recipient goes idle first. Only one screen can take a notice back at a time, so two open mods do not send it twice. On restart and before sending, the mod checks whether ADE still considers the comment open. For deleted or resolved comments it removes only that comment’s pending notice and local journal entry without sending. The queue keeps running when the reports tab is hidden. **다시 시도** reuses the saved comment when the delivery library permits a retry.

## QA

```sh
node --test tests/herdr-mods/{hj-artifacts*,agent-delivery*}.test.mjs
# Optional: use a real ADE binary for the restart matrix (isolated stores, simulated recipients).
ADE_DELIVERY_TEST_BIN=/absolute/path/to/ade node --test tests/herdr-mods/hj-artifacts-delivery.test.mjs
herdr-app check "${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods/hj-artifacts"
herdr-app do tab.new --name 'Artifacts QA' --mod hj-artifacts --props '{"store":"/absolute/fixture/store"}'
herdr-app do hj-artifacts.dump
herdr-app do hj-artifacts.end
herdr-app do hj-artifacts.dump
```

Use Node 22.7 or newer for `.js` ES module detection. The QA tab can coexist with the regular Artifacts tab. It defaults to All spaces and `store` overrides only this copy's store. Add `"open":"all-kinds-v2"` to open a published fixture directly. `dump` only writes from a tab with `store` props, to `data/hj-artifacts/qa/dump.json` under the app home. In the viewer it reports measured section offsets, overview and pane heights, full-depth block counts, and cache results. `next-section`, `prev-section`, `back`, and `refresh` use the normal grid or viewer handlers. On QA tabs, `open-current` opens the selected card, and `home`/`end` move within the grid and start a new `grid_frame` sample. The dump reports the time from the first shown render to a card layout (`first_card_ms`), plus the number of cards built, elapsed JS build time and time to the first layout callback for a sampled frame. These are not GPU presentation timings. The 1.5-viewport prefetch can start page two without a scroll; to see exactly one request on entry, split the viewport until the first 24 Ended cards extend beyond that range.

Use these tab props to compare the same report or grid without changing the regular settings:

| Prop | Values |
| --- | --- |
| `readingFlow` | `scroll`, `step`; overrides **읽기 방식** |
| `overview` | `now` (default), `ask-first`, `leads` |
| `cardFace` | `rows1` (default), `rows2` (comparison tab only) |
| `myTurn` | `true` starts with **내 차례** selected |
| `readingRuler` | `true` or `false`; overrides **읽기 가이드** |
| `gridSamples` | `5` in a QA tab adds the five raw samples and reports their median in `grid_frame` |

The viewer dump includes `pane_width`, `overview_variant`, `reading_flow`, and `reading_step`. `qa-step-space` and `qa-my-turn` exercise the normal navigation and filter handlers without synthetic pointer or keyboard input.

For comment QA, use a fixture tab with only `{"store":"/absolute/fixture/store"}` and open its report with `home` then `open-current`. Keep the same tab props across restart because the host scopes localStorage by the mod and props. `qa-comments-row`, `qa-comments-prompt`, and `qa-comments-draft` exercise the row composer, preset request, and whole-report draft with fixture values. `qa-comments-open` and `qa-comments-close` open and close feedback. `qa-comments-retry` retries the first retryable thread. `dump` also reports `pins`, `drafts`, `delivery`, `sidebar_open`, `sidebar_sheet`, and `prose_selection_event`.

`qa-history-open` opens the panel. `qa-history-expand` toggles the selected (or first) choice/Q&A; `qa-history-why` and `qa-history-switch` use the selected (or first) choice and the same send/confirmation path as clicks. `qa-history-block` filters to the selected (or first) choice/Q&A with a block. Use a disposable store and simulated recipient for sending QA. `dump` adds `history` (`id`, `kind`, `expanded`, `block`), `history_filter` and the most recent `history_frame` (sample number, top-level rows and JS build ms). The sample measures description construction only, not GPU rendering.

Refresh asks the CLI to revalidate the already loaded prefix in one request. The CLI may remove a card from the filter after a republish, even when the total count stays the same. Refresh replaces that prefix and resumes at the new cursor.

The 300-card test fixture in `tests/herdr-mods/hj-artifacts-fixture.mjs` can generate JSON with `node …/hj-artifacts-fixture.mjs generate > <store>/fixture.json`. For live use without `ade`, set the CLI path to a small executable wrapper that runs the fixture script with Node and passes `"$@"` unchanged. The fixture accepts the same `list` arguments and returns header-only faces.
