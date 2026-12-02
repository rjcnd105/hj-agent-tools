---
name: hj-desk
description: HjDesk에서 Desk·티켓·Work Item·PR을 찾고, 작업이나 리뷰를 시작하고, Needs You에 답하거나 티켓 View를 관리할 때 사용한다. CLI, 단축키, macOS AX 탐색 순서를 안내한다.
---

# HjDesk

## 작업 수단 고르기

1. **CLI** — 설정이나 View만 다룬다면 창을 열지 않는다. `hj-desk --help`, `hj-desk config path`, `hj-desk view list --desk "$desk"`로 현재 범위를 확인한다. `hj-desk view test --desk "$desk" --tracker "$tracker" --query "$query"`는 건수와 최대 다섯 건만 보여준다. 새 View를 추가할 권한이 있으면 `view add --new`로 기존 ID 덮어쓰기를 막는다. CLI에서 `--demo view test`를 실행할 때는 `--config`로 별도 데모 설정을 지정한다.
2. **단축키** — 이미 사용 중인 창에서는 `⌘K` Actions, `⌘F` 공통 필터, `⌘D` Changes, `⌘L` Activity/Reviews, `⌘J` Needs You, `⌘\` Summary 열기/닫기, `⌘,` Settings를 쓴다. `⌘1` Tickets, `⌘2` Work, `⌘3` Detail, `⌘4` Graph, `⌘5` Summary에 포커스를 준다. 백그라운드로 단축키를 보낼 수 없으면 headless AX로 전환한다.
3. **AX** — `agent-desktop` 스킬을 읽는다. 관찰하고, 관찰한 ref에 동작을 보내고, 같은 영역을 다시 관찰한다. 좌표를 추정하지 않는다. [AX 식별자 목록](../../crates/hj-desk/docs/agent-accessibility.md)은 어떤 `--native-id`를 찾을지 참조할 때 읽는다.

```sh
app=HjDesk  # 이름이 겹치면 대상 번들 ID와 --window-id 사용
agent-desktop snapshot --app "$app" --skeleton
agent-desktop find --app "$app" --native-id tickets-pane
agent-desktop snapshot --app "$app" --root '<tickets-pane ref>' --max-depth 5
agent-desktop find --app "$app" --native-id 'tickets-row-ABC-1' --root '<tickets-pane ref>'
```

가상 목록에는 현재 그려진 행만 있다. 못 찾으면 Desk, View, 접힌 섹션과 필터를 확인한 뒤 스크롤하고 다시 관찰한다. 메뉴나 시트가 열리면 기존 창의 ref로 계속 진행하지 말고 새 표면을 확인한다. `complete: false`이면 검색 결과가 없다고 단정하지 않는다.

## 창에서 할 일

| 작업 | 순서와 완료 확인 |
| --- | --- |
| 현재 Desk 파악 | 타이틀바에서 선택된 Desk 탭, `toolbar-repo`의 저장소, 왼쪽 Tickets / Work / Pull requests, 가운데 Graph / Refs / Changes, 오른쪽 Detail / Summary를 차례로 본다. 하단 상태바에서 새로고침과 Needs You 상태를 확인한다. |
| Work 브랜치 찾기 | `work-filter`에 브랜치·ref·Worktree 이름 일부를 입력하고 `work-list`에서 일치하는 행을 확인한다. `desk-filter`도 입력돼 있으면 두 조건을 모두 만족해야 한다. Desk 탭을 바꾸면 해당 Desk의 Work 검색어가 돌아온다. `No branches match`의 `work-clear-filter`나 Work 입력란의 `Esc`는 Work 검색어만 지우고 목록으로 포커스를 돌린다. 전역 검색어를 바꾸려면 `desk-filter`를 편집한다. |
| 티켓 선택 | `tickets-row-{KEY}`를 클릭하면 한 행과 Detail을 연다. Shift-click은 보이는 범위를 선택하고 Cmd-click은 한 행을 추가하거나 뺀다. 각 행의 `selected`와 `tickets-bulk-count`를 확인한다. |
| 티켓에서 작업 시작 | `tickets-bulk-start-agent` → `start-auto-dialog`. `One branch`는 선택한 티켓을 한 브랜치에 묶고, `Parallel`은 티켓마다 브랜치를 만든다. 두 모드에서는 `Base branch` combobox에서 기준 브랜치를 검색한다. `Current branch`는 현재 체크아웃에서 시작하며, 여러 티켓을 병렬로 작업한 뒤 티켓별 변경만 `[KEY] <summary>` 커밋으로 반영한다. 기본 `Auto`의 배정은 `start-auto-recommendation`에서 확인한다. 필요하면 Agent나 `start-auto-team`을 선택하고 `start-auto-prompt`에서 티켓 내용이나 검증 지시를 편집한다. 실행 중인 에이전트가 있다면 `start-auto-existing-agent`에서 기존 터미널을 고를 수 있다. 이 경우 새 브랜치나 워크트리를 만들지 않으므로 전송 전 에이전트 이름과 폴더를 확인한다. 작업 모드와 읽기 전용 규칙은 제출할 때 붙는다. 목표 저장소와 브랜치를 확인하고, 권한이 있을 때만 `start-auto-submit`을 누른다. 여러 저장소에서 시작하는 기존 폼은 Detail의 `Start…` 또는 `tickets-bulk-actions`에서 연다. |
| 코드·리뷰 읽기 | Graph의 커밋, Work의 Draft, 또는 PR을 고르고 `graph-show-changes`로 Changes를 연다. `diff-files`에서 파일을 고른 뒤 `diff-view`를 본다. 리뷰 목록은 Activity의 Reviews 탭, 결과는 Changes의 `diff-review-panel`에서 확인한다. 리뷰 실행과 결과 읽기를 구분한다. |
| Needs You 확인 | `titlebar-bell` → `inbox`. Desk·작업·에이전트가 맞는 카드에서 터미널 미리보기와 상태를 읽는다. 요청받은 경우만 해당 카드의 Reply에 입력하고 Send를 누른다. 완료 카드는 Go to agent 또는 Mark seen을 사용한다. |
| 티켓 View 만들기·수정 | `tickets-view-add` → `Write a query…`, 또는 현재 View 탭의 컨텍스트 메뉴 → `Edit query…`. Tracker에 맞춰 Jira JQL 또는 Linear JSON 필터를 넣고 Test 결과를 먼저 읽는다. 저장한 뒤 새 이름과 선택 상태를 확인한다. |
| Summary 새로고침·수집 규칙 | `summary-scope`로 범위를 확인한 뒤 `summary-refresh`를 누르고 다시 활성화될 때 목록을 읽는다. 수집 대상을 바꾸려면 `summary-rules` → `summary-rules-dialog`에서 Sources, Events, Lookback window를 확인한다. Extra Jira JQL에는 `ORDER BY` 없이 필터 조건만 입력한다. `summary-rules-save` 뒤 새 목록과 규칙을 다시 확인한다. |
| Summary 댓글 읽기 | Summary의 Ticket 또는 PR 댓글 카드를 누른다. Detail이 해당 댓글로 스크롤하면 행 안의 `detail-comment-highlight`를 확인한다. Ticket 행은 `detail-comment-{id}`, PR 행은 `detail-pr-comment-{id}`다. |
| 댓글에 관해 Herdr에 요청 | Detail의 `detail-comment-herdr-{id}` / `detail-pr-comment-herdr-{id}` 또는 Summary 댓글 카드의 `Ask in Herdr…` → `comment-herdr-dialog`. `comment-herdr-range`로 선택 댓글까지의 범위를 확인하고 `comment-herdr-target`에서 실행 중인 에이전트 또는 새 Agent/Team을 고른다. 실행 중인 에이전트는 `Linked`, `This project`, `Other Herdr` 순으로 표시된다. 메뉴 항목에서 상태와 폴더를 확인한다. 전송을 요청받은 경우만 `comment-herdr-request`에 지시를 입력(선택)하고 `comment-herdr-submit`을 누른 뒤 `desk-status-message`를 확인한다. Tracker나 Forge에 댓글을 게시하는 기능이 아니다. |
| 티켓 ↔ PR 이동 | Tickets 행을 우클릭해 `View PR`을 고른다. 연결된 PR이 여러 개면 `View PR #번호 (저장소)` 중 대상을 고른다. 돌아올 때는 Pull requests 행을 우클릭해 `View Ticket (KEY)`를 고른다. 컨텍스트 메뉴를 열 수 없는 headless 환경에서는 행을 선택하고 Actions에서 같은 명령을 찾는다. `Open … in browser`는 고르지 않는다. 이동 후 선택된 행과 Detail 제목을 확인한다. |

## 안전

회사 Jira·Bitbucket·Slack은 읽기 전용으로 취급한다. 논의에 없는 쓰기, 메시지 전송, push, merge, 삭제는 실행하지 않는다. 테스트에는 `--demo` 또는 별도 `HJ_DESK_CONFIG`와 임시 저장소를 사용한다. 설치된 앱과 `~/.config/hj-desk/config.json`은 테스트에서 열거나 수정하지 않는다. Agent Desktop을 headless로 사용하고 포커스나 마우스를 빼앗지 않는다.
