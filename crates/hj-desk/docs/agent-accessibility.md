# HjDesk AX 계약

macOS AX 클라이언트는 `accessibility_id`로 지정한 `AXIdentifier`를 우선 조회한다. `id(...)`는 GPUI의 렌더링·테스트 경로이며 자동으로 `AXIdentifier`가 되지 않는다. 이름은 사람이 읽을 현재 상태를 담고, 식별자는 이름·선택·진행 상태가 달라져도 유지한다.

## 랜드마크와 탐색 대상

| 영역 | native ID 또는 조회 조건 |
| --- | --- |
| 타이틀바 | `desk-titlebar`, `desk-tab-{Desk 이름}`, `desk-add`, `titlebar-desk-list`, `titlebar-bell`, `desk-settings`, `titlebar-profile`, `titlebar-summary`. `desk-add`는 `New Desk` dialog를 연다. 이름 입력은 `Desk name`으로 조회한다. |
| 툴바 | `desk-toolbar-row`, `toolbar-repo`, `toolbar-undo`, `toolbar-redo`, `toolbar-fetch`, `toolbar-pull`, `toolbar-pull-menu`, `toolbar-push`, `toolbar-branch-create`, `toolbar-stash`, `toolbar-pop`, `toolbar-terminal`, `toolbar-actions`, `desk-filter`, `desk-refresh`. 현재 브랜치는 이름이 `Branch …`인 combobox로 조회한다. 툴바 폭이 좁으면 일부 명령은 `toolbar-more` 안에 있다. |
| Tickets | `tickets-pane`, `tickets-list`, `tickets-view-{View ID}`, `tickets-view-add`, `tickets-row-{KEY}`, `tickets-bulk`, `tickets-bulk-count`, `tickets-bulk-start-agent`, `tickets-bulk-actions`, `tickets-bulk-clear` |
| Work | `work-pane`, `work-filter` (브랜치·ref·Worktree 이름으로 Work만 좁힘), `work-list`, `work-clear-filter`, `work-item-{repo}-{branch}`, `work-draft-{repo}-{branch}`. Desk마다 검색어를 기억한다. `No branches match`의 Clear와 Work 입력란의 `Esc`는 Work 검색어만 지우고 목록으로 포커스를 돌린다. |
| Pull requests | `pull-requests-pane`, `pull-requests-collapse`, `pr-list`, `pr-{repo}-{number}`, `work-pr-check-{repo}-{number}`, `work-bulk-review`, `work-bulk-clear` |
| Graph / Refs | `graph-pane`, `graph-show-history`, `graph-show-refs`, `graph-show-changes`, `graph-list`, `graph-column-header`, `graph-resize-{lanes,refs,author,date,commit}`(현재 너비를 읽을 수 있는 splitter), `graph-author-open`, `graph-author-popover`, `graph-author-search`, `graph-commit-{SHA}`, `graph-draft-{name}`, `graph-refs-list`. Refs 행은 `graph-ref-{repo}-{kind}-{name}`(예: `graph-ref-shop-item-dev`) 또는 이름으로 찾는다. |
| Changes | `changes-pane`, `diff-bar`, `diff-files`, `diff-file-{path}`, `diff-view`, `diff-mode-diff-{path}`, `diff-mode-file-{path}`, `diff-swap`. 두 커밋의 전체 비교는 `diff-open-comparison`, 파일 하나는 `diff-open-editor-{path}`로 연다. |
| 스테이징 | `detail-draft-diff`는 전체 변경, `detail-review-staged`는 커밋할 변경만 표시한다. Changes의 `diff-unstaged`와 `diff-staged`로 전환한다. 수정한 텍스트의 변경 구간은 `Stage hunk` 또는 `Unstage hunk` 버튼으로 옮긴다. |
| Merge · Rebase | `git-operation`, `operation-review`, `operation-continue`, `operation-abort`. 충돌 구간의 선택은 `resolution-save`를 눌러야 파일과 인덱스에 반영된다. |
| Detail | `detail-pane`, `detail-title`, `detail-start-work`, `detail-copy-sha`, `detail-linked-ticket-{KEY}`, `detail-pr-description`, `detail-comment-{id}`(Ticket), `detail-pr-comment-{id}`(PR), `detail-comment-highlight`(Summary에서 이동한 댓글 안의 `Highlighted` 표식), `detail-comment-input`, `detail-comment-submit` (해당 대상이 선택된 경우만 표시) |
| 댓글 → Herdr | Ticket은 `detail-comment-herdr-{id}`, PR은 `detail-pr-comment-herdr-{id}`. Detail 댓글과 Summary 댓글 카드의 컨텍스트 메뉴에는 `Ask in Herdr…`가 있다. `Ask agent in Herdr` dialog 안에서 `comment-herdr-dialog`, `comment-herdr-target`, `comment-herdr-request`, `comment-herdr-submit`을 조회한다. Bot 아이콘 버튼의 접근성 이름은 `Ask agent in Herdr with thread up to this comment`이고 툴팁은 `Ask in Herdr`다. `comment-herdr-target` 메뉴는 실행 중인 에이전트를 `Linked`, `This project`, `Other Herdr` 순으로 표시한다. 메뉴 항목의 이름에는 에이전트 이름·상태·종류·그룹·전체 폴더 경로가 들어 있다. `comment-herdr-range`에 표시된 범위만 전송한다. PR 범위는 불러온 목록 기준이며 `comment-herdr-window-note`에서 이전 댓글 누락 여부를 확인한다. 댓글 본문도 읽지 못하면 Summary 카드의 발췌만 포함한다. |
| Summary | `summary-pane`, `summary-scope`, `summary-refresh`(현재 범위만 읽기), `summary-rules`(수집 규칙 열기), `summary-close`, `summary-kind-all`, `summary-kind-tickets`, `summary-kind-prs`, `summary-list`, `summary-item-{feed ID}` |
| Summary 수집 규칙 | `summary-rules-dialog`, `summary-rule-{assigned,watched,prs,extra-jql,ticket-comments,ticket-status,pr-comments,pr-reviews,pr-state,pr-builds}`, `summary-rule-days-{3,7,14,30}`, `summary-rules-save`, `summary-rules-cancel`. 저장하면 새 규칙으로 Summary를 다시 읽는다. |
| Activity / Reviews | `menu-activity-toggle`, `desk-activity`, `log-tab-activity`, `log-tab-automation`, `log-tab-reviews`, `menu-reviews-log`, `review-row-{review ID}`. Changes의 `diff-review`, `diff-commit-review`, `diff-review-chip`, `diff-review-panel`은 해당 리뷰 범위 및 실행 상태에 따라 표시된다. |
| 상태바 / Needs You | `desk-status`, `desk-status-message`, `desk-status-problem`, `desk-updated`, `desk-needs-you`. 벨을 열면 `inbox`, `inbox-count`, `inbox-list`, `inbox-card-{repo}-{branch}`와 카드의 `-reply`, `-send`, `-go`, `-seen`, `-merge` 동작을 상태에 따라 조회한다. |
| Actions / 확인 | `desk-palette`에서 이름으로 검색 결과를 고른다. 컨텍스트 메뉴는 현재 메뉴의 `menuitem` 이름과 활성 상태로 조회한다. 확인 창은 dialog 또는 alert의 제목과 버튼으로 조회한다. |
| Start with Agent | `start-auto-dialog`, `start-auto-mode`, `start-auto-mode-{combined,current,parallel}`, `start-auto-repo`, `start-auto-branches`, `start-auto-commit-note`, `start-auto-sizing`, `start-auto-sizing-auto`, `start-auto-agent-{name}`, `start-auto-team`, `start-auto-existing-agent`(실행 중인 에이전트가 있을 때), `start-auto-back-to-new`(기존 에이전트를 선택했고 저장소가 있을 때), `start-auto-recommendation`, `start-auto-prompt-ticket`(Parallel만), `start-auto-prompt`, `start-auto-cancel`, `start-auto-submit`. 기준 브랜치는 `Base branch` combobox로 조회한다. Current branch에서는 Base 대신 설정된 체크아웃의 브랜치가 표시된다. 여러 티켓이면 병렬 작업과 티켓별 `[KEY]` 커밋 안내가 나온다. `start-auto-prompt`에서는 티켓 내용과 검증 지시를 편집할 수 있으며, 작업 모드와 읽기 전용 규칙은 제출할 때 붙인다. Parallel은 티켓이 2개 이상 16개 이하일 때만 선택할 수 있다. `start-auto-existing-agent`에서 에이전트를 고르면 브랜치와 워크트리를 만들지 않고 티켓 프롬프트를 보낸다. |
| Start Work 등 | `menu-form`, `start-repositories`, `start-repository-{repo}`(다중 저장소), `menu-field-team`, `menu-form-cancel`, `menu-form-submit`. Team이 선택된 상태에서 `Agent`를 정확히 한 저장소에 체크하지 않으면 `start-repositories-warning` 상태 노드와 Start의 설명으로 이유를 읽는다. `Base` combobox는 폼 안에서 현재 값과 이름으로 조회한다. `menu-form-list`는 일괄 리뷰 대상 PR 목록이다. |
| View 편집 | `tickets-view-add` → `Write a query…`. `view-form`, `view-field-name`, `view-field-query`, `view-form-test`, `view-form-cancel`. 에이전트 요청은 `view-ask`와 `view-ask-text`를 조회한다. |
| Settings | dialog `Settings` 안의 `settings-nav`, `settings-pane`, `settings-nav-{section ID}`(예: `settings-nav-connections`), `settings-save`, `settings-cancel`, `settings-close`. 연결 화면에서 `Desk` combobox로 대상을 선택하고 `settings-desk-rename`으로 이름을 편집한다. Views는 `settings-views-add`와 `settings-view-{row,up,down,remove}-{View ID}`를 사용한다. 이름이 같은 View는 레이블에 붙은 ID로 구분한다. 새 행은 저장 전까지 `draft:`로 시작하는 AX 키를 사용하므로 해당 창에서 다시 조회한다. |

목록 행은 가상화되어 있고, 오버레이·빈 상태·좁은 창에서는 일부 노드가 나타나지 않는다. 여러 행에 비슷한 레이블이 있으면 먼저 상위 랜드마크로 범위를 좁힌다.

## Tickets 선택

`tickets-row-{KEY}`의 `selected` 상태를 읽는다. 한 행을 클릭하면 그 행만 선택하고 Detail을 연다. Shift-click은 기준 행부터 클릭한 행까지 접히거나 필터로 숨은 행을 제외하고 선택한다. Cmd-click은 클릭한 행만 선택에 넣거나 뺀다. `↑`/`↓`는 한 행을 선택하고, `⇧↑`/`⇧↓`는 범위를 조절한다. 여러 행을 선택한 상태에서 `Esc` 또는 `Clear`를 누르면 포커스된 한 행만 남는다.

`tickets-bulk`는 한 행부터 표시된다. `Actions`는 선택한 행에 맞는 명령을 연다. 연결을 기다리는 동안에는 캐시된 행을 선택하고 Detail을 열 수 있지만 `Actions`와 `Start with Agent…`는 비활성화되며 AX 설명에서 이유를 읽을 수 있다. 저장소를 연결하지 않은 Desk의 `Start with Agent…`에는 `Connect a Git repository to start work`가 표시된다.

## 새 컨트롤을 추가할 때

- 조작을 받는 네이티브 노드에 ID·이름·역할을 둔다. 장식·레이아웃용 자식 대신 버튼, 입력의 semantic owner, 탭, 리스트 행에 붙인다. 같은 역할을 내보내는 래퍼와 자식을 겹치지 않는다.
- 엔티티가 있는 행은 변경 가능한 제목이나 목록 위치 대신 도메인 키를 쓴다. 가상 목록 ID는 해당 목록의 접근 가능한 컨테이너에 둔다. 기존 GPUI 테스트 경로는 보존한다.
- `selected`, `checked`, `expanded`, `disabled`, `value`는 실제 렌더 상태에서 계산한다. 표준 컴포넌트에 이미 있는 상태는 다시 구현하지 않는다. 없거나 비활성화된 동작을 추정해 누르지 않는다.
- `app/src/desk/ax_contract_tests.rs`에 이름·역할·유일한 렌더 경로와 새 탐색 경로를 확인하는 테스트를 추가한다. 이 테스트에서 좌표는 지정하지 않는다. macOS `AXIdentifier` 전달은 `e2e/tests/agent-accessibility.e2e.ts`처럼 native e2e에서 별도로 확인한다.

```sh
cargo test --offline --manifest-path crates/hj-desk/Cargo.toml -p hj-desk --bin hj-desk ax_contract_tests
cd crates/hj-desk/e2e
sh bundle.sh
E2E_TELEMETRY_DISABLED=1 ./node_modules/.bin/e2e run tests/agent-accessibility.e2e.ts
```

조작 순서와 안전 범위는 [HjDesk 스킬](../../../skills/hj-desk/SKILL.md)을 따른다. 데모 외에는 테스트 실행으로 앱이나 서비스 상태를 바꾸지 않는다.
