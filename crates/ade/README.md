# ade

ADE 보고서의 발행·검사·조회 CLI. 저장소 경로는 `--store`, `ADE_STORE`, `~/.local/share/ade` 순으로 정한다.

```sh
ade check report.ade.md
id=$(ade publish report.ade.md --model my-model)
ade list                                  # 보고서마다 한 줄: id | status | title | ask
ade list --live 't7@1796712345000,home/t9@1796712346000' --limit 24 --json
ade view "$id" --json
```

처음 발행할 때는 CLI가 ID를 발급한다. 등록된 초안 경로를 다시 발행하면 같은 ID를 쓴다. 최신 원문과 같으면 버전을 추가하지 않고 stdout에 ID, stderr에 `unchanged`를 출력한다. 다른 경로에서 같은 보고서를 편집하려면 먼저 `ade read "$id" --to new.ade.md`로 새 초안을 만든다. `check`와 `publish`는 `file:line: level: code: message | fix: <example>` 형식으로 진단한다.

- `a/<id>/meta.json`이 현재 버전을 가리킨다. 버전별 원본과 블록 맵은 `a/<id>/v/<n>/{report.ade.md,blocks.json}`에 있다. 블록 범위는 원문 기준 UTF-16 `[start, end)`다. 같은 본문은 같은 제목 아래에서 먼저 연결하고, 각 후보 집합의 개수가 같으면 등장 순서로 구별한다. 어느 블록의 ID를 이어받아야 할지 모호하면 새 ID를 발급한다.
- `index.tsv`는 헤더에 행 수를 기록한다. 각 행의 열은 `id`, `published_ms`, `metadata`다. `metadata`의 `draft_paths`로 초안의 ID를 찾는다. 인덱스가 없거나 잘렸거나 갱신에 실패하면 `meta.json`과 코멘트 기록으로 목록을 복구한다. 읽을 수 없는 `meta.json`은 경고를 내고 건너뛴다. 발행이나 코멘트 기록이 이미 저장됐다면 인덱스 갱신 실패에도 CLI는 ID를 반환한다.
- 첫 `list`는 `{live, ended:{rows,next,total}}`, `--after <cursor>`를 넘긴 호출은 `{rows,next,total}`을 반환한다. 커서는 `<published_ms>,<id>`이고, 앞 페이지가 확인한 보고서로 끝나면 `confirmed:<published_ms>,<id>`다. 직접 만들지 말고 직전 응답의 `next`를 그대로 넘긴다. `--scope`는 cwd의 경로 요소 단위 prefix다. `--my-turn`은 결정이 필요하거나 요청이 있는 보고서만 골라, 작성자 활동 상태와 무관하게 `ended`에서 최신순으로 반환하며, 확인한 보고서는 맨 뒤에 둔다. `--scope`, `--filter`, `--after`, `--limit`와 함께 쓸 수 있고 `total`은 필터를 통과한 전체 수다. 각 행의 `unseen`은 현재 기기에서 최신 버전을 아직 읽지 않았는지, `confirmed`는 최신 버전을 [확인했는지](#확인과-삭제) 나타낸다. 확인한 보고서의 `unseen`은 항상 `false`다.
- 카드의 `row.face`는 발행할 때 `face.json`에 기록한다. 첫 overview 블록을 카드 크기에 맞게 잘라 담는다. 꺼낼 블록이 없으면 첫 절의 lead를 쓴다. 그것도 없으면 일반 표의 첫 데이터 행(셀은 ` · `로 연결), 첫 목록 항목, 본문의 첫 문장 순으로 찾고, 본문에 쓸 문장이 없으면 결론을 쓴다. `list`는 반환할 행의 face만 읽고, 파일이 없거나 캐시에 기록된 요약 규칙·스키마가 현재와 다르거나 본문이 비어 있으면 같은 버전의 보고서에서 메모리로 다시 만든다. 공개 `row.face`의 스키마 번호와 저장용 캐시 버전은 별개다.
- `view`는 schema 1이다. 블록·행·mark와 막대 비율을 CLI에서 계산한다. Overview에는 접는 순위를 내보내고, 실제 800 px 예산은 pane 크기를 아는 mod가 적용한다.
- `publish`는 앱 폴더에 쓰지 않는다. 읽을 수 있는 로컬 이미지는 보고서와 같은 디렉터리 아래에 두고, 독립 Markdown 이미지로 넣는다. `view --cache <dir>`는 본문 이미지 파일을 해당 폴더에 hardlink하거나 복사한다. `src`는 해당 폴더 안의 파일 이름이며 Herdr mod가 앱 상대 경로를 붙인다. `check`도 발행과 같은 이미지·Figure 검사를 실행한다. 읽을 수 없는 이미지는 `image`, 렌더링할 수 없는 Figure는 `figure-fallback`으로 알리며 저장소나 캐시에는 쓰지 않는다. Mermaid 렌더러가 없거나 실패하면 원본 코드를 보여 준다. D2와 Typst는 코드로, SVG는 파일로 보여 준다.
- Herdr 안에서 실행하면 `hc get --json`의 현재 terminal identity를 기록한다. `--model`을 주면 그 값을 쓴다. 옵션을 생략하면 첫 발행은 launch argv에서 모델을 읽고, 재발행은 직전 발행본과 터미널 주소·생성 시각이 같을 때만 모델을 이어받는다. 작성자가 다르거나 신원을 확인할 수 없는 재발행에서는 모델을 비운다. Herdr 밖에서 발행한 보고서는 Ended로 분류된다.

`check`와 `publish`는 문장부호(`ko-punct`), 번역투(`ko-style`), 거친 표현(`ko-rough`)을 줄 번호와 고치는 예시로 알려 준다. 발행을 막지는 않는다. 숫자 사이의 en dash, 코드, Markdown 링크의 목적지, `출처`, `states`의 `미확인` 열 내용은 검사에서 제외한다. `에 의해`, `할 수 있`, `것이다`는 표현별로 세 번째부터 알린다. 요청은 `ask: 캐시 키 되돌리기 승인 (5분)`처럼 쓴다.

## 전용 작성기

```sh
ade write --to ~/.local/share/ade-drafts/ci-cache.ade.md - ci.log <<'NOTES'
캐시 키를 되돌리면 6분 20초. 누가 되돌릴지는 아직 정하지 않았다.
NOTES
ade write --guide   # 작성기가 따르는 안내문. 긴 자료용 지침까지 나온다
```

`write`는 자료 파일과 stdin 메모(`-`)를 작성 모델에 넘기고, 받은 보고서를 검사해 초안으로 저장한 뒤 `Publish:` 명령과 원문을 출력한다. 발행은 사실을 대조한 에이전트가 그 명령으로 한다. 틀린 숫자가 정식 버전으로 남지 않게 하기 위해서다. 모델은 도구, 하네스, 세션 없이 안내문(`src/write/guide.md`)과 자료만 본다. 자료 원문이 모두 합쳐 8,192바이트 이상이면 `src/write/long.md`를 안내문 뒤에 붙인다. 독립된 결정이 여럿인 자료라면 첫 절에 결정마다 무엇을 유지하고 바꾸는지 표로 쓰게 하는 지침이다. 이 표는 첫 화면에서 접히므로 판정은 제목과 결론에도 나온다. `ade check`는 문법만 보고, 빠진 결정은 찾지 못한다. 검사에서 오류나 경고가 나오면 진단을 붙여 한 번만 다시 쓰게 한다. 고친 글의 오류가 처음보다 많거나 두 번째 호출이 실패하면 첫 글을 쓴다. `no-mark`는 다시 쓰게 하지 않는다. 모델에 돌려보내면 없는 이상 징후를 지어내라는 요청이 되기 때문이다. 같은 숫자가 두 번 나온다는 `dup-number`만 있을 때도 다시 쓰지 않는다. 긴 자료에서는 그 경고 하나가 0.46달러와 144초짜리 재작성을 불렀다. 두 글은 같은 폴더의 임시 파일에서 검사하고 `--to`에는 마지막에 한 번만 쓴다. 그 사이 같은 이름의 파일이 생기면 덮어쓰지 않고 보고서를 둔 경로를 알린다. 오류가 남으면 초안을 남기고 실패로 끝난다. `--to`에 이미 파일이 있거나 다른 아티팩트가 그 경로로 발행한 적이 있으면 모델을 부르기 전에 거부한다. 작성하는 동안 다른 아티팩트가 그 경로를 차지하면 `Publish:` 명령의 `publish --new`가 거부한다.

기본 모델은 `openai-codex/gpt-6.3-astra:medium`이고 PATH의 `pi`로 호출한다. `--writer`나 `ADE_WRITER`에 `provider/model:thinking`을 주면 바뀐다. 호출 한 번은 140초에서 끊어서 두 번 불러도 5분을 넘지 않는다. `Publish:` 명령이 `--model`로 작성 모델을 넘겨 카드에 그 이름이 남고, 작성자에는 발행한 터미널이 남아 코멘트는 그 에이전트에게 간다.

## 일을 보지 못한 독자

보고서를 읽는 주인은 그 일을 보지 못했고 원문도 열지 않는다. 그래서 문법이 두 가지를 요구한다.

- 제목 아래 `goal:` 줄에 무엇이 누구에게 나아져야 했고 왜 필요했는지 쓴다. 뷰어는 결론 위에 "목표"로 그린다. 줄이 없으면 `goal-missing`, 90자를 넘으면 `goal-long` 경고가 나온다. 자료에 목표가 없으면 `goal: none`으로 쓴다.
- 일한 쪽만 아는 번호(`S15`, `r1`, `D3`, `#0f31b5`)를 설명 없이 쓰면 `inner-label` 경고가 나온다. `보고서 카드 작업(S15)`처럼 풀어 쓴 말 뒤의 괄호, 코드 표기, `## 출처`는 넘어간다. 글자 모양만 보므로 다른 은어는 찾지 못한다.

둘 다 새 글을 쓰는 사람에게 주는 조언이라, 이미 발행한 보고서를 볼 때는 나오지 않는다. 문장은 ASD-STE100의 쓰기 규칙을 한국어로 옮겨 쓴다. 그 규격은 문장과 낱말만 다루므로 목표와 이유는 안내문이 따로 요구한다.

## 영상 첨부

보고서와 같은 디렉터리 아래에 `clip.mp4`를 두고, 본문에 `![실행 화면](clip.mp4)`를 한 줄로 쓴다. `.mp4`, `.mov`, `.m4v`, `.webm`을 지원한다. `ade check`는 읽을 수 없는 영상에 `image` 경고를 낸다. `ade publish`는 영상 원본을 보관하고, 한 파일이 200 MB(200,000,000바이트)를 넘으면 크기를 표시하고 발행을 거부한다.

PATH에 `libwebp_anim`을 지원하는 `ffmpeg`가 있으면 1초 지점의 PNG 포스터(너비 최대 1280px)와 첫 6초의 무음 반복 WebP(8fps, 너비 최대 640px)를 저장한다. 1초 지점에 프레임이 없으면 첫 프레임을 포스터로 쓴다. `ffmpeg`가 없거나 실패하면 원본만 발행하고 `video-preview` 경고를 낸다. 정지 화면처럼 `ffmpeg`가 포스터와 정적 WebP를 출력한 경우에도 경고를 내고 포스터만 쓴다.

`ade view <id> --json --cache <dir>`의 schema는 그대로 1이다. 영상은 `kind: "image"`이며 기존 `src`는 포스터를, `w`·`h`는 원본 크기를 가리킨다. 값을 읽지 못한 크기는 0이다. 회전 메타데이터를 적용한 포스터와 미리보기의 종횡비는 원본과 다를 수 있다. 영상에만 아래 필드를 추가한다.

```json
{"video":{"file":"<sha256>.mp4","poster":"<sha256>.png","preview":"<sha256>.webp","duration_ms":3000}}
```

`file`·`poster`·`preview`는 `src`와 같은 캐시 디렉터리 아래의 파일 이름이다. `ffmpeg`가 없거나 실패하면 `poster`와 `preview`는 `null`이다. 포스터는 생성됐지만 WebP가 무한 반복 애니메이션이 아니면 `preview`만 `null`이다. 길이를 읽지 못하면 `duration_ms`도 `null`이다. `ade open <id> --asset <file>`로 원본을 시스템 기본 앱에서 연다(macOS: `open`). 해당 Artifact에 저장된 자산의 파일 이름만 받는다.

## 상태 표와 수치

`::states` 표의 첫 열은 항목명이다. `표시`, `확인`, `결과`, `상태` 열은 전부 비어 있어도 상태 열이며, 빈 칸은 `미확인`이다. `미확인` 열에는 확인할 내용을 적을 수 있다. 나머지 열은 비어 있지 않은 칸이 모두 상태어, `+`나 `?`, 표식이 붙은 상태, 또는 전후 상태일 때 상태 열로 본다. `성공`, `확인됨`, `완료`는 확인된 상태, `안됨`, `불가`, `실패함`은 실패로 읽는다. 항목명과 `비고`·`근거`·`메모`를 제외하고, 비어 있지 않은 칸의 절반 이상이 상태를 쓰면 섞여 들어온 다른 표현에 `state-word` 경고를 낸다.

`!480ms`처럼 값에 붙인 `!`만 인라인 표식으로 읽는다. `! 480ms`는 일반 텍스트다. `::trace` 행 맨 앞이나 `path:` 노드 앞의 `!`는 기존 구조 문법으로 계속 읽는다. 상태 셀에 `!`만 쓰면 `state-mark` 오류가 나므로 `!안 됨` 또는 `!됨`처럼 뜻을 쓴다. 예전 버전에서 이미 발행한 `!`는 계속 실패 상태로 표시하고 경고만 낸다. `실패 -> 됨`처럼 전후를 한 셀에 쓰면 `실패 → 됨`으로 표시하고 최종 상태를 기준으로 분류한다. 상태 열이 여럿이면 행은 가장 나쁜 상태를 따른다. `판정` 열의 자유 형식 범주로 묶는 표는 범주명을 쓴다.

상태 밴드의 기본 묶음은 `안 된 것`, `일부 미확인`, `전부 확인됨` 순이다. 화면에는 빈 묶음을 생략하지만 `derived-number`는 0개와도 비교한다. `판정` 범주는 문서에 처음 나온 순서를 유지한다. `band.groups[].count`는 묶음의 행 수다. `unknown`은 `일부 미확인`의 남은 확인 항목 수이며 나머지 묶음에서는 `null`이다. 행마다 `미확인` 열에 이름을 적은 항목이 있으면 그 수를 세고, 없으면 미확인 상태인 셀 수를 센다. 결론의 `일부 미확인 3개다`는 행 수와, `남은 확인 3개다`는 항목 수와 비교한다.

`dup-number`는 서로 다른 블록에 반복된 숫자를 알린다. `12ms였다`와 `12 ms로`처럼 단위 뒤에 바로 한글이 오는 표현도 검사한다. `2개`처럼 한 자리 정수인 개수(`개`, `건`, `행`, `명`, `회`)는 다른 대상을 셌을 가능성이 커 제외한다. 두 자리 이상의 개수나 `2ms` 같은 측정값은 계속 검사한다. `::stats`의 `series[].v`는 일반 문자열이다. 인라인 코드의 백틱은 제거하되 코드에 든 `->`는 값 구분자로 사용하지 않는다.

`ask`는 화면에 보이는 글자 기준 36자를 넘으면 `ask-long` 경고가 난다. 행동 하나와 예상 소요 시간을 남긴다. 헤더 필드가 두 번 나오면 두 번째를 지운다. 속성값에 공백이 들어가면 따옴표로 묶는다. `block-unclosed`는 여는 `::kind`에 대응하는 닫는 `::`가 없다는 뜻이다. `patch`의 진단 줄 번호는 전체 보고서가 아닌 교체 텍스트 기준이다. 예전 결론 글자 수 규칙에서 통과했던 발행본은 새 규칙에 걸려도 조회할 수 있으며 `verdict-long` 경고를 표시한다.

## 확인과 삭제

```sh
ade confirm "$id" --version "$version"         # 확인한 보고서를 목록 뒤로 보낸다
ade confirm "$id" --version "$version" --undo  # 확인을 취소하고 원래 순서로 되돌린다
ade delete "$id" --version "$version" --yes    # 저장된 보고서를 영구 삭제한다
```

`confirm`은 현재 기기에서 해당 버전을 확인했다고 기록한다. `list`는 확인한 보고서를 작성자가 활동 중이어도 `live` 대신 `ended`에 넣고, 확인하지 않은 보고서 뒤에 최신순으로 둔다. `count --unseen`에서도 제외한다. 새 버전이 발행되면 확인 표시가 풀려 원래 순서로 돌아간다. `seen`은 읽음만 기록하고 순서는 바꾸지 않는다.

`delete`는 저장소에 있는 보고서의 모든 버전, 첨부 파일, 코멘트, 결정과 히스토리 기록, 현재 기기의 열람, 확인, 발송 기록을 지운다. 되돌릴 수 없으며 `--yes`가 없으면 실행하지 않는다. 저장소 밖의 원본과 초안 파일은 지우지 않는다. 코멘트가 있으면 대기 중인 알림을 회수할 수 있도록 `.local/deleted/<id>`에 내용 없는 삭제 표시만 남긴다. 삭제 확정 뒤 정리 오류는 경고로 구분한다.

두 명령 모두 `--version`이 최신 버전과 다르면 아무것도 바꾸지 않고 `report version changed; refresh before retrying` 오류를 낸다. 새 버전을 읽은 뒤 그 버전 번호로 다시 실행한다.

## 코멘트와 블록 수정

```sh
ade outline "$id"
ade read "$id" --block "$block"
pin=$(ade comment add "$id" --block "$block" --version "$version" --quote 'quoted part' --start 15 --end 26 --body '이 문장의 의미를 설명해 주세요.')
ade comment add "$id" --block "$typed_block" --version "$version" --row 0 --prompt '근거'
ade comment add "$id" --kind feedback --body '보고서 전체에 대한 의견'
ade comment reply "$pin" --body '추가 질문입니다.'
ade comment show "$pin" --for-agent
ade comments "$id" --open
ade patch "$id" --block "$block" --version "$version" replacement.md  # 또는 `-`로 stdin에서 읽기
ade comment resolve "$pin"
ade seen "$id" --version "$version"
ade count --unseen
```

`comment add`는 `--block`이 있으면 Pin, 없으면 Feedback을 만든다. 블록 전체에 Pin을 달 때는 `--block`만 위치로 지정한다. 한 번에 보내는 요청은 `--prompt '이해 안 됨'`, `'더 깊게'`, `'예시'`, `'근거'` 중 하나다. mod는 선택할 때 받은 `view.version`을 `--version`으로 넘긴다. 발행으로 버전이 바뀌면 CLI가 Pin을 만들지 않고 새 버전에서 다시 선택하라고 안내한다. `--row`에는 `--version`이 필수다. Typed 블록의 `--row`는 `view`의 `rows` 배열(Decision은 `opts`)에서 0부터 센다. CLI가 그 행의 텍스트를 인용으로 저장한다. 인용 Pin의 `--start`와 `--end`는 `view`가 반환한 해당 블록의 `md` 필드에서 세는 UTF-16 `[start, end)` 범위다. `ade read --block`은 표시용으로 변환하기 전 원문이므로 이 범위 계산에 쓰지 않는다.

`view`의 `pins`와 `feedback`은 각각 댓글 스레드 배열이다(`id`, `kind`, `version`, `created_ms`, `body`, `resolved`, `replies`). Pin에는 작성 당시의 `anchor`, 현재 `location`, `outdated`가 붙는다. `location.range`도 현재 블록의 `md` 기준이다. 인용 Pin은 원래 블록 내부에서만 다시 찾는다. 행 Pin은 같은 블록 안에서 모든 셀의 값과 위치가 같은 행이 한 번만 나오면 이동한다. 빈 칸과 셀 안의 `|`도 구분한다. `::states` 행 Pin은 당시 발행 버전의 원본 셀을 비교한다. 화면에 똑같이 `미확인`으로 표시되더라도 빈 칸과 직접 적은 `미확인`은 다른 셀이다. 이전 CLI가 남긴 행 Pin도 당시 발행 버전에서 셀을 다시 확인한다. 위치를 찾지 못하면 `location: null`이다. `comments --open`은 해결되지 않은 코멘트를 모두 보여 주고, 위치가 사라진 Pin에는 `outdated`를 표시한다. `open_pins`도 해결되지 않은 코멘트를 모두 센다.

댓글 추가·답글·해결·다시 열기·삭제는 `a/<artifact>/comments/`에 기록당 JSON 파일 하나를 추가하고 새 기록 ID를 출력한다. `reply`, `resolve`, `reopen`, `delete`에는 최초 `add`의 스레드 ID를 넘긴다. `comment show <id> --for-agent`와 `deliver claim <id>`에는 원문이나 답글 ID를 넘긴다. 작성자가 종료돼 다른 수신자를 골랐다면 `comment show`에 `--alternate-recipient`를 더하면 원 작성자도 메시지에 표시된다. 전달 메시지에는 코멘트 ID와 답글 명령이 있다. Pin에는 2 KB 이하인 블록의 원문과, stdin으로 패치하면서 답글까지 남기는 명령이(더 큰 블록에는 원문 대신 읽는 명령이), Feedback에는 최신 원본 경로에서 다시 발행하는 명령과 새 경로에 초안을 만드는 `read --to` 명령이 붙는다.

`ade deliver claim <id>`는 실제로 발송하지 않고 해당 기기에서 발송 권한을 선점해 토큰을 출력한다. 보내기 직전에 `ade deliver refresh <id> --token <token>`으로 현재 선점을 갱신한다. 전송 실패가 확인되면 `ade deliver release <id> --token <token>`으로 해제한다. 발송 기록 없이 60초가 지난 선점은 다시 가져올 수 있다. 전송이 수락되면 `ade deliver sent <id>`, 수신이 확인되면 `ade deliver delivered <id>`로 기록한다. 두 상태에서는 선점이나 해제가 다시 성공하지 않는다. 호출자는 선점이 교체됐을 때 다른 호출자의 기록을 바꾸지 않도록 `release`, `sent`, `delivered`에 `--token <token>`을 넘긴다. 열람 버전, 확인한 버전, 발송 기록은 `.local/`에 따로 둔다. `seen --version`에는 화면에 표시한 버전을 넘긴다. 발행이 먼저 끝나도 표시하지 않은 새 버전까지 읽음으로 처리하지 않는다. 뷰어는 `hc send --json`의 종료 코드와 오류 종류가 발송 전 거절을 함께 나타낼 때에만 선점을 즉시 해제한다: `not_found`(3), `blocked`(9), `status_mismatch`(10), `finished`(11). 연결 끊김, 시간 초과, 알림 파일 쓰기 오류로 발송 여부를 알 수 없으면 선점을 유지한다. 토큰은 로컬 기록만 보호한다. 외부 전송이 선점 만료 뒤에 끝나거나, 전송이 수락된 뒤 `sent`를 기록하기 전에 프로세스가 종료되면, 후속 발송과 중복될 수 있다.

`ade deliver claim <id> --route hc-send|notice-file`은 전송 방식도 선점에 기록한다. `ade deliver status <id> --json`은 저장소를 수정하지 않고 `state`, `token`, `claimed_ms`, `age_ms`, `route`, `comment`를 반환한다. `state`는 `unclaimed`, `claimed`, `sent`, `delivered` 중 하나다. `claimed_ms`는 마지막 선점이나 갱신 시각(Unix 밀리초), `age_ms`는 그 뒤 지난 시간이다. 수락·수신 기록 이후에도 선점 시각은 유지한다. `unclaimed` 상태에서는 `token`, 두 시각 필드, `route`가 모두 `null`이다. 방식 없이 선점했거나 이전 CLI가 만든 기록은 `route: null`이다. `comment`는 `exists`, `resolved`, `outdated`를 담는다. 삭제된 댓글이나 답글은 `exists: false`이고, 알려지지 않은 댓글 ID는 종료 코드 `1`을 반환한다.

`patch`는 지정한 블록의 원문이 `--version`에서 읽은 것과 최신 버전에서 같은 경우에만 변경한다. 블록 종류는 유지해야 한다. Typed 블록을 바꿀 때는 여는 `::kind`와 닫는 `::`를 함께 넣는다. 전체 보고서를 다시 검사하며, 이웃 블록의 경계나 절 구조가 바뀌면 발행하지 않는다. 블록 ID와 원래 작성자는 유지한다. `patch`는 저장소에만 새 버전을 만들며 초안을 읽거나 쓰지 않는다. `--reply-to <스레드> --reply <내용>`을 주면 발행한 뒤 그 스레드에 답글을 남긴다. 스레드가 없거나 답글이 비어 있으면 패치도 발행하지 않는다.

## 히스토리

```sh
entry=$(ade log choice "$id" --what '재시도 횟수' --pick '한 번' \
  --over '세 번: 장애가 길어지면 부하가 늘어난다' --why '한 번이면 순간 지연을 넘긴다' \
  --under '재시도는 한 번으로 제한했다')
printf '%s\n' '같은 키를 보내면 서버가 첫 요청의 결과를 돌려준다.' |
  ade log qa "$id" --question '왜 같은 키를 다시 보내?' --answer -
ade log list "$id" --json
ade log hide "$entry"
ade log remind --hook claude
```

`choice`는 실제로 검토한 대안과 채택 이유를 기록한다. `--over '이름: 이유'`는 한 번 이상 줄 수 있다. `qa`는 채팅에서 보고서에 관해 받은 질문과 답변 전체를 기록한다. `--answer -`는 stdin에서 답변을 읽는다. 질문과 답변 양쪽에서 앞뒤 빈 줄과 마지막 줄 끝의 공백만 지운다. 첫 줄의 들여쓰기와 본문 안의 공백·줄바꿈은 그대로 두므로 끝 줄바꿈 유무만 다른 답은 같은 내용으로 기록된다. 답변이 4,000자를 넘으면 `log-long`을 출력하고 저장한다. 같은 버전의 네 번째 선택부터는 `log-many`를 출력하고 저장한다. `--under`는 최신 보고서에서 정확히 일치하는 제목 아래 첫 블록의 ID를 기록한다. ID를 이미 알면 `--block`을 쓴다. 같은 종류와 내용을 다시 기록하면 처음 기록한 위치를 유지하고 같은 ID와 `unchanged`를 반환한다.

기록은 `a/<id>/log/`에 JSON 파일 하나씩 덧붙인다. 선택, 질문, 숨김은 새 버전을 만들거나 `index.tsv`·읽음 상태를 바꾸지 않는다. `publish`와 `patch`는 새 버전이 저장될 때만 바뀐 블록 ID를 기록한다. 첫 `publish`는 선택 기록 명령을 stderr에 한 줄로 안내한다. 버전 기록을 쓰지 못하면 `log-write`를 경고하고 발행은 성공한다. `log hide`는 기록을 지우지 않고 목록에서 숨기며, 그 기록에 달린 댓글은 남긴다. 깨진 기록은 경고하고 건너뛴다.

`view --json`의 schema는 1이다. `history`는 보이는 `choice`, `qa`, `version`을 시간순으로 반환하며, 기존 저장소에 기록이 없으면 `[]`다. `log list --json`은 같은 배열을 반환한다. 연결한 블록이 최신 버전에 없으면 `block`은 `null`이고, `changed`는 최신 버전에 남은 블록만 담는다. `changed_n`은 발행 당시의 변경 수다. `by`는 다른 터미널이 남긴 기록에만 이름이나 주소를 담는다. `log remind`는 현재 터미널의 발행 후보가 인덱스에 있을 때만 `hc get`으로 주소와 생성 시각을 확인하고 최신 3개까지 안내한다. 일치하는 보고서가 없으면 아무것도 출력하지 않는다. 프롬프트마다 컨텍스트에 쌓이므로 안내는 한 줄이다. 채팅에 쓸 답 전체를 stdin으로 넘기라고 안내하고, 셸이 덧붙인 끝 줄바꿈은 `log qa`가 지운다. 세션 대화는 읽지 않는다.

```sh
question=$(ade comment add "$id" --entry "$entry" --prompt '왜')
ade comment show "$question" --for-agent
ade comment reply "$question" --resolve --body '순간 지연은 한 번 더 시도하면 넘길 수 있습니다.'
ade comment add "$id" --entry "$entry" --switch 0
ade comment add "$id" --entry "$entry" --body '대안의 비용도 설명해 주세요.'
```

`--entry`는 `--block` 대신 히스토리 항목에 Feedback을 단다. 선택에는 `--prompt '왜'` 또는 `--switch <0부터 센 대안 번호>`, 질문에는 `--prompt '더 쉽게'`를 쓸 수 있다. 직접 쓴 `--body`에는 `intent`가 없고, 질문과 변경 요청은 각각 `intent: "ask"`, `intent: "switch"`를 가진다. 전달 메시지는 `[Artifact question]`, `[Artifact change]`, `[Artifact feedback]`을 구분하며 연결한 항목을 `About:`으로 알린다. 질문 답변은 보고서를 바꾸지 않고 600자 안에서 `comment reply --resolve`로 답과 해결 상태를 한 번에 기록한다. 같은 잠금 안에서 이전 CLI도 읽을 수 있는 답글과 해결 기록을 차례로 쓴다. 해결 기록 쓰기에 실패하면 남은 답글 ID와 다시 실행할 해결 명령을 알린다. 이미 해결된 스레드에는 답만 추가한다.

## 초안과 병합

```sh
ade read "$id" --to new.ade.md
# new.ade.md 수정
ade publish new.ade.md
```

`read --to`는 존재하지 않는 경로에 최신 원문을 쓰고 그 버전을 초안의 기준으로 기록한다. `meta.json`의 `drafts`에는 초안의 실제 경로와, 그 경로의 바이트가 마지막으로 일치했던 버전이 들어간다. `source_path`는 마지막으로 새 버전을 발행한 경로이며 `patch`는 이를 바꾸지 않는다. 등록되지 않은 경로에 `--id`를 주면 파일이 저장된 버전과 바이트까지 같을 때만 기준을 찾는다. 다른 Artifact에 등록된 경로와 존재하지 않는 ID는 거부한다. 옮긴 파일도 새 경로로 취급한다.

`publish`는 초안과 최신 발행본의 헤더, 절 제목, 블록을 기준 버전의 같은 단위와 짝짓는다. 단위의 순서와 각 블록이 속한 절을 구조로 본다. 한쪽만 구조를 바꿨으면 그 구조를 유지하면서 다른 쪽 본문 수정을 같은 단위에 적용한다. 양쪽이 바꾼 구조가 같으면 서로 다른 단위의 본문 수정을 합친다. 구조가 서로 다르거나, 짝을 확정할 수 없거나, 한쪽에서 고친 단위를 다른 쪽이 지웠거나, 같은 단위를 다르게 고쳤으면 `stale-draft`로 거부한다. 병합 결과가 검사나 절·블록 경계 검증을 통과하지 않아도 거부한다. 거부된 발행은 초안이나 저장된 버전을 바꾸지 않는다. 충돌 부분을 최신본과 일치시켜 발행한 뒤 자기 편집을 다시 넣을 수 있다. 기준을 찾을 수 없거나 그대로 합칠 수 없으면 진단의 `read --to` 명령으로 새 초안을 만든 뒤 미발행 편집을 옮긴다.

병합에서 같은 블록으로 확인하면 본문을 고치거나 다른 절로 옮겨도 최신본의 블록 ID를 유지한다. 다른 디렉터리의 초안에서 이미지 블록을 그대로 두고 발행하면 동명 파일 유무와 관계없이 저장된 이미지를 유지한다. 그 초안에서 다른 이미지를 쓰려면 Markdown의 이미지 경로를 바꾼다.

`draft-merged`는 최신본에서 가져온 단위 수를 알린다. 결과의 원문과 병합에서 확인한 블록 ID의 위치가 최신본과 같으면 새 버전을 만들지 않는다. 병합한 원문이 같아도 확인한 ID의 위치가 다르면 새 버전을 만들고 핀은 같은 ID를 따라간다. 결과가 초안과 다르면 발행을 저장한 뒤 같은 파일에 되쓴다. 읽은 뒤 초안이 바뀌었거나 쓰기에 실패하면 `draft-sync`를 내고 기준 버전은 그대로 둔다. 저장된 병합 결과는 `read --to`로 가져올 수 있다. 되쓰기는 파일을 교체하지 않으므로 중간에 끊길 수 있다. 이때 전체 결과는 저장소에 남는다. `draft-merged` 뒤에는 편집기의 이전 버퍼를 저장하기 전에 초안을 다시 읽는다. 저장소 안에 있는 버전 파일은 `publish` 입력으로 줘도 그대로 둔다.

## 검증

```sh
cargo test --manifest-path crates/ade/Cargo.toml
ADE_BIN=/path/to/ade sh crates/ade/tests/fixture-store.sh "$(mktemp -d)"
```

`ADE_FIXTURE_LIVE=1`은 Herdr terminal에서 현재 terminal에 연결된 Live 보고서 하나를 추가한다. 기본값으로 히스토리 예제를 포함해 Ended 115개를 만든다. `fixture-store.sh STORE --history-only`는 히스토리 예제만 발행하고 실제 `view --json`을 출력한다. `tests/golden/*.{face,view}.json`은 CLI와 mod의 공유 fixture다. 전달 메시지 골든은 `tests/golden/delivery-*.txt`에 있다. 갱신하려면 `ADE_UPDATE_GOLDENS=1 cargo test --manifest-path crates/ade/Cargo.toml --test contract --test review_a --test log`를 실행하고 diff를 확인한다. 골든은 의도적으로 Herdr·`pelers` 없이 생성한다. `face-goldens.lock`은 저장용 `projection` 버전과 모든 카드 골든의 SHA-256을 기록한다. 카드 골든이 바뀌면 먼저 `src/face.rs`의 비공개 `PROJECTION`을 올린다. 버전이 같으면 검사와 재생성 모두 변경을 거부한다. 공개 `face` 번호는 출력 스키마가 바뀔 때만 올린다.

랩의 v2 샘플 5개는 그대로 복사했다. 초기 포맷 샘플 `A-ade`와 `A-ade1`의 원본은 `tests/fixtures/legacy/`에 보존하고, v2로 옮긴 사본을 통과 코퍼스에 넣었다. 스킬 시험의 S15 보고서는 그대로, S18 보고서는 전후 상태를 전이 셀로 합친 사본을 코퍼스에 넣었다. 원본 S18은 `tests/fixtures/skill-original/s18.ade.md`에 따로 보존한다. 배포하지 않는 오류 fixture는 `tests/fixtures/errors/`에 있다.
