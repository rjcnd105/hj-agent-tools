# Model Profiles (`_models.md`)

`_routes.json`의 역할-모델 배정 근거를 기록하는 운영자 문서다. 새 모델이 나오거나 체감이 바뀌면 `hj-team` 스킬의 갱신 절차에 따라 이 파일과 `_routes.json`을 함께 고친다. Pi `enabledModels`와 Claude Code `settings.json`에 있는 모델은 hj-team 카탈로그에 자동으로 들어오고, `--provider` 없이 적은 pi route는 Pi `enabledModels`에서 그 모델의 provider를 따른다.

## claude-fable-5-2 (`claude --model claude-fable-5-2 --effort xhigh|high`)  확인: 2026-12-22
- 강점: 시스템 전체 아키텍처 설계, 다단계 계획 수립, 트레이드오프 판단, 대규모 멀티에이전트 팀 오케스트레이션(Anthropic Opus 5.6 공식 가이드에서도 대규모 에이전트 팀 오케스트레이션은 Fable 5.2 권장) [공식 + 커뮤니티 + 로컬]
- 약점: 고비용($8/$40) 및 5시간 구독 한도 소모가 빠름 — 일상 구현이나 반복 작업에 남발 금지, 소수 턴 설계·판단 전용 유지 [커뮤니티]
- 쓰는 route: `plan` (`xhigh`)

## claude-opus-5-6 (`claude --model claude-opus-5-6 --effort low|high|xhigh`)  확인: 2026-12-23
- 강점: AA Intelligence Index v5.1 **65**(1위)·FrontierCode 2.0 **57.6%**·Terminal-Bench 4.1 **73.0%**·실전 프리랜스 프로젝트 승률 **52.9%**. Fable 5.2 대비 절반 단가($4/$20)로 **명확한 목표·계약·검증 수단(테스트/eval)**이 주어졌을 때 고난도 에이전틱 코딩, 대규모 리팩터링, **복잡한 에이전트·eval hill climbing**(Opus 5.5에서 정체되던 문제를 ~75%→~98%로 개선한 사례 보고), 비전·공간 추론(UI 디자인 slop 개선)에서 강력 [공식 + AA + 커뮤니티 + 로컬]
- 노력 수준 운용: **`low`와 `medium`의 품질 차이가 크지 않아 `medium` 대신 `low`를 표준 저비용 구간으로 사용**(간단한 수정·보조 리뷰·QA·정형 문서/보고서). 일반 기능 구현 fallback은 `high`, 계약·테스트가 명확한 복잡한 구현·적대적 리뷰·심층 조사·hill climbing은 **`xhigh`**까지 사용. **`max`는 사용하지 않고** 최고난도 장기 hill climbing에는 상위호환인 **`gpt-6.3-astra max`**(`hill-climb` route)를 사용 [커뮤니티 + 로컬]
- 필수 운영 조건 & 약점: **반드시 명확한 목표와 완료 기준("what done looks like")을 먼저 주어야** 성능을 발휘함. 복잡한 구현·hill climbing에서는 **`gemini-4-neon`(`deep-review`·`ideate-optimize`)과 짝지어 계획 검토 및 과적합(overfitting) 방지**를 병행 권장. 서브에이전트 관리·타 에이전트 상황 인지 약점(`plan` 부적합), 암호·수학·보안·LLM 사전학습 영역의 과민 가드레일 차단 및 구버전 자동 다운그레이드, 자체 안전 규칙을 메모리/파일에 기록하는 경향, `max`는 장시간·고비용 폭주 대비 이점이 적어 미사용(`xhigh` 상한) [공식 + System Card + 커뮤니티 + 로컬]
- 쓰는 route: `implement-complex` (`xhigh`); 고난도 fallback(`hill-climb`·`deep-review`·`strict-review`·`investigate`·`design-review`·`creative-dev`·`ux-ideate`·`plan` `xhigh`, `implement` `high`) 및 저비용·보조 fallback(`implement-small`·`light-review`·`browser-qa`·`looper` `low`)

## gpt-6.3-astra (`pi --model gpt-6.3-astra --thinking medium|high|xhigh|max`)  확인: 2026-12-23
- 강점: AA Intelligence Index ~61·Terminal-Bench 4.1 67.3%·Vals Code Migration 89.6%·Terminal-Bench-Science 83%이면서 출력 토큰 효율이 매우 높고 Codex 구독 한도(6.2 대비 영구 3배)가 Claude 5시간 한도와 분리됨. Pi Agent 기반의 안정적인 코드 구현(`medium`)·원인 불명 심층 디버깅(`high`)·차단성 버그 중심의 교차 검수(`xhigh`, `@NewOrbit94` 패턴)·초고난도 eval/알고리즘 hill climbing(`max`, Opus 5.6 `max` 대비 상위호환)에 강하며, **네이티브 영상·모션·오디오 직접 인지**(Ramp Inspect 1위)로 녹화 기반 인터랙션·프레임 판정에 독보적 [공식 + AA + 커뮤니티 + 로컬]
- 약점: (1) AA-Omniscience 환각률 64% — 반드시 코드·파일:행·재현 근거를 요구, (2) 구현 시 과잉 설계 경향, (3) `xhigh` 검수 시 완료 기준이 느슨하면 정상 동작 코드에서도 일거리를 만들어 냄 — 공통 종료 규칙("기능·안정성·보안·수락 기준의 차단성 버그만 fail, 없으면 즉시 pass") 필수 [공식 + AA + 커뮤니티]
- 어떨 때 쓰나: 완료 기준·계약·테스트가 명확한 일상 기능 구현(`medium`), 원인 불명 버그의 심층 추적(`high`), 영상·캡처 기반 모션·UI 완성도 판정(`high`), Neon 리뷰와 짝짓는 차단성 버그 교차 검수(`xhigh`), 명확한 eval·테스트 기준의 초고난도 장기 최적화(`max`)
- 쓰는 route: `implement` (`pi`, `medium`), `investigate` (`pi`, `high`), `design-review` (`pi`, `high`), `strict-review` (`pi`, `xhigh`, `--exclude-tools edit,write`), `hill-climb` (`pi`, `max`)

## gpt-6.2-sol (`pi --model gpt-6.2-sol --thinking high`)  확인: 2026-12-17
- 강점: 스펙과 계약이 명확히 주어진 정형 코딩·반복 워커로 가성비 우수(Astra 대비 ~25% 비용) [커뮤니티 + 로컬]
- 약점: 창의적 아이디어·UX 감각·열린 기획·오케스트레이션과 모호한 의도 파악·복잡한 코드 구현이 약함. 기능 구현(`implement`)은 `gpt-6.3-astra` `medium`으로 이관하고 fallback 용도로 유지 [커뮤니티 + 로컬]
- 쓰는 route: 없음(기본 route는 fallback 전용)

## gemini-4-neon (`pi --model gemini-4-neon --thinking high|medium|xhigh`, fallback `agy --model gemini-4-neon-{effort}`)  확인: 2026-12-23
- 강점: 큰 그림(대국관)·사람 같은 자연스러운 UX 직관·창의적 UI/모션 변형 탐색·사용자 여정 설계·코드 블로트 제거, 1M 컨텍스트와 멀티모달 화면 이해, Astra·Opus 5.6 구현물과의 이종 모델 적대적 코드 리뷰 교차, **핸즈온 시스템 최적화 루퍼**(위임 모드에 머무르지 않고 병목을 직접 수정·가드레일화) [커뮤니티 + 로컬]
- 약점: 큰 그림은 강하지만 세부 사항을 놓치기 쉽다는 지적(`@NewOrbit94`) — 중요 변경은 `strict-review`(`Astra xhigh`)와 이중 교차 검수 권장. Pro/Ultra 구독 쿼터 소모 빠름 [커뮤니티 + 로컬]
- 쓰는 route: `deep-review` (`high`, 적대적 코드 리뷰), `looper` (`high`, 핸즈온 팀 리드·상시 병목 최적화 루퍼), `creative-dev` (`high`), `ux-ideate` (`high`). Pi(`google-ai-ultra`)와 Antigravity(`agy`)의 할당량이 별개이므로 모든 Pi Neon route는 `readOnly` CLI 플래그 미강제 여부와 무관하게 1순위 fallback으로 `agy:gemini-4-neon`으로 전환

## gemini-4-hydrogen (`pi --model gemini-4-hydrogen --thinking xhigh`, fallback `agy --model gemini-4-hydrogen-xhigh`)  확인: 2026-12-14
- 강점: Gemini 4 Carbon 파생 일상 코딩·에이전틱 실행 워커/검증기. 외과적 최소 수정(`SWE-sweep` 강점), 병렬 파일 읽기·검색 배칭(2~2.8배 빠름), 1M 컨텍스트 멀티모달 검증(MKA 53.4%), 규칙·포맷 준수 및 3.8 Flash 대비 2.5배 속도 [공식 + 커뮤니티 + 로컬]
- 약점: 열린 설계·아키텍처(`/plan`) 및 미묘한 원인 불명 버그 추적에는 부적합. `low` thinking으로 낮추면 지능 급락(AA 51 → 27)하므로 `high` 이상 고정 권장 [공식 + 커뮤니티]
- 쓰는 route: `browser-qa` (`xhigh`), `implement-small` (`xhigh`), `light-review` (`xhigh`, `--exclude-tools edit,write`). Pi와 Antigravity(`agy`) 모델 풀에 모두 등록되어 있으며 Pi 소진 시 `agy:gemini-4-hydrogen` (`xhigh`)으로 전환(`readOnly` 강제 route 제외)

## 관찰 로그
- 2026-11-21 `plan`: `claude-fable-5-2`가 `hj-team` 설계 검토에서 P0 8건을 사전 차단하고 `_routes.json` 분리안을 제시함.
- 2026-11-21 `deep-review`: `codex -m gpt-6.2-astra` `xhigh`가 실측 기반 적대적 리뷰에서 P1 11건·P2 24건을 정확히 탐지함.
- 2026-11-21 `implement`: `pi` `gpt-6.2-sol` 4개 병렬 레인이 계약대로 CLI/Mod/Skill을 빠르게 구현함.
- 2026-11-23 X·Reddit 재검토: GPT-6.2 Sol/Astra의 의도 파악·창의성 약점과 Astra의 false positive 경향, Gemini 4 Neon의 UX/창의 강점 및 쿼터 특성을 반영해 `creative-dev`·`ux-ideate`(Neon High), `implement-complex`(Astra High), `browser-qa`(Neon Medium)로 역할을 재분리함.
- 2026-12-14 `gemini-4-hydrogen` (`xhigh`)을 `browser-qa`·`implement-small`·`light-review`에 배정하고 `agy:gemini-4-neon`·`agy:gemini-4-hydrogen`을 등록해 Pi 소진 시 Antigravity(`agy`)로 fallback 연결. `gpt-6.2-astra`를 모두 `gpt-6.3-astra`로 교체하고 `investigate`·`design-review`까지 확장 배정.
- 2026-12-17 `deep-review`를 `gemini-4-neon`(`high`, 1순위 fallback `agy:gemini-4-neon`)으로 전환하고 `implement`를 `gpt-6.3-astra`(`medium`)로 상향.
- 2026-12-22 `claude-opus-5-6`·`claude-sonnet-5-6` 마이그레이션 및 X 실사용·System Card·`@NewOrbit94` 패턴 반영: 5.5 참조를 전량 5.6으로 교체하고 `plan`(`claude-fable-5-2 xhigh`)·`investigate`(`gpt-6.3-astra high`)는 실사용 안정성·오케스트레이션 강점을 고려해 유지, Opus 5.6은 `implement-complex`(`high`)에 집중, `strict-review`(`gpt-6.3-astra xhigh`, `readOnly: true`) 신설 및 `workflow.mjs` 공통 verifier 종료 규칙(기능·안정성·보안 차단성 버그만 fail, 없으면 즉시 pass) 추가.
- 2026-12-23 `@natebirdman` 멀티에이전트 운영 패턴 반영: 핸즈온 시스템 최적화 루퍼 `looper`(`gemini-4-neon high`, 1순위 fallback `agy:gemini-4-neon`) route와 선택 역할 `looper`(`looper` 스킬) 신설, `hj-team meta-sweep` 교차 런 측정 및 `workflow.mjs` Quiet Work·DRY·Fix-Forward 공통 규칙 통합.
- 2026-12-23 Opus 5.6 effort 계층화(`low`/`high`/`xhigh`) 및 `hill-climb` Astra `max` 전환: `medium` 대신 `low`를 표준 저비용 구간으로 사용해 `implement-small`·`light-review`·`browser-qa` fallback에 배치하고 `implement-complex`를 Opus 5.6 `xhigh`로 상향했으며, 사용자 피드백에 따라 `opus-5-6`에서 `max`를 제거(상한 `xhigh`)하고 상위호환인 `gpt-6.3-astra max`를 카탈로그 `efforts`와 `hill-climb` 주력에 배정.
- 2026-12-23 `claude-sonnet-5-6`을 `_routes.json` 카탈로그·전체 route fallback 및 `_models.md` 프로필에서 완전 제거하고, Opus가 없던 `looper` fallback을 `claude-opus-5-6 low`로 대체.
