# Build and stage dependencies and require the actual Node and native inbox cases.
inbox:
    JUST_BIN="{{just_executable()}}" node scripts/verify-inbox.mjs

# Check the toolbar's actual git arguments, then click it in a fresh macOS demo.
pull-diverged:
    #!/usr/bin/env bash
    set -euo pipefail
    cd crates/hj-desk
    out=$(mktemp -d "${VERIFY_OUT:-${TMPDIR:-/tmp}}/pull-diverged.XXXXXX")
    export HJ_DESK_PULL_OUT="$(cd "$out" && pwd)"
    echo "Evidence: $HJ_DESK_PULL_OUT"
    export HJ_DESK_PULL_EVIDENCE="$HJ_DESK_PULL_OUT/matrix.json"
    cargo test --offline --locked -p hj-desk divergent_pull_reveals_the_branch_without_merging
    test -s "$HJ_DESK_PULL_EVIDENCE"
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
