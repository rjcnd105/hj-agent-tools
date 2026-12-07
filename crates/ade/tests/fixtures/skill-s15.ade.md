# S15 카드는 보고서 윗부분을 뷰어와 같은 렌더러로 그리고 수용 3–6과 r2 검사를 통과했다
> S15 카드 표시는 수용 3–6, 뷰어 회귀, r2 좁은 배치 검사를 모두 통과했다. 받아들여도 되지만 r2 뒤 grid 비용은 다시 재지 않았다.
status: done
ask: none
risk: r2 뒤 grid 비용을 다시 재지 않았다. r1 계측은 stats 카드만 대상이었고 카드당 비용은 이미 기준선에 붙어 있다
gaps:
- GPU 표시와 wheel 프레임 시간은 재지 않았다
- 첫 표시 렌더부터 카드 레이아웃 콜백까지 걸린 시간에는 기준이 없다
- 가시성 판정을 `true`로 고정하지 않은 창에서 확인한 기록이 없다

## 수용 3–6의 네 검사가 모두 됐다
카드는 `ade list`의 `row.face`에서 상태·제목·결론·첫 요약 블록을 뷰어와 같은 `renderBlock`으로 그리고, 블록이 없으면 lead를 쓴다. 네 검사가 모두 됐으므로 수용 3–6은 닫을 수 있다.

::states
| 검사 | 결과 | 근거 |
|---|---|---|
| 골든 8장, 폭 160/188/300 | 됨 | Node 29/29, Herdr check 통과. 생성된 글자 크기 최솟값 11 px. 카드 블록에 이미지·TextView·ID·가로 스크롤·배율 변환 없음 |
| 6열 grid, `end`/`home` 5회 | 됨 | 매회 18장. 시간은 다음 절 |
| 6열 판독 | 됨 | 실창 8장 PNG만 받은 처음 보는 Pi reader의 주제·상태가 실제 `list` 출력과 8/8 일치. 빈 카드 없음. 두 v2.41.0 카드는 제목·상태가 같아 reader가 세부 지표로 구분 |
| `A-ade2` 카드와 뷰어 | 됨 | 둘 다 첫 `stats`에서 `결제 API p95` 180 ms → 1,240 ms → 195 ms. 블록 id와 mode가 `list`와 viewer dump에서 일치 |
::

## 6열 grid는 기준을 지켰지만 카드당 비용은 기준선에 붙어 있다
기준 16 ms와 카드당 0.50 ms를 충족해 CLI가 준 행 수를 더 줄이지 않았지만, 카드당 비용의 상단이 기준과 같다. 세 수치 모두 JS 구성과 레이아웃 콜백이며 GPU 표시나 wheel 프레임 시간이 아니고, r1에서 stats 카드로만 쟀다.

::stats
JS 구성 중앙값 | 3 ms | 범위 3–4 ms
구성 시작부터 첫 레이아웃 콜백 | 9 ms | 범위 8–9 ms
카드당 | !0.50 ms | 범위 0.44–0.50 ms
::

## S14 binary가 `list --cache`를 거부해서 `--cache`는 `ade view`에만 넘기고, 목록은 300장까지 이어 받는다
S14 release binary가 `list`의 `--cache`를 거부하므로 mod는 `--cache`를 `ade view`에만 넘기고, `list`는 24장 뒤 48장씩 이어 받아 끝까지 간다. 실제 Herdr 0.1.20·zoom 1의 격리 창에서 확인했고, 창이 가려져 있어 QA 설치본에서만 가시성 판정을 `true`로 고정했다.

::trace
path: Herdr mod -> ade list -> row.face -> card; Herdr mod -> ade view
~ 인수
@ade list | S14 release binary가 이전 인수 `--cache`를 거부 | `unexpected argument '--cache' found`
@Herdr mod | `--cache`를 `ade view`에만 전달. 실제 인수는 실행을 그대로 넘기는 기록용 wrapper가 받음 | cli-args.tsv
~ 페이지
@ade list | 첫 요청 `--limit 24` | 24/300
@ade list | 두 번째 요청은 첫 dump 전에 prefetch로 시작
@ade list | 이어지는 6개 요청 `--after … --limit 48` | 72 -> 120 -> 168 -> 216 -> 264 -> 300
@ade list | 300번째에서 끝 | `next=null`
@card | 첫 표시 렌더부터 카드 레이아웃 콜백까지 | 8장 fixture 101 ms, 300장 fixture 102 ms
::

## 이전 왼쪽 잘림은 제품 스크롤이 아니라 S12 캡처 후처리였다
S12 후처리가 패널을 엉뚱한 위치에서 잘라서 왼쪽이 잘려 보였고, 그래서 스크롤/폭 코드는 우회 수정하지 않았다.

::trace
path: S12 원본 캡처 -> 후처리 -> S12 보고 이미지
@S12 원본 캡처 | 패널에 왼쪽 1열과 Live/Ended가 있음 | 패널 x=428
!@후처리 | 패널을 다른 위치에서 자름 | x=548
S15 back 직후 원본이 열기 직전 원본과 바이트가 같음 | 폭 1262 px, 스크롤 0
::

## 뷰어 회귀 2건과 r2 좁은 배치·행 선택은 수정 전 실패를 재현한 뒤 통과했다
뷰어 회귀 두 테스트는 S12 블록 렌더러로 돌리면 깨지고, r2의 수정 전 테스트도 두 경우를 모두 재현했다. 지금은 Node 30/30과 Herdr check가 통과하고, 실창에서 보지 않은 것은 r2 행 선택뿐이다.

::states
| 항목 | 테스트 | 실창 | 근거 |
|---|---|---|---|
| `states`의 `odd:true` 항목 바로 뒤에 느낌표 | 됨 | 됨 | `final` 실창 이미지 |
| `todo`에서 담당이나 기한이 없는 행에 `미정`을 한 번 (compact와 전체) | 됨 | 됨 | `final` 실창의 미정 4행 |
| 폭 300 px 미만 compare를 같은 행 집합으로 세로 배치 | 됨 | 됨 | pane 313.5 px(블록 281.5 px) 본문에서 `제한 재시도`와 `무제한 재시도`가 모두 보임. 전체 본문은 모든 행과 Pin ID 유지 |
| `pick` 요약은 폭과 무관하게 권고 행만, trace `bad` 요약은 이상 행이 없으면 0행 | 됨 | ? | 카드는 CLI가 고른 행만 그리며, 이 배열에 정상 fallback 2행이 들어올 수 있음 |
| S18 최신 CLI로 재발행한 `final`의 결정 행 | 됨 | 됨 | CLI와 골든이 일치하고 실창에 더하기 표시가 보임. S15는 CLI·골든을 수정하지 않음 |
::

## 출처
- S15 evidence README: /Users/hj/.local/state/hc-team/runs/0f31b5/slices/S15/evidence/README.md
- README가 링크한 같은 폴더의 증거 파일들 (직접 열지 않고 README의 서술만 옮김)
