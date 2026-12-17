# Decisions

How to queue a question for the user, handle the answer, and log a decision. When to ask and what `proceed` and `hold` mean: [SKILL.md](../SKILL.md#ask-the-user-without-stopping). Arguments: [contracts §3.3](contracts.md#33-orchestration). Card fields: [contracts §5](contracts.md#5-decision-card-v1).

## Write a question

Reversible, so work goes on with the recommendation:

```json
{
  "action": "ask",
  "question": "첫 화면 문구의 말투를 무엇으로 할까요?",
  "context": "마케팅 페이지 첫 줄에 쓰입니다.",
  "options": [
    { "id": "A", "label": "해요체", "summary": "기존 앱과 같음", "gain": "앱 화면과 이어짐", "cost": "공지와 말투가 다름" },
    { "id": "B", "label": "합니다체", "summary": "공지와 같음", "gain": "공지와 이어짐", "cost": "앱 화면과 말투가 다름" }
  ],
  "recommend": "A",
  "why": "앱 화면과 이어짐",
  "reason": "preference",
  "whilePending": "proceed"
}
```

Irreversible, so the deletion waits while other work continues:

```json
{
  "action": "ask",
  "question": "2024년 이전 주문 로그를 삭제할까요?",
  "context": "저장 공간이 부족합니다. 이 로그는 백업이 없습니다.",
  "options": [
    { "id": "A", "label": "보관", "summary": "압축해 다른 저장소로 옮김", "cost": "옮기는 작업이 필요함", "next": "이전 작업을 만들고 로그는 그대로 둠", "revert": "언제든 삭제로 바꿀 수 있음" },
    { "id": "B", "label": "삭제", "summary": "원본을 지움", "gain": "공간을 바로 확보", "next": "삭제 명령 실행", "revert": "되돌릴 수 없음" }
  ],
  "recommend": "A",
  "why": "백업이 없어 삭제하면 복구할 수 없음",
  "reason": "irreversible",
  "whilePending": "hold",
  "resume": "답이 A면 이전 작업을 만들고, B면 로그 삭제를 실행한다."
}
```

The user sees only the card, so name the things in it in plain words and state each option's cost. One card asks one question.

`proceedWith` names an option to build other than `recommend`. Categories `auth`, `secret` and `permission` always hold, like the reasons `authority`, `irreversible` and `access`. Give each question a self-contained `resume`, because the answer may arrive after a compaction.

## Handle the answer

- **A native question was denied with a Decision Inbox ID**: the question is queued, not approved. Do not retry or duplicate it. Continue independent work and hold the choice.
- **Answer arrives or a hook reminds you**: check the current answer and work already done. Use `team_human get` for your own item, or `hj-team human show <delivery_id> --for-agent` for a role's answer sent to you as PO. Never repeat an action just because a reminder returned.
- **After implementing a non-ADE answer**: call `team_human` with `{"action":"applied","id":"inbox.H1-1"}`, using the exact `answer.delivery_id` (also shown after `Decision:`). This stops reminders. A stale ID means the answer changed; check again.
- **Before work that depends on a `hold`**: call `team_human` with `get` and the item `id` (`<run>.H<n>`, or `inbox.H<n>` outside a run). `state: "open"` means no answer yet.
- **Question no longer needed**: `withdraw` with the `id` and a `note`.
- **User answers in chat**: the run's parent, or the standalone session that asked, records it, so the card closes: `hj-team human resolve <H#> "<their words>" [--choice <id>] --via agent --run <run|inbox>`.
- **ADE report**: a `::decision` block is already a card; do not queue the same question. To show that a slice waits on it, pass `report: "<artifact>#<block>"`. `get` on that item reads the answer from the report; resolve the pin with `ade` when the work is done. The decision is not copied into `decisions.md`.
- **PO prunes an obsolete item**: `hj-team human resolve <H#> "<reason>" --dismiss --run <runId>`, in its own run only.
- **`Cannot identify the calling terminal` or a lookup error**: nothing was queued. Retry the same call.

## Log a decision

Whoever settles a decision of importance ≥ 3 logs it once. The PO logs PO decisions and `advisor` logs advisor decisions via `hj-team decision log "<topic>" --importance <3-8> --decision "<chosen>" --why "<rationale>" [--options "..."] [--slice S#] --run <runId>` (writes `runs/<runId>/decisions.md`; list via `hj-team decision list`; `--importance >= userMin` is rejected without `--force`). User decisions added/resolved via `hj-team human add --category decision --importance <n>` sync into `decisions.md` automatically.
