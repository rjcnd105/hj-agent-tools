# Herdr는 ADE 화면을 다 그렸지만, 입력과 check는 아직 아무것도 확인되지 않았다
> Herdr 0.1.20에서 ADE 표시 6가지는 모두 됐다. 입력 4가지와 `herdr-app check`는 미확인이라 실제 입력으로 다시 돌려야 한다.
status: partial
ask: `herdr-app check` 재실행과 실제 drag 1회·click/fling 1회 기록 · 수동 실행 3번
risk: checker가 붙은 뒤 `herdr-app check`가 mod 검증 오류를 내면 "쓸 수 있다"는 판정이 뒤집힌다
gaps:
- 사람의 drag, click, fling, drag-pan이 mod handler에 닿는지 한 번도 관찰되지 않았다
- `herdr-app check`는 통과도 실패도 아니다. checker가 30초 안에 붙지 못해 exit 1로 끝났다
- 300블록보다 무거운 문서의 스크롤 비용은 재지 않았다

## 표시는 여섯 항목 모두 됐고, 미확인은 전부 입력 쪽이다
::states
| 항목 | 표시 | 미확인 | 근거 |
|---|---|---|---|
| `image()` | 앱 기준 상대 경로 PNG·SVG만 됨 | | !절대 경로는 app home 안이어도 빈칸 |
| 애니메이션 | animated WebP, `div.loop("opacity")` | | green 채널 51→221 (900 ms loop) |
| 문서 300블록 | 렌더, 저장된 원문 범위 칠하기, 코드로 jump | `on_selection_change` (drag) | mode 전환 중앙값 48 ms, jump 0→7,755 px |
| grid | 3,000장 PNG, 가상 행 750개 | 카드 click, fling | 마지막 range `[0,5)` |
| 벡터 | `PathBuilder` + `window.paint_path`로 상자·화살표·막대·stepper | | canvas 불필요 |
| 큰 SVG | 6,000×4,000을 5배까지 선명, 코드로 zoom/pan | drag-pan | 셀 96개, 선 3,072개 |
::

`node --check main.js`는 통과했고 실행 중 spike 오류는 없었다. 임시 mod와 `data/ade-spike` 캐시는 지웠고, 사용자의 focus pane과 다른 mod는 건드리지 않았다.

## 절대 경로 이미지는 오류 없이 빈칸이 된다
`image()`에 절대 경로를 주면 요소는 돌아오지만 아무것도 그리지 않는다. 호출 성공이 로드 성공이 아니므로, thumbnail은 app home 아래에 두고 상대 경로로만 넘기며, 안 풀린 이미지는 눈에 보이는 placeholder로 그려야 한다. 자문 메모의 `thumbs <id…> --out <dir>`도 `<dir>`을 app home 아래로 잡아야 한다 (추정).

## 합성 입력은 하나도 도착하지 않았다
프로세스에 보낸 wheel 18개(1,859 px 요청)는 wheel count 0, 앞뒤 스크린샷이 byte 단위로 같았다. 문서의 drag도 선택 callback을 남기지 못했다. 문서 화면의 노란 강조는 미리 넣은 범위이지 drag 결과가 아니다. 이 시도들을 검증된 사용자 입력으로 적으면 안 된다. 원인이 입력 도구인지 Herdr인지는 자료로 가를 수 없다 (추정).

## grid 실험은 자문 메모가 이미 버린 가상 목록 경로를 쟀다
자문 메모(S6)는 앱의 가상 목록이 행 안 handler를 거부하므로 grid에 `hj-review/scroller.js`의 `Scroller`를 쓰고 S3의 `v_virtual_list` 안을 철회했다. 실험 #4는 그 가상 목록(`uniform_list`)으로 그렸고, 결론에서 같은 제약과 `scroller.js`를 대안으로 다시 적었다. 그래서 click/fling 재시험은 `Scroller` 위에서 하는 편이 맞다 (추정). 문서 쪽은 메모의 plain scroll area + `ScrollHandle` 안과 실험 #3의 300블록 eager 경로가 같은 방향이다. 메모의 나머지(paging cursor, CLI 목록, Live 판정, token 경로)는 이 실험과 닿지 않는다.

::todo
`herdr-app check`를 checker가 붙는 macOS 세션에서 다시 돌리기 | |
격리 창에서 실제 drag 1회, `**`를 걸친 선택의 `markdown.slice(range.start, range.end)` 확인 | |
격리 창에서 실제 click 1회와 trackpad fling 1회, mod event log 기록 | |
큰 SVG의 drag-pan과 5배 넘는 zoom 따로 시험 | |
300블록 eager 경로를 고르기 전에 더 무거운 문서로 스크롤 측정 | |
::

## 출처
- 실험 결과표: Herdr host spike S7 (Herdr app `0.1.20`, macOS, zoom 0.8), 항목 1-6
- 실험 결과표의 "Check and cleanup": check 실패, focus, 정리, 남은 수용 조건
- 자문 메모 S6 발췌 (Run 0f31b5, 2026-12-08): §0 결론 4, §1 표, §3 `thumbs`
