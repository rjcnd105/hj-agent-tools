# ADE report language

One plain-text file, `<name>.ade.md`. You state meaning; the viewer owns form, layout and emphasis. The whole language is a 6-field header, 7 block kinds and a few marks. `ade check <file>` is the judge of every rule here.

## Header (lines in this order)
```
# <title that states the finding>
goal: <what should get better, for whom, and why that was needed: at most 90 characters> | none
> <verdict: what happened and what to do, at most 140 characters, readable alone>
status: done | partial | blocked | needs-decision | info
ask: <one action for the reader: object + verb, at most 36 characters; then its size (time or count) in parentheses when the material gives one> | none
risk: <the one thing that would make the verdict wrong> | none
gaps:
- <something the material does not settle>      (at most 3, or the single line `gaps: none`)
```
The reader did not see the work and will not open its sources. `goal:` is drawn above the verdict; write `none` when the material gives no aim, and never infer one from the result. `ade check` warns when the line is missing. It also warns on numbers the work gave its own parts (S15, r1, D3): say in words what the part is or does. An exact code follows in parentheses only when the reader must type or search for it.

`info` is for explanations (a commit, a paper, a concept): there is no work whose state could be reported. Rules the gate enforces: `status: done` and `status: info` are refused when `ask` is not `none` or any `todo` row has an empty owner or due. Open `gaps` do not block either; they are what the material leaves unanswered.

## Body
- At most 5 `##` sections, not counting `## 출처` and `## 부록`. A heading states what the section shows ("경보는 결제에서 울렸지만 원인은 DB였다"), not a topic ("원인").
- Prose is Markdown: paragraphs of at most 3 sentences, lists, tables, `code`, `![alt](path)` images.
- Write a local video on its own line like an image, `![alt](clip.mp4)`; it plays as a short silent preview.
- A block starts with `::kind key=value` and ends with `::`. Blocks never nest. Rows are `a | b | c`.

## Marks (usable in any row or node)
A mark is attached to what it marks, with no space after it: `!480ms`. A mark character inside `code`, or followed by a space, is plain text. Marks work inside Markdown table cells too.
- In prose, highlight key phrases with `:mark[text]{hl}` (finding), `{ok}` (good result), `{warn}` (cost or risk) or `{est}` (estimate).
- `!` before a value or at the start of a row: the anomaly, the peak, the bottleneck or the surprise. More than two in one block draws a warning. `!` is no state: a failure is a state word, and a failed surprise is `!실패`.
- `+` before a value: recovered or good.
- `?` before a value or alone in a cell: not verified, unknown or untested. Drawn in the warning tone.
- `(추정)` at the end of a sentence or row: the author inferred this; the material does not say it. It marks the whole sentence or row, so an inference gets its own. Everything unmarked is stated in the material or computed from its numbers.
- `(예시)` at the end of a sentence or row: an illustration the author made up to explain. Drawn with its own tag.

## Block kinds
| kind | use it when the reader must see | rows |
|---|---|---|
| `stats` | a few numbers and how they moved | `label | a -> !b -> +c` (states named once with `axis="평소, 사고 중, 롤백 뒤"`; a note column may follow) or `label | !value | note`; a target or limit the value is judged against goes in the note (`기준 0.5ms`) |
| `trace` | what happened: where, when, and what caused what. One block replaces timeline, causal chain, flow diagram and steps. | optional first line `path: A -> B -> C; C -x D` (the fixed picture; `-x` = exists but not used). Then rows `time @node | what | datum`. `time`, `@node` and `datum` are each optional: a row with neither time nor node is `what | datum`. `@node` must repeat a node name of `path:` exactly; a row about something outside the picture has no `@`. A row starting `!` is the bottleneck or the anomaly. An optional line `~ name` opens a named phase that runs until the next `~`. |
| `compare` | options against criteria | a Markdown table, options as rows. `pick=<row>` is the recommendation and is drawn first. A column named `결정` holds each option's outcome (바로, 다음 분기, 안 함). Numeric columns get bars automatically. |
| `decision` | a choice the reader must make now | first line the question, then `- option | consequence`, plus optional indented impact lines under each option (`+ 효과: ...`, `- 감수: ...`, `> 선택 후: ...`, `~ 되돌림: ...`) so the reader can preview gains, costs/risks, next execution, and reversibility before confirming; optional attributes `pick=` (when the material or you recommend one) and `defer="<date>: <what happens if left>"` (when the material gives a date) |
| `states` | items against states: what works, what fails, what is unverified | a Markdown table, items as rows. Write 완료 for finished work, 확인 for a verified fact, 통과 or 실패 for a test, 미확인 for an open check. Also accepted: 됨, 예, 성공, 확인됨 (works); 안 됨, 안됨, 아니오, 불가, 실패함 (fails). Or a mark with one of them, or `?`. A column named `미확인` holds what exactly is unverified, items separated by `,`. Under a column named 표시, 확인, 결과 or 상태 an empty cell means 미확인. The first column names the item. Another column is a state column when every non-empty cell is a state word, a mark, or a change written `실패 -> 통과`; other columns (비고, 근거) are free text. A change is grouped and coloured by its final state. The renderer adds a summary band, worst group first (안 된 것, 일부 미확인, 전부 확인됨), and puts each row in one group: across separate state columns the worst state wins, so write before and after as one change cell. Each group shows its number of rows; 일부 미확인 also shows the number of items still open as `남은 확인 N`. A plain Markdown table never gets a band. When a column is titled `판정` and holds at most 4 distinct values of your choosing (for example 유지, 일부 변경, 변경), the band groups by those values. |
| `todo` | follow-up work | `what | owner | due`; leave owner or due empty when the material does not give it (drawn as 미정 in the warning tone) |
| `figure` | a picture nothing above can express | `lang=mermaid|svg`, `alt="..."`, body = source. Mermaid is drawn when the compiler is installed; otherwise, and for any other language, the source is shown as code with a warning. |

## Depth (the viewer decides, nothing to write)
- Level 1, one screen: header, `stats`, the `trace` picture with its `!` rows, the picked row of `compare`, `decision`, the `states` band, gaps.
- The card in the grid shows the title, the verdict, the ask on two lines, and one row of the first `stats`, `trace`, `compare`, `decision` or `states` block in document order (for `states`, its summary band). With no such block it shows the first sentence or table row.
- Level 2: every section in full.
- Level 3: `## 부록` (secondary backup details, collapsed by default in the viewer) and `## 출처` (the last section, one line per source; use clickable Markdown links `[설명](https://...)` or `[설명](file:///...)` whenever a URL or local file path exists so the viewer opens it directly on click or Cmd-click).

## Example
```
# 캐시 키 변경이 CI를 3분 30초 느리게 했다
goal: 개발자가 검사 결과를 기다리는 시간을 전으로 되돌린다. 11월 말부터 기다림이 길어졌다.
> 11/28 캐시 키 변경 뒤 CI 중앙값이 6분 10초에서 9분 40초로 늘었다. 키를 되돌리면 6분 20초로 돌아온다.
status: needs-decision
ask: 캐시 키 되돌리기 승인 (5분)
risk: 되돌린 뒤 측정이 3회뿐이다
gaps:
- toolchain 파일을 키에 넣은 이유가 기록에 없다

## 의존성 하나만 올려도 캐시가 전부 무효가 됐다
키가 toolchain 파일까지 해시해서 적중률이 반으로 줄었고, 그래서 매번 전체 빌드를 한다.

::trace
path: PR -> cache key -> cache -> build
@cache key | Cargo.lock과 toolchain 파일을 함께 해시하게 바뀜
!@cache | 적중률이 떨어짐 | 79% -> 38%
@build | 매번 전체 빌드 | 6m10s -> !9m40s
::

::decision pick="되돌린다" defer="12/12: 주간 CI 비용이 약 40% 더 나온다 (추정)"
캐시 키를 어떻게 할까
- 되돌린다 | 6m20s로 복귀, toolchain 변경 때 수동 무효화 필요
- 그대로 둔다 | 느린 채로 유지
::

## 출처
- CI 실행 기록 11/20~12/05, 캐시 키 변경 PR
```
