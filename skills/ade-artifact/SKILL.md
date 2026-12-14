---
name: ade-artifact
description: Publish a report as an ADE Artifact that the owner reads in Herdr, with the `ade` CLI. Use when asked to 정리, 요약 or 보고 work, findings or material for the owner to read later ("이거 정리해줘", "보고서로 남겨줘", "artifact로"), when the `into` skill hands over its filled slots, or when a message says an ADE comment arrived.
---

# ade-artifact

The owner speaks loosely and reads fast. One screen must give them the verdict, the one thing to do, and what is unusual. A writer model turns your material into that screen for a fraction of what it costs you, and the viewer owns every visual choice. The facts are yours.

A one-line answer stays in chat.

## Publish a report

1. Collect the material. A file that already holds the facts goes in by its path. What only this session knows goes into notes: what was asked, what happened with its causes and numbers, what is unusual, what is left and who owns it, what stays open, and the name of each source. Plain facts in any order are enough. The writer sees nothing else, so say who or which system did each thing, and mark your own inference `(추정)`.
2. Run the writer. `--to` takes a new file name; the call saves the draft there and prints a `Publish:` command and the report. Nothing is published yet. It usually takes half a minute and can take five, so give the command a 5-minute timeout.

   ```sh
   ade write --to ~/.local/share/ade-drafts/<short-name>.ade.md - <file>... <<'NOTES'
   <notes>
   NOTES
   ```
3. Check the printed report against the material and correct the draft file. The step is done when each of these has been matched to its source: every number, name and date; the `@` lane of each `trace` row; every decision, with who made it (an option the material never rejects is `?`, not `안 함`); what each size or deadline belongs to; and each claim that says more than the material does. Then look for a fact the owner needs that is missing. The wording is the writer's.
4. Run the `Publish:` command without its label; it prints the artifact id. With a choice to record, do steps 4 and 5 in one call: `id=$(<publish command>) && echo "$id" && ade log choice "$id" ...`.
5. Record the choices you made in the work, one command each, at most 3: `ade log choice <id> --what '<what had to be decided>' --pick '<what you took>' --over '<an option you left>: <why it lost>' --why '<why the pick won>' --under '<heading of the section it decided>'`. Record a choice only when the owner could reasonably have taken the other option and taking it would change the verdict, the ask, what was measured or left out, or how the work was done. Layout, wording and block kinds are never choices. A choice you leave to the owner is a `decision` block and is not recorded. Most reports have none or one.
6. In chat, give the verdict line and the artifact id.

An image, a video or a `figure` goes into the draft in step 3, by [`SPEC.md`](SPEC.md), with its file in the draft's folder; run `ade check <file>` before you publish.

When the writer fails twice, write the report yourself: `ade write --guide` prints the guide it follows, and `SPEC.md` is the whole language. Save the draft, fix every `error` from `ade check <file>`, and run `ade publish <file> --model <your model id>`.

## When the owner asks about the work

A question the owner types to understand the work behind a report you published (why, how, what does this mean, what if) is answered in chat and kept with the report. Before the answer, run `ade log qa <id> --question '<the question as asked>' --answer -` with the answer you give in chat on stdin. Then give the answer in chat. A message that asks you to do or change something is work and is not recorded. A question about something no report covers stays in chat.

## When a comment arrives

The delivered message is complete: the comment id, the request, the commands to run, and for a pin the block and the quoted part. With several messages on one artifact, do the pins first, then the feedback. Before you rewrite report text for the first time in a session, read "Korean sentences" in `ade write --guide`.

1. `[Artifact pin]`: rewrite the block under `Source:` (a long block comes from the `Read:` command instead) with its `::kind` and `::` lines kept, and pipe it into the `Patch:` command, with one line on what changed in its `--reply`. That finishes the pin. When the message says `Outdated block:`, that place is gone: find where the request belongs with the `Outline:` command, run the `New draft:` command, edit and publish the file it writes, and end with `Reply:`. When no place fits, ask in the reply and change nothing. A patch changes one block of the published report and leaves your saved file alone. When it is refused because the block changed, run `ade comment show <comment id> --for-agent` and redo the change on the new source.
2. `[Artifact feedback]`: edit the file named on its `Draft:` line, run `ade check` on it, and run its `Publish:` command. `publish` merges your edits with patches made since; after it prints `draft-merged`, read the file again before the next edit. When the file is gone or is not yours, run the `New draft:` command and edit the file it writes. For `stale-draft`, follow the fix line. When a feedback message only asks a question, answer it in the reply and leave the report as it is.
3. `[Artifact question]`: answer with its `Reply:` command, conclusion first, at most 600 characters. Change nothing and do not run `ade log qa` for it.
4. `[Artifact change]`: the owner took another option than you did. Redo what that choice decided, publish with the `Publish:` command, run the `Log:` command with the new pick, then run `Reply:`.
5. For feedback and changes, run the `Reply:` command with one line saying what changed. The owner resolves the comment.

Without the message: `ade comment show <comment id> --for-agent` prints it, and `ade comments <artifact id> --open` prints every unresolved one.

## When `into` hands over its slots

`into` chose what goes in and in what order; the writer chooses the form. Pass the filled slots as the notes, in order, each under its slot name, and open the notes with the lines that apply:

- "The first slot is the conclusion: make it the title and the verdict. Each other slot is one section, in this order; merge the smallest to stay within 5."
- For an explanation with nothing to do: "`status: info`, `ask: none`; `gaps` holds what the material leaves unanswered."
- For several unrelated changes (a mixed commit): "Open with one row per change, in `states` when each change has a state, otherwise in a Markdown table."
- For slots added by `아주 자세히`: "Put these under `## 부록`, after the sections."

Keep `into`'s `(예시)` labels in the notes, and leave out a slot the material cannot fill.
