# ADE 초안은 형식 핵심만 남기고 저장·뷰어·도구를 Herdr mod 호스트에 맞게 바꿔야 한다
> 6개 결정 모두 손봐야 하고 저장·뷰어·도구는 통째로 바뀐다. 설계 확정 전에 호스트 한계 4개를 반나절 스파이크로 먼저 확인한다.
status: partial
ask: 버리는 mod 하나로 호스트 한계 4개 스파이크 · 반나절
risk: 스파이크에서 TextView 선택이 list 안에서 막히면 문서 뷰어 구조가 바뀐다
gaps:
- markdown-rs 1.0에 일반 directive 구문이 없다는 것은 리뷰어도 "아는 한"으로만 말했다
- idle 에이전트에 핀 N개를 보낼 때 묶을지는 디자이너와 아직 정하지 않았다
- 대시보드를 여러 컴퓨터에서 여는지 주인 답이 없다

## 저장은 평범한 디렉터리, 도구는 독립 Rust CLI로 바꾸고 형식은 주소 API만 유지한다
결정별 변경은 아래와 같고, 이벤트 로그·Postgres·SQLite·웹뷰는 v1에서 모두 빠진다.

| 결정 | 판정 | 바꾸는 것 |
|---|---|---|
| D1 형식 | 핵심 유지, 4곳 변경 | 블록 id를 본문 밖 `blocks.json`으로, 쓰기 가능한 사본은 store 하나, directive는 image·callout·stats·details·video·html로 축소, 메타데이터는 CLI 플래그와 첫 H1 |
| D2 저장 | 변경 | `<store>/a/<id>/` 디렉터리가 진실, 코멘트는 파일 하나씩, `meta.json`, 원격은 같은 키의 나중 미러 |
| D3 뷰어 | 변경 (호스트가 결정) | 네이티브만. html·video는 외부 앱으로 열기, 차트는 보류 |
| D4 전달 | 원칙 유지, 라우팅 변경 | 에이전트 상태부터 보고 라우팅 |
| D5 identity | 유지, 사실 수정 | `hc get --json`으로 도장, `machine` 추가, 모델은 `argv`의 `--model` |
| D6 도구 | 변경 | hj-desk 하위 명령 대신 `crates/`의 독립 CLI, 이름 2~4자 |

경계 규칙: mod는 Markdown 구조를 파싱하지 않고 store에 쓰지 않는다. CLI는 Herdr UI를 움직이지 않는다.

## 뷰어 설계는 아직 확인하지 않은 호스트 한계 4개에 걸려 있다
스파이크 결과에 따라 이미지 위치, 카드 클릭 방식, 문서 스크롤 구조가 정해진다.

::states
| 호스트 한계 | 결과 | 막히면 |
|---|---|---|
| `image(path)`가 앱 디렉터리 밖 절대 경로를 받는가 | ? | 썸네일과 문서 이미지를 `~/.config/herdr-app/data/<mod>/` 아래에 둔다 |
| `uniform_list` 행 안 카드별 `on_click` | 안 됨 | 포인터 x로 열을 계산하거나 키보드 선택을 기본으로 |
| `list` 안 TextView의 `on_selection_change` | ? | 문서를 일반 스크롤 영역으로, 블록 수 예산 필요 |
| 300블록 문서와 3000카드 fling의 프레임 비용 | ? | |
::

## 초안 순서대로면 idle 상태의 hooked 에이전트는 코멘트를 받지 못한다
알림은 Claude Code의 `UserPromptSubmit`·`PreToolUse`에서만 비워지므로 idle인 hooked 에이전트는 비우지 않고, 그래서 코멘트가 주인이 무언가 칠 때까지 기다린다. 상태부터 보고 라우팅한다.

| 에이전트 상태 | 처리 | 도착 시점 |
|---|---|---|
| idle 또는 done | `hc send` | !즉시 (초안은 hooked면 append만 해서 주인 입력까지 멈춤) |
| working, hooked | 알림 append | 다음 tool call |
| working, hook 없음 (pi, agy, codex) | 큐에 넣고 turn 끝에 send | turn 끝 |
| blocked | 큐에 넣고 이유 표시 | 풀릴 때 |

idle·done으로 바뀔 때마다 flusher가 남은 알림을 `mv`로 잡아 `hc send`한다. `hc send`는 사람이 쓰던 draft가 있으면 멈추므로 fire-and-forget으로 보내고 전달 기록이 생길 때까지 "pending"을 보인다. 전달 코드는 hj-desk Rust가 아니라 `herdr/hj-agents/main.js:409-427`을 `herdr/lib/`로 옮겨 재사용한다.

## 원격 사본 방식은 대시보드를 어디서 여느냐 하나로 정해진다
v1은 이 답 없이 진행할 수 있다.

::decision
대시보드를 여러 컴퓨터에서 여는가, 아니면 에이전트만 다른 곳에서 도는가
- 여러 컴퓨터에서 연다 | 중앙 사본(S3 호환 버킷)과 `changes/` 힌트 마커, 주기적 전체 reconcile 필요
- 에이전트만 다른 곳 | herdr-core(`hc exec --on`)로 당겨오면 충분, 새 인프라 없음
::

회사 저장소에서 만든 보고서를 홈랩으로 미러할지도 주인 결정이다. 리뷰어는 동기화를 opt-in, 기본 꺼짐으로 두자고 한다.

## 스파이크 뒤 프로토타입 3개를 측정 기준을 바꿔 다시 돌린다
웹뷰 확인은 빠진다.

::todo
앵커: `patch replace` id 유지 100% 확인, 실제 개정본으로 전체 재게시 id 이월 일치율 측정 | |
그리드 fling: mod 안에서 실제 썸네일·차가운 이미지 캐시로 3000카드 | |
작성 오류율: fence-info 블록(arm B)과 `:::` 구문 비교 | |
idle 에이전트 핀 묶음 방식 디자이너와 결정 (리뷰어 안: Enter 한 번에 하나) | |
전달 코드를 `herdr/lib/`로 옮기고 `extensions/hc-team-po.ts` 사본 정리 | |
::

## 부록
초안이 기댄 코드 주장 검증 결과다.

::states
| 초안 주장 | 결과 | 비고 |
|---|---|---|
| `action::send_to_running_agent`가 `hc send` 실행 | 됨 | mod에서 부를 수 없음 |
| `running_agents::classify` 순서 Linked, Project, Other | 됨 | private, mod에서 부를 수 없음 |
| `.hooked/<addr>` 마커와 알림 파일 | 됨 | Claude Code만, 커밋 안 됨 |
| `hc send --if idle` | 됨 | hj-desk는 안 씀 |
| `Snapshot.terminals`에 `created_ms`, harness는 `status.app` | 안 됨 | hj-desk `Terminal`에는 없음, `hc get --json`과 mod `terminals()`에는 있음 |
| TextView 범위 선택과 하이라이트 | 됨 | hj-desk 앱은 아직 안 씀 |
| TextView·gpui-kit 차트 | 안 됨 | Rust 전용, mod d.ts에 없음 |
| gpui-webview/wry 웹뷰 | 안 됨 | hj-desk 의존성 아님, mod에는 무관 |
| 기존 hj-desk CLI | 됨 | GUI 바이너리 안, PATH에 없음 |
| SQLite | 안 됨 | 어디에도 의존성 없음 |
::

## 출처
- `cases/D-raw.md`: ADE Artifact 초안 advisor 리뷰 (이 보고서의 유일한 자료)
- 리뷰가 읽은 자료: 초안, `~/.config/herdr-app/{herdr.d.ts,gpui-kit.d.ts,AGENTS.md}`, `hooks/`, `herdr/hj-agents/main.js`, `crates/hj-desk`
