---
name: ade-artifact
description: Publish a report as an ADE Artifact that the owner reads in Herdr, with the `ade` CLI. Use when asked to 정리, 요약 or 보고 work, findings or material for the owner to read later ("이거 정리해줘", "보고서로 남겨줘", "artifact로"), when the `into` skill hands over its filled slots, or when a message says an ADE comment arrived.
---

# ade-artifact

The owner speaks loosely and reads fast. One screen must give them the verdict, the one thing to do, and what is unusual. You choose the structure; the viewer owns every visual choice.

[`SPEC.md`](SPEC.md) is the whole language: read it once per session. `ade --help` and each subcommand's `--help` are the reference for flags.

A one-line answer stays in chat.

## Write and publish

1. Name what leads the page: a verdict, a decision to make, or an explanation.
2. Think before formatting. Note privately what caused what, where the time or cost went, what is unusual, what nobody owns, what the material leaves open, and where you chose between options that would each have worked. The step is done when each of the six has an answer or "nothing".
3. Write the header as SPEC.md gives it. `status` is the state of the work the report is about (for a review, the reviewed work): `needs-decision` when the next step is a choice, whoever makes it (the ask names the decider when the material does), `partial` when work remains for someone, `blocked` when it waits on someone else's work, `info` for an explanation with no work. Something the material leaves unmeasured, with nobody asked to measure it, is a `risk` or a gap and leaves `done` standing. `ask` is one action for the owner, within 36 characters (the card shows two lines), followed by its size in parentheses when the material gives one: how long it takes the owner, or how many items.
4. Write at most 5 sections. Each heading states a finding. The first sentence of a section says what follows from it, because the first screen shows only that sentence. Then blocks, a few sentences, or both; a `todo`, when work is left, goes in the last section. The card in the grid shows the title, the verdict, the ask and one row of the first `stats`, `trace`, `compare`, `decision` or `states` block (for `states`, its summary band): put the block that identifies the report first.
   - what happened, in order, with causes: one `trace`, with the proving number in each row and `~` naming the phases when there are several. When discovery order differs from causal order, the first sentence gives the chain in cause order ("A라서 B, 그래서 C").
   - items against states (works, fails, unverified, or a graded 판정): `states`, with the state words SPEC.md lists.
   - numbers that moved: `stats`, with the limit a value is judged against in its note.
   - options: `compare` with `pick=` and a `결정` column; a choice the owner makes now: `decision`.
   - work left: `todo`, with owner and due left empty when the material gives none.
   - anything else: sentences or a Markdown table; `figure` when no block can say it.
5. Mark with `!` what an expert would not have predicted, at most two in a block. Mark your own inference `(추정)` and a made-up illustration `(예시)`. Everything unmarked is stated in the material.
6. End with `## 출처`, one line per source you read; files it links that you did not open share one line.
7. Read the title, the verdict, each heading and each first sentence by the test in "Korean sentences" and rewrite the ones that fail. Save the file as `~/.local/share/ade-drafts/<short-name>.ade.md`, with its images in the same folder. Run `ade check <file>`. Fix every `error`; for each `warn`, fix it or keep it on purpose. When the same message survives two rounds, publish if it is a `warn`, and report the message to the owner if it is an `error`.
8. Run `ade publish <file> --model <your model id>`. The same file always publishes to the same artifact. In chat, give the verdict line and the artifact id.
9. Record the choices from step 2, one command each, at most 3: `ade log choice <id> --what '<what had to be decided>' --pick '<what you took>' --over '<an option you left>: <why it lost>' --why '<why the pick won>' --under '<heading of the section it decided>'`. Record a choice only when the owner could reasonably have taken the other option and taking it would change the verdict, the ask, what was measured or left out, or how the work was done. Layout, wording and block kinds are never choices. A choice you leave to the owner is a `decision` block and is not recorded. Most reports have none or one.

Each number, measured or a limit, is stated once in the body, in one block; elsewhere refer to it in words. The header may repeat the numbers the verdict rests on. The body adds to the verdict.

## Korean sentences

Write 말하듯이: the way you would tell the owner across a desk. The test for a sentence: say it aloud to a colleague who has not seen the work. It passes when you would say it in exactly those words and the colleague would not ask "무슨 뜻이야?".

- The subject does what it really does. People, teams and systems act; a document or an analysis only holds or lacks something. "자료는 어느 쪽도 권하지 않는다" becomes "어느 쪽이 나은지는 자료에 없다".
- Unfold stacked nouns into a clause with a verb: "응답 유실" becomes "응답을 받지 못했다", "결제 키 재요청 시" becomes "같은 결제 키로 다시 요청하면".
- One fact per sentence, the cause first, joined with ~해서 or ~라서. After a number, say what it means for the owner: "10분 안에 도착한 알림은 95%였다. 목표 98%에 10건 모자란다."
- Something missing is said as who has not done what: "지연 알림 연결은 일정이 없다" becomes "지연 알림을 언제 붙일지 아직 아무도 정하지 않았다".
- Use the word the owner says at work. A loanword in everyday use stays (컨슈머, 롤백, 배포); a translation nobody says ("소비 프로세스") gives way to it. A label only the team knows (a slice or round number, a ticket id, a variable name) becomes the thing it names: "r2 검사" becomes "두 번째 수정 뒤의 검사".
- Sentences end in plain ~다, and a block row is a short phrase. Refer to a block by what it shows ("대조가 늦어지는 과정"), since the viewer decides where it sits.
- Take the direct verb: "규제에 대해 논의한다" becomes "규제를 논의한다", "분석을 통해 알았다" becomes "분석해 보니", "AI에 의해 생성된" becomes "AI가 만든", "경쟁력을 가지고 있다" becomes "경쟁력이 있다", "높일 수 있다" becomes "높인다", "늦어진 것이다" becomes "늦어졌다".
- Punctuate with commas, periods and parentheses. A list inside a sentence uses commas ("저장, 뷰어, 도구").

## When the owner asks about the work

A question the owner types to understand the work behind a report you published (why, how, what does this mean, what if) is answered in chat and kept with the report. Before the answer, run `ade log qa <id> --question '<the question as asked>' --answer -` with the answer you give in chat on stdin. Then give the answer in chat. A message that asks you to do or change something is work and is not recorded. A question about something no report covers stays in chat.

## When a comment arrives

The delivered message is complete: the comment id, the request, the commands to run, and for a pin the block and the quoted part. With several messages on one artifact, do the pins first, then the feedback.

1. `[Artifact pin]`: run its `Read:` command, rewrite that one block with its `::kind` and `::` lines kept, and pipe the new block into its `Patch:` command. A patch changes one block of the published report and leaves your saved file alone. When the patch is refused because the block changed, run `Read:` again and redo the change.
2. `[Artifact feedback]`: edit the file named on its `Draft:` line, run `ade check` on it, and run its `Publish:` command. `publish` merges your edits with patches made since; after it prints `draft-merged`, read the file again before the next edit. When the file is gone or is not yours, run the `New draft:` command and edit the file it writes. For `stale-draft`, follow the fix line. When a feedback message only asks a question, answer it in the reply and leave the report as it is.
3. `[Artifact question]`: answer with its `Reply:` command, conclusion first, at most 600 characters. Change nothing and do not run `ade log qa` for it.
4. `[Artifact change]`: the owner took another option than you did. Redo what that choice decided, publish with the `Publish:` command, run the `Log:` command with the new pick, then run `Reply:`.
5. Run the `Reply:` command with one line saying what changed. The owner resolves the comment.

Without the message: `ade comment show <comment id> --for-agent` prints it, and `ade comments <artifact id> --open` prints every unresolved one.

## When `into` hands over its slots

`into` chose what goes in and in what order; you choose the form. Start at step 3 of "Write and publish".

- The first slot (what it is, or the conclusion) becomes the title and the verdict, stated as a finding.
- Each remaining slot becomes one section with a finding as its heading; merge the smallest slots to stay within 5.
- An explanation with nothing to do is `status: info` with `ask: none`; `gaps` holds what the material leaves unanswered.
- Several unrelated changes (a mixed commit) open with a `states` block, one row per change, when each change has a state (됨, 안 됨, 미확인); otherwise with a Markdown table.
- Slots added by `자세히` extend the sections they belong to; slots added by `아주 자세히` go under `## 부록`.
- `into`'s `(예시)` label stays as the `(예시)` mark, and a slot the material cannot fill stays out.
