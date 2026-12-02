#!/usr/bin/env bash
# hj-desk performance budget: at least 5x less memory and CPU than GitKraken, and 5x faster.
# Builds a release bundle, generates a large Git fixture, measures hj-desk headless with
# agent-desktop, prints one table, and exits 1 when a number is over its budget.
#
#   crates/hj-desk/scripts/perf-budget.sh              # or: just hj-desk-perf
#   crates/hj-desk/scripts/perf-budget.sh --self-test  # no build, no launch: guards and sample checks
#   crates/hj-desk/scripts/perf-budget.sh --idle-only  # demo only; disable forced redraws while occluded
#
# Environment:
#   HJ_DESK_PERF_DIR   work folder for the fixture and results (default: $TMPDIR/hj-desk-perf); it must be
#                      new, empty, or one this script made earlier (it holds .hj-desk-perf-owner)
#   HJ_DESK_PERF_APP   reuse this HjDesk.app instead of building (must sit outside temp folders,
#                      where Launch Services does not resolve bundle ids)
#   HJ_DESK_PERF_REDRAW=1  leave forced redraws on in --idle-only for comparison
#   REPS (3) IDLE_SECONDS (60) SETTLE_SECONDS (10) COMMITS (50000) BRANCHES (200) WORKTREES (20)
#
# hj-desk runs only with --demo or with a throwaway config and state in the work folder.
# Only a fresh instance of bundle id dev.hj.desk.perf is launched, measured (with every process
# under it) and closed. Every app this script launches gets E2E_DESKTOP_LAUNCH=1, so it never takes the user's focus.
# Outside --idle-only, the harness redraws an occluded window every 100 ms so its AX tree stays readable.
set -euo pipefail

# Budgets: the GitKraken number measured passively on 2026-12-03 (its 9 processes, running as the
# user left it), divided by 5. hj-desk is measured over the same scope: the app and every process under it. An empty budget has no GitKraken number yet: reported, never failed.
BUDGET_FOOTPRINT_MIB=350   # GitKraken physical footprint, sum of 9 processes: 1752 MiB / 5 (2026-12-03)
BUDGET_IDLE_CPU_S=0.25     # GitKraken idle CPU: 1.27 CPU-seconds per 60 s / 5 (2026-12-03)
BUDGET_LAUNCH_MS=          # GitKraken cold start needs a relaunch in a measurement window (gap)
BUDGET_REFRESH_MS=         # GitKraken commit-to-graph refresh needs a repo open in it (gap)
BUDGET_GRAPH_FIRST_MS=     # GitKraken open-large-repo time needs the fixture opened in it (gap)

crate=$(cd "$(dirname "$0")/.." && pwd)
reps=${REPS:-3}
idle=${IDLE_SECONDS:-60}
settle=${SETTLE_SECONDS:-10}
idle_only=0
[ "${1:-}" != --idle-only ] || idle_only=1
commits=${COMMITS:-50000}
branches=${BRANCHES:-200}
trees=${WORKTREES:-20}
perf_bid=dev.hj.desk.perf   # the only bundle id this script launches or signals
marker=.hj-desk-perf-owner  # proves a work folder was created by this script

now() { perl -MTime::HiRes=time -e 'printf "%.3f\n", time'; }
load1() { uptime | sed 's/.*load averages*: *//; s/[, ].*//'; }
ms_since() { perl -e "printf '%d', ($(now) - $1) * 1000"; }
ps_cpu() { ps -o time= -p "$1" 2>/dev/null | awk -F'[:.]' 'NF == 4 {print $1*3600 + $2*60 + $3 + $4/100} NF == 3 {print $1*60 + $2 + $3/100}'; }
cpu_s() { ps_cpu "$1"; }
record() { printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$(load1)" >> "$results"; }

# claim_work <dir>: use <dir> only if it is new, empty, or carries this script's marker, so a
# caller-chosen HJ_DESK_PERF_DIR never has unowned data truncated or deleted. Prints the path.
claim_work() {
    local dir=$1
    if [ -e "$dir" ] && [ ! -f "$dir/$marker" ] && [ -n "$(ls -A "$dir" 2>/dev/null || echo unreadable)" ]; then
        echo "perf-budget: $dir has files this script did not create (no $marker); choose a new HJ_DESK_PERF_DIR" >&2
        return 2
    fi
    mkdir -p "$dir" && dir=$(cd "$dir" && pwd -P) && : > "$dir/$marker" && echo "$dir"
}

# tree_pids <pid>: the pid and all its live descendants, the same scope as the GitKraken
# baseline (its main process and every helper under it).
tree_pids() {
    ps -axo pid=,ppid= | awk -v r="$1" '{par[$1] = $2; ids[NR] = $1}
        END { if (!(r in par)) exit; t[r] = 1
              do { c = 0; for (i in ids) { x = ids[i]; if (!(x in t) && (par[x] in t)) { t[x] = 1; c = 1 } } } while (c)
              for (x in t) print x }'
}
# A live process whose CPU time cannot be read is listed as NA, which voids the sample.
tree_cpu() {
    local p c
    for p in $(tree_pids "$1"); do
        c=$(cpu_s "$p")
        if [ -n "$c" ]; then echo "$p $c"; elif kill -0 "$p" 2>/dev/null; then echo "$p NA"; fi
    done
}

# --- Ownership of the launched app ----------------------------------------------------------
# pid is signalled only while it still has the executable and start time read right after launch.
pid= owned_id=
# proc_id <pid>: "<start time>|<executable>", or nothing once the pid is gone.
proc_id() {
    local start comm
    start=$(LC_ALL=C ps -o lstart= -p "$1" 2>/dev/null) && comm=$(ps -o comm= -p "$1" 2>/dev/null) && echo "$start|$comm"
}
# adopt <pid>: takes cleanup ownership of a freshly launched pid only once it runs $exe; any
# other process, even one under the same bundle id, is reported and never signalled.
adopt() {
    local id
    id=$(proc_id "$1")
    if [ -z "$id" ] || [ "${id#*|}" != "$exe" ]; then
        echo "perf-budget: pid $1 runs ${id#*|}, not $exe; left running, not signalled" >&2
        return 1
    fi
    pid=$1 owned_id=$id
}
owns() { [ -n "$pid" ] && [ -n "$owned_id" ] && [ "$(proc_id "$pid")" = "$owned_id" ]; }
close_app() {
    [ -n "$pid" ] || return 0
    if ! owns; then
        echo "perf-budget: pid $pid is no longer the instance this script launched; not signalling it" >&2
        pid= owned_id=; return 0
    fi
    kill -TERM "$pid" 2>/dev/null || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do owns || { pid= owned_id=; return 0; }; sleep 1; done
    if owns; then kill -KILL "$pid" 2>/dev/null || true; fi
    pid= owned_id=
}

# measure_idle <mode>: CPU-seconds of the process tree over $idle seconds after $settle seconds,
# then the tree's physical footprint. A sample that cannot be read is recorded as NA, which the
# table reports as INVALID and fails: a missing number never passes.
measure_idle() {
    local mode=$1 c0 c1 cpu fp p b
    sleep "$settle"
    c0=$(tree_cpu "$pid")
    sleep "$idle"
    c1=$(tree_cpu "$pid")
    # Processes alive at both reads count their delta, newer ones all their time; children that
    # started and ended between the reads (git, hc) are missed, as in the GitKraken baseline.
    cpu=$(awk -v r="$pid" -v s="$idle" '$2 == "NA" {bad = 1} NR == FNR {a[$1] = $2; next} {d += $2 - ($1 in a ? a[$1] : 0); if ($1 == r && r in a) ok = 1}
        END {if (ok && !bad) printf "%.3f", d * 60 / s; else print "NA"}' <(printf '%s\n' "$c0") <(printf '%s\n' "$c1"))
    record idle_cpu_s "$mode" "$cpu"
    fp=0
    for p in $(tree_pids "$pid"); do
        b=$(footprint -f bytes --noCategories -p "$p" 2>/dev/null | awk '/Footprint:/ {for (i = 1; i <= NF; i++) if ($i == "Footprint:") print $(i + 1)}' || true)
        if [[ "$b" =~ ^[0-9]+$ ]] && [ "$b" -gt 0 ]; then fp=$((fp + b))
        elif [ "$p" = "$pid" ] || kill -0 "$p" 2>/dev/null; then fp=NA; break   # a child that just exited is skipped
        fi
    done
    [ "$fp" = NA ] || [ "$fp" -gt 0 ] || fp=NA
    record footprint_mib "$mode" "$([ "$fp" = NA ] && echo NA || echo $((fp / 1048576)))"
}

# --- Table --------------------------------------------------------------------------------
budget_for() {
    case $1 in
        footprint_mib) echo "$BUDGET_FOOTPRINT_MIB" ;;
        idle_cpu_s) echo "$BUDGET_IDLE_CPU_S" ;;
        launch_ms) echo "$BUDGET_LAUNCH_MS" ;;
        refresh_ms) echo "$BUDGET_REFRESH_MS" ;;
        graph_first_ms) echo "$BUDGET_GRAPH_FIRST_MS" ;;
    esac
}
# report: prints the table from $results; sets fail=1 on FAIL, INVALID or no data.
report() {
    local key metric mode values loads n na median budget result
    local keys=(footprint_mib:demo idle_cpu_s:demo)
    if [ "$idle_only" = 0 ]; then
        keys+=(footprint_mib:fixture idle_cpu_s:fixture launch_ms:demo launch_ms:fixture graph_first_ms:fixture refresh_ms:fixture)
    fi
    fail=0
    printf '%-15s %-8s %10s %19s %3s %8s %-7s %s\n' metric mode median min-max n budget result load1
    for key in "${keys[@]}"; do
        metric=${key%%:*} mode=${key#*:}
        values=$(awk -F'\t' -v m="$metric" -v d="$mode" '$1 == m && $2 == d && $3 != "NA" {print $3}' "$results" | sort -g)
        na=$(awk -F'\t' -v m="$metric" -v d="$mode" '$1 == m && $2 == d && $3 == "NA"' "$results" | grep -c . || true)
        loads=$(awk -F'\t' -v m="$metric" -v d="$mode" '$1 == m && $2 == d {print $4}' "$results" | sort -g)
        n=$(grep -c . <<<"$values" || true)
        if [ "$n" -eq 0 ]; then
            printf '%-15s %-8s %10s %19s %3s %8s %-7s %s\n' "$metric" "$mode" - - 0 - "$([ "$na" -gt 0 ] && echo INVALID || echo NODATA)" "$na unreadable sample(s)"
            fail=1; continue
        fi
        median=$(awk -v n="$n" 'NR == int((n + 1) / 2) {a = $1} NR == int(n / 2) + 1 {b = $1} END {print (n % 2) ? a : (a + b) / 2}' <<<"$values")
        budget=$(budget_for "$metric")
        if [ "$na" -gt 0 ]; then result=INVALID; fail=1
        elif [ -z "$budget" ]; then result=gap
        elif awk -v m="$median" -v b="$budget" 'BEGIN {exit !(m <= b)}'; then result=pass
        else result=FAIL; fail=1
        fi
        printf '%-15s %-8s %10s %19s %3s %8s %-7s %s\n' "$metric" "$mode" "$median" "$(head -1 <<<"$values")-$(tail -1 <<<"$values")" "$n" "${budget:--}" "$result" "$(head -1 <<<"$loads")-$(tail -1 <<<"$loads")"
    done
    if [ "$idle_only" = 0 ]; then
        printf '%-15s %-8s %10s %19s %3s %8s %-7s %s\n' graph_scroll fixture n/a - 0 - gap "no headless scroll: the list has no AXScroll action"
    fi
}

# Follow the demo producer's atomically written version + generation stamp.
# Snapshots in a legacy root or in an unreferenced generation are not ready.
demo_snapshot_ready() {
    local root=$1 version generation file
    [ -f "$root/.hj-desk-demo" ] || return 1
    { IFS= read -r version && IFS= read -r generation; } < "$root/.hj-desk-demo" || return 1
    [[ "$version" =~ ^[1-9][0-9]*$ && "$generation" =~ ^hj-desk-demo-[a-zA-Z0-9]+$ ]] || return 1
    [ ! -L "$root/$generation" ] || return 1
    for file in "$root/$generation/snapshot/"*.json; do
        [ ! -f "$file" ] || return 0
    done
    return 1
}

# --- Self-test: no build, no launch -------------------------------------------------------
# perf-budget.sh --self-test checks that unowned folders survive, that an unreadable sample
# fails instead of passing, and that a process the script does not own is never signalled.
self_test() {
    local t bad=0 dummy
    t=$(mktemp -d "${TMPDIR:-/tmp}/perf-budget-test.XXXXXX")
    check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; bad=1; fi; }
    settle=0 idle=1 results="$t/results.tsv"

    mkdir -p "$t/foreign/fixture" "$t/foreign/state-1"; echo keep > "$t/foreign/fixture/f"; echo keep > "$t/foreign/state-1/f"
    check "unowned work folder is refused" '! claim_work "$t/foreign" >/dev/null 2>&1'
    check "its fixture/ and state-1/ are untouched" '[ "$(cat "$t/foreign/fixture/f" "$t/foreign/state-1/f")" = "keep
keep" ] && [ ! -e "$t/foreign/$marker" ]'
    check "a new work folder is claimed" '[ "$(claim_work "$t/new")" = "$(cd "$t" && pwd -P)/new" ] && [ -f "$t/new/$marker" ]'
    check "a claimed folder is reused" 'echo x > "$t/new/results.tsv" && claim_work "$t/new" >/dev/null'

    mkdir -p "$t/demo"
    check "an unseeded demo is not ready" '! demo_snapshot_ready "$t/demo"'
    mkdir -p "$t/demo/snapshot" "$t/demo/hj-desk-demo-OLD/snapshot"
    touch "$t/demo/snapshot/Shop.json" "$t/demo/hj-desk-demo-OLD/snapshot/Shop.json" "$t/demo/.hj-desk-demo"
    check "legacy demo Snapshots do not count" '! demo_snapshot_ready "$t/demo"'
    printf '0\nhj-desk-demo-OLD\n' > "$t/demo/.hj-desk-demo"
    check "a pre-versioned generation does not count" '! demo_snapshot_ready "$t/demo"'
    printf '1\nhj-desk-demo-NEW\n' > "$t/demo/.hj-desk-demo"
    mkdir -p "$t/demo/hj-desk-demo-NEW/snapshot"
    touch "$t/demo/hj-desk-demo-NEW/snapshot/.pending"
    check "an old generation and an unpublished Snapshot do not count" '! demo_snapshot_ready "$t/demo"'
    mv "$t/demo/hj-desk-demo-NEW/snapshot/.pending" "$t/demo/hj-desk-demo-NEW/snapshot/Shop.json"
    check "the current generation is ready when its Snapshot is published" 'demo_snapshot_ready "$t/demo"'

    sleep 30 & pid=$! dummy=$!
    : > "$results"
    footprint() { return 1; }
    measure_idle demo
    unset -f footprint
    check "footprint failure is recorded as NA, not 0" 'grep -q "^footprint_mib	demo	NA	" "$results"'
    report > "$t/table"
    check "an NA sample makes the table INVALID and fail" 'grep -q "^footprint_mib *demo .*INVALID" "$t/table" && [ "$fail" = 1 ]'

    : > "$results"
    footprint() { echo "x: Footprint: 52428800 B"; }
    measure_idle demo
    unset -f footprint
    report > "$t/table"
    check "a readable sample passes" 'grep -q "^footprint_mib	demo	50	" "$results" && grep -q "^footprint_mib *demo .*pass" "$t/table"'

    : > "$results"
    sleep 0.3 & pid=$!
    settle=0 idle=1 measure_idle demo
    check "an app that exits mid-sample gives NA CPU" 'grep -q "^idle_cpu_s	demo	NA	" "$results"'

    : > "$results"
    bash -c 'sleep 30 & wait' & pid=$! parent=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do child=$(pgrep -P "$parent" || true); [ -z "$child" ] || break; sleep 0.1; done
    cpu_s() { [ "$1" = "$child" ] || ps_cpu "$1"; }
    footprint() { echo "x: Footprint: 52428800 B"; }
    measure_idle demo
    cpu_s() { ps_cpu "$1"; }
    unset -f footprint
    check "a live child with unreadable CPU gives NA, not a smaller number" '[ -n "$child" ] && grep -q "^idle_cpu_s	demo	NA	" "$results"'
    kill "$child" "$parent" 2>/dev/null || true

    pid= owned_id=
    sleep 30 & other=$!
    exe=/not/the/app
    check "a launched pid running another executable is not adopted" '! adopt "$other" 2>/dev/null && [ -z "$pid" ]'
    close_app
    check "so the exit cleanup leaves it running" 'kill -0 "$other" 2>/dev/null'
    exe=$(ps -o comm= -p "$other")
    check "the expected executable is adopted" 'adopt "$other" && [ "$pid" = "$other" ]'
    close_app
    check "and closed" '! kill -0 "$other" 2>/dev/null'

    pid=$dummy owned_id="Thu Jan  1 00:00:00 1970|/not/the/app"
    close_app 2>/dev/null
    check "a pid whose identity changed is not signalled" 'kill -0 "$dummy" 2>/dev/null'
    pid=$dummy owned_id=$(proc_id "$dummy")
    close_app
    check "the owned pid is closed" '! kill -0 "$dummy" 2>/dev/null'
    wait 2>/dev/null || true

    rm -rf "$t"
    return "$bad"
}
if [ "${1:-}" = --self-test ]; then self_test; exit; fi

# --- Work folder --------------------------------------------------------------------------
ad=$(command -v agent-desktop || true)
[ -n "$ad" ] || { echo "perf-budget: agent-desktop not found on PATH" >&2; exit 2; }
work=$(claim_work "${HJ_DESK_PERF_DIR:-${TMPDIR:-/tmp}/hj-desk-perf}") || exit 2
results="$work/results.tsv"
: > "$results"

# --- Bundle -------------------------------------------------------------------------------
if [ -n "${HJ_DESK_PERF_APP:-}" ]; then
    app=$HJ_DESK_PERF_APP
else
    # Its own path and bundle id, so the installed app, the shared e2e bundle and QA copies are untouched.
    app="$crate/target/perf/HjDeskPerf.app"
    command -v cargo >/dev/null || PATH="$HOME/.cargo/bin:$PATH"
    PROFILE=release sh "$crate/bundle.sh" "$app" "$perf_bid" >/dev/null ||
        { echo "perf-budget: build failed; set HJ_DESK_PERF_APP to reuse a bundle" >&2; exit 2; }
fi
app=$(cd "$app" && pwd -P)
bid=$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")
[ "$bid" = "$perf_bid" ] || { echo "perf-budget: $app has bundle id $bid; only $perf_bid is launched" >&2; exit 2; }
exe="$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw "$app/Contents/Info.plist")"

# --- Fixture: one repository, $commits commits on main, $branches branches, $trees worktrees ---
# Everything below lives in the claimed work folder, so deleting it removes only this script's data.
generate_fixture() {
fixture="$work/fixture"
stamp="$commits-$branches-$trees"
if [ "$(cat "$fixture/.perf-fixture" 2>/dev/null)" != "$stamp" ]; then
    echo "perf-budget: generating fixture ($stamp) in $fixture" >&2
    rm -rf "$fixture"
    mkdir -p "$fixture"
    (
        export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
        git -C "$fixture" init -q -b main repo
        awk -v n="$commits" -v b="$branches" -v t="$trees" 'BEGIN {
          for (i = 1; i <= n; i++) {
            printf "commit refs/heads/main\nmark :%d\n", i
            printf "author Perf %d <perf%d@example.invalid> %d +0000\n", i % 7, i % 7, 1700000000 + i * 600
            printf "committer Perf %d <perf%d@example.invalid> %d +0000\n", i % 7, i % 7, 1700000000 + i * 600
            msg = sprintf("c%05d change file %d", i, i % 64); printf "data %d\n%s\n", length(msg), msg
            if (i > 1) printf "from :%d\n", i - 1
            body = sprintf("line %d\n", i); printf "M 100644 inline src/f%02d.txt\ndata %d\n%s\n", i % 64, length(body), body
          }
          m = n
          for (k = 1; k <= b; k++) {
            base = int(n * k / (b + 1)); name = sprintf("feature/perf-%03d", k)
            if (k > t) { printf "reset refs/heads/%s\nfrom :%d\n\n", name, base; continue }
            for (j = 1; j <= 3; j++) {
              m++; ts = 1700000000 + base * 600 + j
              printf "commit refs/heads/%s\nmark :%d\n", name, m
              printf "author Perf 9 <perf9@example.invalid> %d +0000\ncommitter Perf 9 <perf9@example.invalid> %d +0000\n", ts, ts
              msg = sprintf("%s work %d", name, j); printf "data %d\n%s\n", length(msg), msg
              printf "from :%d\n", (j == 1) ? base : m - 1
              body = sprintf("%s %d\n", name, j); printf "M 100644 inline work/%03d.txt\ndata %d\n%s\n", k, length(body), body
            }
          }
        }' | git -C "$fixture/repo" fast-import --quiet
        git -C "$fixture/repo" checkout -q main
        for k in $(seq 1 "$trees"); do
            git -C "$fixture/repo" worktree add -q "$fixture/trees/perf-$(printf %03d "$k")" "$(printf feature/perf-%03d "$k")"
        done
        # The refresh probe commits here; its commits head the graph.
        git -C "$fixture/repo" branch -q perf-refresh main
        git -C "$fixture/repo" worktree add -q "$fixture/trees/perf-refresh" perf-refresh
        git -C "$fixture/repo" branch -q --set-upstream-to=main perf-refresh
    )
    echo "$stamp" > "$fixture/.perf-fixture"
fi
probe="$fixture/trees/perf-refresh"
cat > "$work/config.json" <<JSON
{"desks":[{"name":"perf","repos":["big"]}],"repos":[{"id":"big","path":"$fixture/repo"}]}
JSON
}
if [ "$idle_only" = 0 ]; then generate_fixture; fi

# --- Launch -------------------------------------------------------------------------------
trap close_app EXIT INT TERM

# launch <ready text> <args...>: starts a fresh instance and waits for its AX text,
# or for the demo Snapshot on disk when ready text is empty. Sets $pid, $owned_id and $launched_ms.
launch() {
    local ready=$1 t0 out p deadline
    shift
    # Never measure or signal an instance someone else started.
    if [ -n "$(lsappinfo find bundleid="$bid")" ] || ps -axo comm= | grep -qxF "$exe"; then
        echo "perf-budget: $bid is already running; quit it first" >&2; exit 2
    fi
    t0=$(now)
    out=$("$ad" launch "$bid" --no-attach --timeout 120000 --env E2E_DESKTOP_LAUNCH=1 "$@" 2>/dev/null)
    p=$(jq -r '.data.pid // empty' <<<"$out")
    [ -n "$p" ] || { echo "perf-budget: launch failed: $(jq -c '.error' <<<"$out")" >&2; exit 2; }
    # --no-attach means this pid is a process the call just started; it is ours once it runs $exe.
    adopt "$p" || exit 2
    if [ -n "$ready" ]; then
        wait_text "$ready" 120000 >/dev/null || { echo "perf-budget: '$ready' never appeared" >&2; exit 2; }
    else
        # An occluded window without forced redraws may not publish a new AX tree.
        # Use its fresh Snapshot, atomically published after the first refresh, for both idle modes.
        deadline=$((SECONDS + 120))
        until demo_snapshot_ready "$demo_state"; do
            if ! owns || [ "$SECONDS" -ge "$deadline" ]; then
                echo "perf-budget: demo Snapshot was not published in $demo_state" >&2
                exit 2
            fi
            sleep 1
        done
    fi
    launched_ms=$(ms_since "$t0")
}
wait_text() { "$ad" wait --text "$1" --app "$bid" --timeout "$2" 2>/dev/null | jq -e '.ok' >/dev/null; }

for rep in $(seq 1 "$reps"); do
    echo "perf-budget: rep $rep/$reps demo" >&2
    demo_state=$(mktemp -d "${TMPDIR:-/tmp}/hj-desk-perf-demo.XXXXXX")
    ready='Repository shop'
    redraw=0
    if [ "$idle_only" = 1 ]; then
        ready=''
        [ "${HJ_DESK_PERF_REDRAW:-0}" = 1 ] || redraw=1
    fi
    launch "$ready" --arg=--demo --env "HJ_DESK_STATE=$demo_state" --env "HJ_DESK_NO_OCCLUDED_REDRAW=$redraw"
    record launch_ms demo "$launched_ms"
    measure_idle demo
    close_app
    # Launch Services can report the pid after our process has exited.
    for _ in $(seq 1 30); do
        [ -z "$(lsappinfo find bundleid="$bid")" ] && break
        sleep 1
    done
    [ "$idle_only" = 0 ] || continue

    echo "perf-budget: rep $rep/$reps fixture" >&2
    state="$work/state-$rep"
    rm -rf "$state" && mkdir -p "$state"   # cold: no snapshot cache
    t0=$(now)
    launch "big, main," --env "HJ_DESK_CONFIG=$work/config.json" --env "HJ_DESK_STATE=$state"
    record launch_ms fixture "$launched_ms"
    top=$(git -C "$probe" log -1 --format=%s)
    if wait_text "$top" 120000; then record graph_first_ms fixture "$(ms_since "$t0")"; else record graph_first_ms fixture 120000; fi
    measure_idle fixture
    for n in 1 2 3; do
        subject="perf probe $rep.$n $$"
        GIT_CONFIG_GLOBAL=/dev/null git -C "$probe" -c user.name=Perf -c user.email=perf@example.invalid commit -q --allow-empty -m "$subject"
        t0=$(now)
        # A probe that never shows counts as the 30 s timeout, so a stall raises the median.
        if wait_text "$subject" 30000; then record refresh_ms fixture "$(ms_since "$t0")"; else record refresh_ms fixture 30000; fi
    done
    close_app
done

report
echo "raw: $results"
exit "$fail"
