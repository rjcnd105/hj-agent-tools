# 새 hc-team 런은 큐 flusher가 있을 때만 digest·mailbox를 기본값으로 쓰고, 스냅샷 실패를 숨기지 않는다
> cf31eb4는 hc-team 새 런의 기본값을 hc-teamd 유무로 정하고, 트리 스냅샷을 빠르게·실패를 보이게 하고, herdr mod 설정이 빈 채로 멈추던 것을 고친다.
status: info
ask: none
risk: none
gaps:
- 커밋 본문이 제목 한 줄뿐이라 실제로 겪은 장애 장면이 없다
- `git add -A` 시간이 얼마나 줄었는지 숫자가 없다

## 기본값만 바꿨다면 Node 브로커에서 PO 알림이 쌓이기만 했을 것이다
digest(PO 알림 모음)와 mailbox(동료 메시지 보관함) 큐는 Rust `hc-teamd`의 idle-boundary flush만 비우고, Node 브로커는 그 op을 거부한다. 그래서 flusher 없이 digest를 기본으로 두면 PO가 메시지를 `hc-team flush-po`를 칠 때까지 못 받는다 (예시). 이 커밋은 launch 때 `po.schedule_flush`를 250ms 안에 찔러 보고(`hasQueueFlusher`) 답이 있을 때만 큐 기본값을 쓴다.

## 같은 launch가 flusher 유무와 부모 유무로 다른 meta.json을 남긴다
| 상황 | poNotify | peerDelivery | hindsightWorkers |
|---|---|---|---|
| 전: 옵션·프리셋 없음 | 비움 (읽을 때 all) | 비움 (읽을 때 direct) | 비움 (inherit) |
| 후: flusher 있음, `--parent` 있음 | +digest | +mailbox | !off |
| 후: flusher 있음, 부모 없음 | all | +mailbox | !off |
| 후: flusher 없음 | all | direct | !off |

`hindsightWorkers: off`는 flusher와 상관없이 늘 들어가서, 코딩 역할 명령 앞에 `HINDSIGHT_DISABLE_HOOKS=1 HINDSIGHT_DISABLED=1 HINDSIGHT_RETAIN_SESSIONS=0`이 붙는다. flusher가 없는데 digest·mailbox를 직접 고르면 stderr에 경고가 한 줄 나온다.

같은 커밋의 나머지 변경:

| 곳 | 바뀐 것 | 결과 |
|---|---|---|
| `captureTreeSnapshot` | 임시 index를 빈 파일 대신 진짜 index 복사본(mtime 유지)으로 시작 | `git add -A`가 바뀐 파일만 다시 해시, 진짜 index는 읽기만 |
| send · 하위 슬라이스 · closeSlice | `.catch(() => null)`로 삼키던 스냅샷 실패를 경고로 출력 | `Warning: tree snapshot failed ... falls back to HEAD` |
| `ready` | !스냅샷을 run lock 잡기 전으로 옮김 | 다른 send/ready가 `events.lock`을 최대 5s만 기다리다 실패하던 것을 피함, 실패 시 아무것도 기록 안 함 |
| `computeTreeDiff` | jj+git 공존 저장소에서 옛 `jj:` 기준선을 git 트리로 풀어 씀 | HEAD로 떨어지지 않음 |
| herdr mod-config | 처음 요청한 로드가 안 끝났으면 같은 context라도 다시 로드 | `isCurrent()`가 계속 false로 남던 것 해결 |
| meta-audit | 스키마 2 -> 3, `missing-basetree`는 기준선 받는 새 쓰기 슬라이스만 셈 | `hindsight-low-roi` 감점 10 -> 0 |

## 이미 돌던 런의 동작은 그대로다
기본값은 새 런의 meta.json에 적힐 때만 생긴다. 키가 없는 옛 런은 읽을 때의 기본값 all·direct·inherit을 계속 쓰고, 테스트가 이를 확인한다(`legacy run keeps inherit`). 옵션이나 프리셋 값은 여전히 기본값보다 먼저다.

## 새 런의 워커는 hc-teamd와 상관없이 Hindsight가 꺼진 채 시작한다
프리셋에 `hindsightWorkers`가 없고 `--hindsight-workers`도 주지 않으면 워커의 Hindsight가 꺼지고, 살아 있는 런은 `hc-team tune <runId> --hindsight-workers ...` 뒤 refresh해야 바뀐다. meta-audit 문구는 여러 워커가 한 bank를 동시에 recall하는 것을 시간초과의 흔한 원인으로 든다.

## 출처
- `git show cf31eb4` (6개 파일, +273 −30): herdr/lib/mod-config.js, skills/hc-team/scripts/hc-team.mjs, skills/hc-team/scripts/meta-audit.mjs, tests/hc-team.test.mjs, tests/herdr-mods/mod-config.test.mjs 전부 읽음
- tests/hc-team-v2.test.mjs는 테스트 이름과 assert 줄만 읽음
