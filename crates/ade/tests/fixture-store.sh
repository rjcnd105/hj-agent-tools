#!/bin/sh
# Build a disposable, real ADE store for Herdr QA. Run with `sh fixture-store.sh`.
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo 'usage: ADE_BIN=/path/to/ade sh fixture-store.sh STORE [ENDED_FILLER_COUNT=104 | --history-only]' >&2
  exit 2
fi
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
store=$1
count=${2:-104}
case $count in --history-only) ;; *[!0-9]*|'') echo 'filler count must be a nonnegative integer' >&2; exit 2 ;; esac
ade=${ADE_BIN:-ade}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

history_fixture() {
  report="$tmp/history.ade.md"
  printf '%s\n' '# 결제 재시도는 한 번만 한다' '> 지연을 줄이면서 부하를 더 늘리지 않는 방법을 골랐다.' 'status: info' 'ask: none' 'risk: none' 'gaps: none' '' '## 재시도는 한 번으로 제한했다' '재시도 한 번으로 응답을 받았다. !480ms가 걸렸다.' '' '## 결과는 같은 키로 대조했다' '멱등 키는 헤더에 넣었다.' > "$report"
  id=$("$ade" --store "$store" publish "$report" --model fixture)
  choice=$("$ade" --store "$store" log choice "$id" --what '재시도 횟수' --pick '한 번' --over '세 번: 장애가 길어지면 부하가 커진다' --over '안 함: 순간 지연에도 응답을 잃는다' --why '한 번이면 순간 지연 뒤에 응답을 받을 수 있다' --under '재시도는 한 번으로 제한했다')
  "$ade" --store "$store" log choice "$id" --what '멱등 키 위치' --pick '요청 헤더' --over '요청 본문: 기존 요청 형식이 달라진다' --why '요청 형식은 그대로 둔다' --under '결과는 같은 키로 대조했다' >/dev/null
  "$ade" --store "$store" log qa "$id" --question '왜 같은 키를 다시 보내?' --under '결과는 같은 키로 대조했다' --answer - >/dev/null <<'EOF'
**중복 결제를 막는다.**

같은 키를 보내면 서버는 새로 결제하지 않고 첫 요청의 결과를 돌려준다.
EOF
  hidden=$("$ade" --store "$store" log choice "$id" --what '기록할 위치' --pick '보고서' --over '채팅: 나중에 찾기 어렵다' --why '결과 옆에 둔다')
  "$ade" --store "$store" log hide "$hidden" >/dev/null
  thread=$("$ade" --store "$store" comment add "$id" --entry "$choice" --prompt '왜')
  "$ade" --store "$store" comment reply "$thread" --resolve --body '응답이 늦은 상황에서 재시도를 거듭하면 서버에 같은 요청이 쌓입니다.' >/dev/null
  printf '%s\n' '' '## 다음 점검에서는 다시 걸리는 시간을 잰다' '별도 환경에서 지연을 재현한다.' >> "$report"
  "$ade" --store "$store" publish "$report" >/dev/null
  printf '%s\n' "$id"
}

if [ "$count" = --history-only ]; then
  unset HC_TERMINAL_ID
  id=$(history_fixture)
  "$ade" --store "$store" view "$id" --json
  exit 0
fi

# Preserve a real Live author for one optional artifact. The corpus and filler reports
# are deliberately published without a terminal association.
if [ "${ADE_FIXTURE_LIVE:-0}" = 1 ]; then
  : "${HC_TERMINAL_ID:?ADE_FIXTURE_LIVE requires a Herdr terminal}"
  cp "$here/fixtures/A-ade2.ade.md" "$tmp/live-demo.ade.md"
  "$ade" publish "$tmp/live-demo.ade.md" --store "$store" --model fixture >/dev/null
fi
unset HC_TERMINAL_ID
i=1
while [ "$i" -le "$count" ]; do
  id=$(printf 'ended-%04d' "$i")
  printf '# Fixture %s exercises Ended paging\n> A synthetic report for the artifact grid.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## The test report is independent\n::stats\nCase | !%s\n::\n' "$i" "$i" > "$tmp/$id.ade.md"
  "$ade" publish "$tmp/$id.ade.md" --store "$store" --model fixture >/dev/null
  i=$((i + 1))
done
for report in "$here"/fixtures/*.ade.md; do
  "$ade" publish "$report" --store "$store" --model fixture >/dev/null
done
history_fixture >/dev/null
printf '%s\n' "$store"
