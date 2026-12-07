# r1의 핀 위치 계약은 뷰어 화면과 어긋났고 r2가 고쳤다
> S18 r2가 핀 위치 버그 두 개를 고쳐 ADE 댓글 루프가 끝까지 돈다. 남은 일은 Herdr mod가 --version과 block.md 오프셋을 쓰게 하는 것이다.
status: partial
ask: 남은 후속 작업에 담당과 기한 정하기 · 3건
risk: mod가 --version 없이 --row를 보내면 r2 CLI는 뷰어에서 단 행 핀을 받지 않는다
gaps:
- S18 전 바이너리에서 실패한 CLI 통합 테스트가 지금 통과하는지 적혀 있지 않다
- 같은 픽스처인데 두 차례의 블록 ID가 다른 이유가 없다
- 게시한 아티팩트가 `list`의 ended 쪽에 나오는 이유가 없다

## 뷰어는 화면 Markdown에서 고르는데 r1은 원문 위치를 받았다
r2부터 인용 핀은 화면 Markdown 기준 오프셋으로, 행 핀은 뷰어가 본 버전과 함께 받아서 핀이 다른 글자나 다른 행에 붙지 않는다. 화면 Markdown은 `->`를 한 글자로 줄이고 `!` 표시를 지우며 `pick=` 행을 맨 앞에 그리므로 원문 오프셋과 옛 행 번호가 어긋난다 (추정).

::states
| 경우 | r1 -> r2 | 증명 |
|---|---|---|
| 화면 Markdown 오프셋으로 단 인용 핀 | 실패 -> 됨 | `📌 90ms -> !30ms today.`에서 화면 [10,14)는 받고 원문 [12,16)은 거부. r1 오류: `quote does not match its block's UTF-16 range` |
| 재게시로 밀린 인용 다시 붙이기 | ? -> 됨 | 앞에 `New: `가 붙으면 [15,19)로 옮겨 붙음 |
| 버전이 바뀐 뒤 옛 행 번호로 단 핀 | 실패 -> 됨 | `pick=A`로 버전이 바뀌면 B 행 선택을 거부해 핀 0개, 새 번호로 다시 고르면 B 행(2ms). r1 오류: `unexpected argument '--version' found` |
| 블록 하나를 패치한 뒤 두 핀 유지 | 됨 -> 됨 | 두 핀 모두 `outdated: false` |
::

## 게시에서 해결까지 댓글 루프는 두 차례 모두 끝까지 돌았다
에이전트는 원문 대신 개요와 열린 댓글만 읽고 블록 하나를 고칠 수 있어, 읽는 양이 원문의 절반쯤이다 (추정).

::trace
path: publish -> comment add -> comments --open -> outline -> patch -> view -> comment resolve -> list
~ 핀 달기
@publish | 격리 저장소에 픽스처 `D-ade2.ade.md` 게시 | 6297 B
@comment add | 문단 인용 핀 하나와 행 0의 `근거` 핀 하나 | 핀 2개
@comments --open | 핀마다 블록 ID, 소제목, 인용, 요청, "Change only this block."을 출력 | 1178 B (추정)
@outline | 헤더와 소제목, 블록 ID만 출력 | 1929 B
~ 고치기
@patch | 인용 핀이 달린 블록 하나만 교체 | v1 -> v2
@view | 두 핀 모두 같은 블록에 붙은 채 열려 있음 | resolved false
~ 닫기
@comment resolve | 인용 핀만 해결 | resolved true 1개
@list | ended 첫 행에 열린 핀이 남음 | open_pins 1
::

## r1의 뷰 테스트는 다시 만든 골든에 맞춰 통과했고 r2는 골든을 그대로 두고 통과했다
화면 출력이 바뀌지 않았다는 증거는 r2 결과에만 있다 (추정).

::stats axis="r1, r2"
comments 테스트 | 5 -> +7
뷰 테스트 (node) | !16 -> 17 | r1은 다시 만든 골든, r2는 바꾸지 않은 골든
unit 테스트 | 16 -> 16
contract 테스트 | 7 -> 7
::

두 차례 모두 고치기 전에 실패를 먼저 확인했다. r1은 CLI 통합 테스트 4개(`unrecognized subcommand`)와 표시 파서 테스트 두 개, r2는 핀 회귀 테스트 두 개다.

## mod 쪽 두 건과 Herdr 전달은 아직 맡은 사람이 없다
CLI 계약은 r2로 끝났고, 남은 일은 뷰어가 그 계약대로 보내게 하는 것과 전달 경로다.

::todo
mod가 선택 스냅샷의 버전을 `--version`으로 넘기기 (`--row`에 필수) | |
mod가 인용 오프셋과 `location.range`에 `block.md` 쓰기 | |
`deliver claim` 이후 Herdr 라우팅 (S18 범위 밖) | |
::

## 출처
- r1 검증 기록: `/Users/hj/.local/state/hc-team/runs/0f31b5/slices/S18/r1/ade-s18-evidence.md`
- r2 검증 기록: `/Users/hj/.local/state/hc-team/runs/0f31b5/slices/S18/r2/ade-s18-r2-evidence.md`
