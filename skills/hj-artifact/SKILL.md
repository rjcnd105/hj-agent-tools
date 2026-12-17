---
name: hj-artifact
description: Publish a report as an ADE Artifact that the owner reads in Herdr, with the `ade` CLI. Use when asked to 정리, 요약 or 보고 work, findings or material for the owner to read later ("이거 정리해줘", "보고서로 남겨줘", "artifact로"), when the `hj-into` skill hands over its filled slots, or when a message says an ADE comment arrived.
---

# hj-artifact

The owner speaks loosely and reads fast. One screen must give them the verdict, the one thing to do, and what is unusual. A writer model turns your material into that screen for a fraction of what it costs you, and the viewer owns every visual choice. The facts are yours.

A one-line answer stays in chat.

## Publish a report

1. Collect the material. A file that already holds the facts goes in by its path (`ade write` also passes its clickable `file://` link to the writer). What only this session knows goes into notes: **the problem, what triggered it and what was measured or compared** (assume they ran multiple agents and won't remember the prompt when reading later), what should get better for the owner and why that was needed, what happened with its causes and numbers, why each choice was made over the other ways, what is unusual, what is left and who owns it, what stays open, and each source's human name together with its URL or file path when one exists so the owner can open it with a click or Cmd-click. Plain facts in any order are enough. The writer sees nothing else, so say who or which system did each thing, mark your own inference `(추정)`, and unpack any non-obvious domain, infra, or financial terms in plain Korean (e.g. `순증 비용: 새로 드는 비용에서 절감분을 뺀 실제 추가 지출`). The owner did not see the work: for every ticket number, round, code name, flag or file the material leans on, add what it is or does in words (`S15: 목록 카드가 보고서의 결론까지 보여 주게 한 작업`).
2. Run the writer. `--to` takes a new file name; the call saves the draft there and prints a `Publish:` command and the report. Nothing is published yet. It usually takes half a minute and can take five, so give the command a 5-minute timeout.

   ```sh
   ade write --to ~/.local/share/ade-drafts/<short-name>.ade.md - <file>... <<'NOTES'
   <notes>
   NOTES
   ```
3. Check the printed report against the material and correct the draft file. The step is done when each of these has been matched to its source: every number, name and date; the `@` lane of each `trace` row; every decision, with who made it (an option the material never rejects is `?`, not `안 함`); what each size or deadline belongs to; and each claim that says more than the material does. Read it once as the owner, who forgot what they asked 30 minutes ago and has only this page: the opening must restore context with facts, not a retelling of who requested the work (`맡기셨다`). Check that status labels say what finished or passed, and the goal, every domain term, the reason behind each choice, and every name must be clear without the material. Then go from source to final draft. For each independent decision find what stays, what changes and any separate handoff, with its endpoints. Check that the first prerequisite outranks a later choice. For incidents verify the time intervals, the scope of impact and what remains unknown after recovery. Correct omissions and overclaims in place, including any lost in a repair. Do not add a second summary or rewrite for taste. The wording is the writer's.
4. Run the `Publish:` command without its label; it prints the artifact id. With a choice to record, do steps 4 and 5 in one call: `id=$(<publish command>) && echo "$id" && ade log choice "$id" ...`.
5. Record the choices you made in the work, one command each, at most 3: `ade log choice <id> --what '<what had to be decided>' --pick '<what you took>' --over '<an option you left>: <why it lost>' --why '<why the pick won>' --under '<heading of the section it decided>'`. Record a choice only when the owner could reasonably have taken the other option and taking it would change the verdict, the ask, what was measured or left out, or how the work was done. Layout, wording and block kinds are never choices. A choice you leave to the owner is a `decision` block and is not recorded. Most reports have none or one.
6. In chat, give the verdict line and the artifact id.

A `decision` block also appears in the owner's Decision Inbox (요청함) once published, and the answer comes back to you as a comment. Do not ask the same question again in chat or with `team_human`.

An image, a video or a `figure` goes into the draft in step 3, by [`SPEC.md`](SPEC.md), with its file in the draft's folder; run `ade check <file>` before you publish.

When the writer fails twice, write the report yourself: `ade write --guide` prints the guide it follows, and `SPEC.md` is the whole language. Save the draft, fix every `error` from `ade check <file>`, and run `ade publish <file> --model <your model id>`.

## When the owner asks about the work

A question the owner types to understand the work behind a report you published (why, how, what does this mean, what if) is answered in chat and kept with the report. Before the answer, run `ade log qa <id> --question '<the question as asked>' --answer -` with the answer you give in chat on stdin. Then give the answer in chat. A message that asks you to do or change something is work and is not recorded. A question about something no report covers stays in chat.

## When a comment arrives

The delivered message is complete: the comment id, the request, the commands to run, and for a pin the block and the quoted part. With several messages on one artifact, do the pins first, then the feedback. Before you rewrite report text for the first time in a session, read "Korean sentences" in `ade write --guide`.

1. A message with a `Decision:` line: the owner chose an option or wrote their own answer. Do the work it decides, then run the command it gives to reply and resolve. It is not a request to reword the block. The same id can arrive twice; ignore one you have already handled. When it says it replaces an earlier decision, follow the new one and undo what the earlier one started.
2. `[Artifact pin]`: rewrite the block under `Source:` (a long block comes from the `Read:` command instead) with its `::kind` and `::` lines kept, and pipe it into the `Patch:` command, with one line on what changed in its `--reply`. That finishes the pin. When the message says `Outdated block:`, that place is gone: find where the request belongs with the `Outline:` command, run the `New draft:` command, edit and publish the file it writes, and end with `Reply:`. When no place fits, ask in the reply and change nothing. A patch changes one block of the published report and leaves your saved file alone. When it is refused because the block changed, run `ade comment show <comment id> --for-agent` and redo the change on the new source.
3. `[Artifact feedback]`: edit the file named on its `Draft:` line, run `ade check` on it, and run its `Publish:` command. `publish` merges your edits with patches made since; after it prints `draft-merged`, read the file again before the next edit. When the file is gone or is not yours, run the `New draft:` command and edit the file it writes. For `stale-draft`, follow the fix line. When a feedback message only asks a question, answer it in the reply and leave the report as it is.
4. `[Artifact question]`: answer with its `Reply:` command, conclusion first, at most 600 characters. Change nothing and do not run `ade log qa` for it.
5. `[Artifact change]`: the owner took another option than you did. Redo what that choice decided, publish with the `Publish:` command, run the `Log:` command with the new pick, then run `Reply:`.
6. For feedback and changes, run the `Reply:` command with one line saying what changed. The owner resolves the comment.

When the owner answers a `decision` block in chat instead, record it so the card closes: `ade decision get <artifact>:<block> --json` gives the current `rev`, then `ade decision answer <artifact>:<block> --rev <rev> (--choice <id> | --text '<their words>') --via agent --json`.

Without the message: `ade comment show <comment id> --for-agent` prints it, and `ade comments <artifact id> --open` prints every unresolved one.

## When `hj-into` hands over its slots

`hj-into` chose what goes in and in what order; the writer chooses the form. Pass the filled slots as the notes, in order, each under its slot name, and open the notes with the lines that apply:

- "The first slot is the conclusion: make it the title and the verdict. Each other slot is one section, in this order; merge the smallest to stay within 5."
- For an explanation with nothing to do: "`status: info`, `ask: none`; `gaps` holds what the material leaves unanswered."
- For several unrelated changes (a mixed commit): "Open with one row per change, in `states` when each change has a state, otherwise in a Markdown table."
- For slots added by `아주 자세히`: "Put these under `## 부록`, after the sections."

Keep `hj-into`'s `(예시)` labels in the notes, and leave out a slot the material cannot fill.
