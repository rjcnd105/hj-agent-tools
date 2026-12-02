# GitKraken 12.7.1 액션 인벤토리

`gitkraken-actions.tsv`는 GitKraken 12.7.1에서 사용자가 실행할 수 있는 액션을 행 하나에 하나씩 담는다. 컬럼은 `target	trigger	label	scope	evidence	confidence`이다. 전체 537행이고, `seen`이 419행, `inferred`가 118행이다. 범위 밖 영역은 31행이며 `scope=excluded`로 표시했다. label은 `src/strings/en-us.json`의 영어 문자열이고, `{0}`, `{1}`은 런타임 치환 자리다.

## 대상별 행 수 (전체 / seen / excluded)

| 영역 | target: 전체/seen/excluded |
|---|---|
| 커밋 그래프 | commit 37/35/1, detached-head 14/14/1, wip 3/1/0, commit-parent 2/2/0, graph-header 4/4/0, ir-step 6/6/0 |
| 브랜치 | local-branch 52/52/2, local-branch-multi 5/5/0, branch-folder 2/2/0, head-branch 10/0/0, remote-branch 21/11/0 |
| ref 기타 | tag 24/24/0, stash 7/6/1, stash-multi 3/3/0, worktree 17/14/1, remote 10/9/0, submodule 8/7/0 |
| 파일 | file-unstaged 21/21/3, file-staged 7/3/0, file-conflicted 6/6/0, file-multi 12/12/0, folder 10/10/0, file-list 1/1/0, file-commit-diff 11/11/0 |
| diff | hunk 4/4/0, line 5/5/0, diff-view 11/0/0 |
| 드래그 앤 드롭 | drag-drop 15/13/0 |
| PR | pull-request 10/10/0, pr-filter 5/4/0, pr-view 17/0/0, pr-create 9/0/0 |
| Jira | jira-issue 8/8/4, issue-filter 4/4/0, jira-panel 26/0/3 |
| 셸 UI | toolbar 25/17/0, commit-panel 20/12/2, left-panel-section 24/23/5, repo-tab 8/7/0, tab-group 1/1/0, repo-breadcrumb 2/2/0, terminal 8/8/0, text-input 6/6/0 |
| 설정 | setting 33/33/5 |
| 제외 영역 | team 1/1/1, cloud-patch 2/2/2 |

## 만든 방법

`/Applications`는 읽기만 했고 GitKraken은 실행하지 않았다. 원본은 APFS 복제본으로 떠서 풀었다.

```sh
mkdir -p $TMPDIR/re/gk-copy
/bin/cp -c /Applications/GitKraken.app/Contents/Resources/app.asar $TMPDIR/re/gk-copy/app.asar
npx -y @electron/asar extract $TMPDIR/re/gk-copy/app.asar $TMPDIR/re/gitkraken
rg -uu -o '.{0,200}popup\w+MenuSaga.{0,200}' $TMPDIR/re/gitkraken/src/render/static/entryPoints/main/render.bundle.js | head
```

1. `src/strings/en-us.json`을 `key<TAB>value` 형태로 평탄화했다. 키는 5774개다.
2. renderer 번들(`render.bundle.js`)을 webpack 모듈 헤더(`,NNNNN(a,b,c){`) 기준으로 나눴다.
3. 컨텍스트 메뉴 디스패처인 모듈 91174의 `popupXxxMenu` saga를 따라가며, 메뉴마다 담당 모듈을 매핑했다. 예를 들어 Node는 80071, Ref는 45051, Tag는 8482, Stash는 81419, Worktree는 79855, File은 37876, RefDnD는 77619다.
4. 각 모듈에서 `telemetryId`와 `label:T("Key")`를 추출했다. 공용 helper 라이브러리인 모듈 3581의 `getXxxItems`를 쓰는 경우도 따라갔다.
5. 생성기 스크립트로 spec의 키를 영어 label로 바꾸고, 키가 인용한 모듈(또는 helper 모듈 3581, 45051, 56633, 91174)에 실제로 있는지 검사했다. 없으면 `inferred`로 낮췄다. 최종 실행 결과는 "no problems"였다.
6. `awk -F'\t' 'NF!=6' gitkraken-actions.tsv`는 아무것도 출력하지 않는다.

evidence 표기 규칙은 다음과 같다.

- `render.bundle.js#m80071 "Key"`: 그 모듈 안에 키가 직접 있다.
- `#m80071 via helper m3581 "Key"`: 메뉴 모듈이 helper 함수를 호출하고, 키는 helper 안에 있다.
- `src/strings/en-us.json "Key"`: 문자열만 확인했다. trigger는 UI 맥락에서 추정했으므로 `inferred`다.

## 확인하지 못한 것 (unknown)

- **local / remote / HEAD 구분**: 브랜치 메뉴는 local, remote, HEAD가 모두 같은 빌더(45051 `getRefGroupItems`)를 쓴다. 항목별 조건 분기(`activeRef`, `type===remote` 등)는 다 읽지 않았다. 그래서 local-branch에는 빌더가 낼 수 있는 항목을 모두 적었고, head-branch와 remote-branch 행 상당수는 `inferred`다.
- **Bitbucket Cloud 전용 PR 액션**: 별도로 확인하지 못했다. PR 문자열은 `{0}`(서비스 이름) 자리로 일반화돼 있다. 서비스별로 버튼을 숨기는 조건은 확인하지 않았다.
- **패널 액션의 정확한 위치와 조건**: Jira 패널(상태 전이, 댓글, 담당자 지정)과 PR 뷰, PR 생성 패널의 액션은 문자열로만 확인했다. 컴포넌트 안의 위치와 노출 조건은 unknown이다.
- **드래그 앤 드롭**: 확인한 메뉴는 ref를 다른 ref에 놓을 때 뜨는 메뉴 하나뿐이다. 탭 순서 변경과 인터랙티브 리베이스 단계 재정렬은 `inferred`다. 파일을 드래그해 stage하는 기능, 커밋을 드래그하는 기능은 찾지 못했으므로 unknown이며, 없다는 뜻은 아니다.
- **Squash merge 설정**: `GeneralPreferences-Squash` 설정이 드래그 앤 드롭이나 메뉴의 Merge 동작을 squash로 바꾼다. 다만 별도 메뉴 label은 없다. `CommitMessage-SquashMerge`는 커밋 메시지 템플릿으로만 쓰인다.
- **번들에 없는 문자열**: `CommitAndSquashMergeButtonLabel`, `FileViewPanel-SaveChanges`, `OpenRepo-FavoritesSubtext`는 strings 파일에는 있지만 번들에서 참조되지 않는다. 죽은 문자열로 보고 제외했다.
- **설정 키 이름**: 설정 행의 key는 화면 label 키다. config 파일에 저장되는 실제 키 이름(예: `commitTemplate`)은 수집하지 않았다.
- **메뉴바 항목**: 메뉴바(`.menuStrings`, 135개)는 이번 수집 대상(우클릭, 드래그, 툴바, 패널)이 아니어서 행으로 넣지 않았다.

## inferred 재확인 (2026-12-03)

leanrea `SKILL.md` 전문(`.claude/skills/leanrea/`)의 Electron 경로로 `inferred` 118행을 다시 봤다. 아래 명령은 행마다 키가 renderer 코드 어디에서 쓰이는지 byte offset과 모듈, helper 함수까지 찍는다.

```sh
node docs/parity/tools/recheck.mjs $TMPDIR/re/gitkraken docs/parity/gitkraken-actions.tsv
```

115행은 키가 renderer 코드에서 쓰인다. 브랜치 메뉴 행은 helper 3581의 함수(`getPull`, `getPush`, `getRenameBranch`, `getDeleteBranch` 등)에 있고, 45051이 그 함수를 호출한다. 죽은 문자열은 없다. 그래도 `inferred`로 남겼다. 액션이 코드에 있다는 것만 확인했고, 어떤 브랜치 종류(local, HEAD, remote)에서 뜨는지 정하는 조건은 아직 추적하지 않았다. 나머지 3행은 다음과 같다. `ContextMenu-AliasRepo`는 evidence가 가리킨 모듈이 아니라 91174에서 쓰인다. 드래그 앤 드롭 2행은 문자열 키가 없다.

## 눈에 띈 점

- **WIP 노드 우클릭 메뉴**: 항목이 "Explain working changes (Preview)" 하나뿐이다(모듈 68486). stage, commit, stash는 모두 커밋 패널과 툴바에 있다.
- **hunk와 line 조작 위치**: hunk 단위 stage/unstage/discard는 diff 헤더 버튼이다. line 단위 액션만 Monaco 우클릭 메뉴(`contextMenuGroupId`)에 있다.
- **커밋 요약 길이**: 설정이 아니라 하드코딩된 상수 `commitMessageSoftLimit=72`다.
- **"Open Jira to this commit"**: Jira Cloud 연동이 아니라 Git Integration for Jira 앱을 거치는 링크다.
- **worktree 메뉴 구성**: Lock/Unlock과 Prune이 있다. "Remove worktree and delete branch (local && remote)"처럼 삭제 범위가 다른 변형이 3가지다.
