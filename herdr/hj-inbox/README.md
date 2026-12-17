# Decision Inbox for Herdr

**요청함** collects every decision that waits for you: questions agents queued with `team_human`, in a run or not, and `::decision` and `::form` blocks in ADE reports. Answer in the inbox, the report viewer or the team flow window; all three show the same answer, and the agent gets it once.

The inbox needs current `ade` and `hj-team` commands as well as the mod. From the repository root:

```sh
just build       # ade and the other tools in this repository (needs cargo and bun)
just hj-team     # the hj-team CLI and daemon
just herdr-mods  # all hj-* mods; a running Herdr loads them at once
```

Open **요청함** from the command palette, or run `herdr-app do mod.open --name hj-inbox`.

## Put the inbox in the right panel

In a layout with `hj-tabs`, add this entry immediately after `artifacts-entry` in `tabs-row.children`. Use 33 px for each entry (30 px button and 3 px gap). Hover the icon for the name and open count; the dot indicates unread cards.

```json
{
  "id": "inbox-entry",
  "type": "block",
  "content": { "mod": "hj-inbox", "props": { "role": "button" } },
  "size": { "px": 33 }
}
```

Add this block after `teams` in the `panel-body` stack inside `panel`:

```json
{
  "id": "inbox",
  "type": "block",
  "content": { "mod": "hj-inbox", "props": { "role": "panel" } }
}
```

The button toggles the panel. The command palette, notification and team flow open that same panel. Use the small expand icon in the panel header to open the inbox in the larger floating window without losing your current tab, filters or selection. Click a question or press Enter to read the full card. Use **‹ 목록**, the mouse back button or Esc to return to the list without changing filters. Back closes a picker or editor first. Esc also cancels a preview first. To use ⌘[ in this panel, add `"mod:hj-inbox": { "cmd-[": "hj-inbox.leave" }` to `keys.json`. From the list, ⌘[ keeps Herdr’s previous-agent action. In layouts without the panel, the command opens a separate window.

For a shortcut, add `"<chord>": "mod.open:hj-inbox"` with a free chord to `keys.json` under `global`.

## Dock badge and toasts

The **보고서** button (`hj-artifacts` with `role: "button"`) sets the Dock badge to the number of open cards: decisions, forms and actions such as a login. Snoozed cards are not counted.

It also shows a toast when unread decisions arrive under **막힌 결정**. Decisions that arrive together share one toast with their count (**결정 필요 3건**), and each question is announced once unless it changes. Forms, actions and decisions that go on with the recommendation raise the badge only. A toast for a single decision shows its question, except when the decision asks for access or the question looks like it holds a password, token, email address or signed link; then, as for several decisions, it says only **눌러서 요청함 열기**. Clicking a toast opens the inbox.

Without that button in the layout there is no badge and no toast; the inbox still works. Turn either off with **요청함 배지** and **새 결정 알림** in the 보고서 settings.

## Answer a card

The inbox has three tabs:

- **답변 대기**: cards to answer, grouped as **막힌 결정** (work is waiting), **권고안으로 진행 중** (work continues with the recommendation), **폼·조치**, and **미룬 항목** (collapsed and not counted).
- **전달 대기**: answers the agent has not received yet, with the reason when it is known.
- **처리됨**: everything else you answered or dismissed. The full history is read only while this tab is open.

**프로젝트** and **런** narrow all three tabs; a report linked from a run appears under that run too. **초기화** clears both.

Open a card to see the question, its background, the recommendation, the source and what each option gains, costs and changes. In the side panel, **‹ 목록** returns to the filtered list.

**직접 답변** (R) focuses the original live agent’s chat without pasting text or submitting an answer. The card stays open until the answer is recorded. If that session ended or is disconnected, write your answer in the popup instead. It stays in **전달 대기** until delivered. A saved draft reopens in the popup, as does **답변 수정** for an existing answer.

Follow-up actions (including snooze, dismiss, offline reply and recipient selection) and scope filters open above the card at the pointer, or next to their button when using the keyboard. Click outside to close without submitting. Reopening a reply on the same question restores text put aside this way during the session.

**바로가기** focuses the asking agent without sending a message or changing the current selection. For a team question it targets the role that asked, not the PO who receives the answer. It is disabled when that agent is unavailable.

**추가 설명** asks the agent to explain the tradeoffs and its recommendation in the terminal. **터미널에서 대화** sends the question and options first so you can ask a follow-up without repeating them. Both open the conversation after sending, without recording a decision or submitting your preview. If the original agent is unavailable, pick a live agent or press Esc to cancel.

| Key | Action |
| --- | --- |
| `↑` `↓` or `j` `k` | Move between cards |
| `A` | Preview the recommended option |
| `1`–`9` | Preview an option |
| `Enter` | Confirm the preview and go to the next card. On an action without options, press it twice: once to preview, once to confirm. On a form, open the report |
| `R` | Focus the live chat, write an offline reply, or edit an existing answer |
| `S`, then `1` or `2` | Snooze for an hour, or until 9:00 tomorrow |
| `X`, then `Enter` | Dismiss |
| `O` | Open the report at the block |
| `T` | Send the card context and open the agent conversation |
| `Esc` | Close the filter list, or cancel the preview or input; press again to close the inbox |

To change an answer, open it in **전달 대기** or **처리됨** and choose an option or press `R`. The new answer is delivered as a new message. Text you are writing there stays when the old answer finishes delivery, and is dropped only if the question or the answer itself changes.

**링크 열기** opens `http` and `https` addresses only. **파일 열기** opens documents inside the card's project (Markdown, text, log, JSON, CSV, PDF and images). It refuses scripts, apps and anything outside the project, including through a symbolic link.

## When an answer does not arrive

An answer is saved even when its agent has ended. Open **전달 대기** and do what the card offers:

- **Not sent yet, or the attempt failed or expired** (**받을 에이전트 선택**): pick an agent. Agents in the same run come first, then agents in the same project. An agent marked **막힘** cannot be picked, and agents on a disconnected machine are not listed. The agent that asked through `team_human` can also fetch the answer with `get`.
- **Sent, but the agent ended before reading it** (**다시 보내기**): sending it again saves the same answer as a new one with its own id, so do this only when you want the agent to act on it. Form responses have no such button; change and resubmit them in the report.
- **Reserved or sent, waiting for the receipt** (**전달 예약 중**, **전달 영수증 확인 중**): nothing to do.
- **Sent by an older version** (**전달 확인 불가**): the inbox cannot tell which terminal got it. It says so and never resends on its own.

One open screen at a time (the 요청함 button or window, the 보고서 button, or a team screen) watches the stores and finishes deliveries left over from earlier; the others reload when it signals a change. When it closes, another takes over within 30 seconds. If Herdr closes before delivery, the next of these screens finishes it from the saved answer. Several open screens still send once. The one exception is a message that was sent but whose receipt was never recorded, for example because Herdr stopped in between: the agent can then get the same message twice, with the same `Decision:` id.

The inbox reads the ADE store and the `ade` path from the 보고서 settings and finds `hj-team` on `PATH` or in `~/.local/bin`. If one of them fails, its last cards stay on screen with an error line, and the other keeps working.

Card format and delivery rules: [contracts §5](../../skills/hj-team/references/contracts.md#5-decision-card-v1).

## QA

```sh
node --test tests/herdr-mods/hj-inbox.test.mjs tests/herdr-mods/decision-*.test.mjs

# End to end, with a real ade, the hj-team script and a fake hc in temporary folders
cargo build --locked --manifest-path crates/ade/Cargo.toml
node --test tests/decision-inbox.e2e.test.mjs

# Check the install in a temporary folder, leaving the running app alone
HERDR_APP_HOME="$(mktemp -d)" just herdr-mods
```

The end-to-end test uses the debug build at `crates/ade/target/debug/ade` and is skipped when that is missing. Set `ADE_INBOX_TEST_BIN=/absolute/path/to/ade` to test another binary.
