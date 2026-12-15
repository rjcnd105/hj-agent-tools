# Build and stage dependencies and require the actual Node and native inbox cases.
inbox:
    JUST_BIN="{{just_executable()}}" node scripts/verify-inbox.mjs

# Check a question, two answer versions, and two lease holders per version.
delivery-model:
    #!/usr/bin/env bash
    set -euo pipefail
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    if [[ -z "${TLA2TOOLS:-}" ]]; then
      TLA2TOOLS="$work/tla2tools.jar"
      curl -fsSL --max-time 90 https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar -o "$TLA2TOOLS"
      echo "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88  $TLA2TOOLS" | shasum -a 256 -c -
    fi
    java -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC -workers 1 -metadir "$work/states" -config tests/models/Inbox.cfg tests/models/Inbox.tla

# Check the toolbar's actual git arguments, then click it in a fresh macOS demo.
pull-diverged mode="desktop":
    #!/usr/bin/env bash
    set -euo pipefail
    mode={{quote(mode)}}
    case "$mode" in desktop|matrix) ;; *) echo "Expected desktop or matrix" >&2; exit 2 ;; esac
    cd crates/hj-desk
    out=$(mktemp -d "${VERIFY_OUT:-${TMPDIR:-/tmp}}/pull-diverged.XXXXXX")
    export HJ_DESK_PULL_OUT="$(cd "$out" && pwd)"
    echo "Evidence: $HJ_DESK_PULL_OUT"
    export HJ_DESK_PULL_EVIDENCE="$HJ_DESK_PULL_OUT/matrix.json"
    cargo test --offline --locked -p hj-desk divergent_pull_reveals_the_branch_without_merging
    test -s "$HJ_DESK_PULL_EVIDENCE"
    if [[ "$mode" == matrix ]]; then exit 0; fi
    cd e2e
    npm ci --no-audit --no-fund
    sh bundle.sh
    mkdir -p .e2e
    report=$(mktemp -d .e2e/pull-diverged.XXXXXX)
    TMPDIR=$(mktemp -d)
    export TMPDIR
    trap 'mv "$report" "$HJ_DESK_PULL_OUT/e2e"; rm -rf -- "$TMPDIR"' EXIT
    E2E_TELEMETRY_DISABLED=1 node_modules/.bin/e2e run tests/pull-diverged.e2e.ts --output "$report" --trace on
    test -s "$HJ_DESK_PULL_OUT/diverged.ax.txt"
    test -s "$HJ_DESK_PULL_OUT/shop-main.ax.txt"
