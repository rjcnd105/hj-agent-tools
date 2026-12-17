set shell := ["bash", "-euo", "pipefail", "-c"]

plugin := "hj-agent-tools"
github := "rjcnd105/hj-agent-tools"
# Pi loads this checkout in place, so it never polls the remote for package updates.
pi_source := justfile_directory()
bin_dir := env("HOME") / ".local/bin"
# Agents with no plugin system that reads this repo. They get a symlink per skill.
link_dirs := env("HOME") / ".cursor/skills " + env("HOME") / ".gemini/skills " + env("HOME") / ".config/opencode/skills"

# Build the tools and register the plugin with every agent
install: build register link hj-team herdr-mods

# Pull the published plugin into every agent and rebuild the tools
update:
    jj git fetch
    jj new main@origin
    just build
    claude plugin marketplace update {{plugin}}
    claude plugin update {{plugin}}@{{plugin}}
    codex plugin marketplace upgrade {{plugin}}
    just link
    just hj-team
    just herdr-mods

# Pull upstream changes for one tool: just tool-pull simple-pr
tool-pull name:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{name}}" in
      simple-pr) url=https://github.com/rjcnd105/simple-cli-jira-pr-tool ;;
      *) echo "unknown tool: {{name}}" >&2; exit 2 ;;
    esac
    git checkout main
    git subtree pull --prefix="tools/{{name}}" --squash "$url" main
    jj status

build:
    cargo build --release --manifest-path tools/simple-pr/Cargo.toml
    mkdir -p "{{bin_dir}}"
    install -m 755 tools/simple-pr/target/release/simple-pr "{{bin_dir}}/simple-pr.tmp"
    mv -f "{{bin_dir}}/simple-pr.tmp" "{{bin_dir}}/simple-pr"
    cargo build --release --manifest-path crates/last30/Cargo.toml
    tmp="$(mktemp "{{bin_dir}}/.last30.XXXXXX")" && install -m 755 crates/last30/target/release/last30 "$tmp" && mv -f "$tmp" "{{bin_dir}}/last30"
    cargo build --release --manifest-path crates/ade/Cargo.toml
    tmp="$(mktemp "{{bin_dir}}/.ade.XXXXXX")" && install -m 755 crates/ade/target/release/ade "$tmp" && mv -f "$tmp" "{{bin_dir}}/ade"
    cargo build --release --manifest-path crates/mcp-lazy/Cargo.toml
    tmp="$(mktemp "{{bin_dir}}/.mcp-lazy.XXXXXX")" && install -m 755 crates/mcp-lazy/target/release/mcp-lazy "$tmp" && mv -f "$tmp" "{{bin_dir}}/mcp-lazy"
    cargo build --release --manifest-path crates/hj-guard/Cargo.toml
    tmp="$(mktemp "{{bin_dir}}/.hj-guard.XXXXXX")" && install -m 755 crates/hj-guard/target/release/hj-guard "$tmp" && mv -f "$tmp" "{{bin_dir}}/hj-guard"
    cargo build --release --manifest-path external/chrome-extensions/ego-recorder/Cargo.toml
    install -m 755 external/chrome-extensions/ego-recorder/target/release/ego-rec "{{bin_dir}}/ego-rec.tmp"
    mv -f "{{bin_dir}}/ego-rec.tmp" "{{bin_dir}}/ego-rec"
    "{{bin_dir}}/ego-rec" install
    cd external/chrome-extensions/ego-recorder/extension && bun install --frozen-lockfile && bun run build

# Build hj-desk in release and install it as ~/Applications/HjDesk.app, where Spotlight and Raycast find it
hj-desk:
    PROFILE=release sh crates/hj-desk/bundle.sh "$HOME/Applications/HjDesk.app" dev.hj.desk

# Measure hj-desk against its GitKraken-derived budget; fails when a number is over it
hj-desk-perf:
    crates/hj-desk/scripts/perf-budget.sh

# Exercise ego-recorder in the running ego lite against a local mock shop
e2e-ego-recorder:
    node external/chrome-extensions/ego-recorder/e2e/run.mjs

# Install the hj-team CLI (direct Rust Mach-O frontdoor + ultra-compact hj-teamd daemon + Node fallback)
hj-team:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p "{{bin_dir}}"
    chmod +x "$PWD/skills/hj-team/scripts/hj-team.mjs"
    NODE_BIN="$(command -v node || true)"
    if [ -z "$NODE_BIN" ]; then echo "node (>= 22) is required to install hj-team" >&2; exit 1; fi
    # Ask mise once here: its shim resolves the whole environment again on every call (about 30-60 ms).
    # The answer is the per-major path (installs/node/26/bin/node), so minor updates need no reinstall.
    # If that major is removed, hj-team falls back to the shim at run time.
    FALLBACK_NODE_BIN="$(mise -C "$HOME" which node 2>/dev/null || true)"
    if [ ! -x "$FALLBACK_NODE_BIN" ]; then FALLBACK_NODE_BIN="$NODE_BIN"; fi
    if [ "$(uname -s)" = "Darwin" ]; then
      if ! command -v rustc >/dev/null 2>&1; then
        echo "hj-team: rustc is required on Darwin to keep hj-teamd, hj-team-fast, and hj-team at the same revision" >&2
        exit 1
      fi
      # Refresh embedded MCP tool schema from hj-team-mcp.mjs before compiling hj-team frontdoor.
      "$NODE_BIN" -e 'import("./skills/hj-team/scripts/hj-team-mcp.mjs").then(({MCP_TOOLS})=>require("node:fs").writeFileSync("skills/hj-team/scripts/hj_team_mcp_tools.json",JSON.stringify(MCP_TOOLS)))'

      rustc --edition 2021 -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort -C strip=symbols -lsqlite3 \
        "$PWD/skills/hj-team/scripts/hj-teamd.rs" -o "{{bin_dir}}/hj-teamd.tmp"
      chmod 755 "{{bin_dir}}/hj-teamd.tmp"
      mv -f "{{bin_dir}}/hj-teamd.tmp" "{{bin_dir}}/hj-teamd"

      rustc --edition 2021 -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort -C strip=symbols \
        "$PWD/skills/hj-team/scripts/hj-team-fast.rs" -o "{{bin_dir}}/hj-team-fast.tmp"
      chmod 755 "{{bin_dir}}/hj-team-fast.tmp"
      mv -f "{{bin_dir}}/hj-team-fast.tmp" "{{bin_dir}}/hj-team-fast"

      HJ_TEAM_BUILD_FALLBACK_SCRIPT="$PWD/skills/hj-team/scripts/hj-team.mjs" \
      HJ_TEAM_BUILD_NODE_BIN="$FALLBACK_NODE_BIN" \
        rustc --edition 2021 -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort -C strip=symbols \
        "$PWD/skills/hj-team/scripts/hj-team-fast.rs" -o "{{bin_dir}}/hj-team.tmp"
      chmod 755 "{{bin_dir}}/hj-team.tmp"
      mv -f "{{bin_dir}}/hj-team.tmp" "{{bin_dir}}/hj-team"

      # Restart launchd hj-teamd daemon cleanly if installed so binary upgrades take effect immediately.
      if launchctl print "gui/$(id -u)/com.hj.hj-teamd" >/dev/null 2>&1; then
        launchctl kickstart -k "gui/$(id -u)/com.hj.hj-teamd" >/dev/null 2>&1 || true
      fi
    else
      cat > "{{bin_dir}}/hj-team.tmp" <<EOF
    #!/usr/bin/env bash
    set -euo pipefail
    NODE_BIN="\$(command -v node 2>/dev/null || true)"
    if [ -z "\$NODE_BIN" ] && [ -x "$FALLBACK_NODE_BIN" ]; then
      NODE_BIN="$FALLBACK_NODE_BIN"
    fi
    if [ -z "\$NODE_BIN" ]; then
      echo "hj-team: node not found; reinstall with \`just hj-team\`" >&2
      exit 127
    fi
    exec "\$NODE_BIN" "$PWD/skills/hj-team/scripts/hj-team.mjs" "\$@"
    EOF
      chmod 755 "{{bin_dir}}/hj-team.tmp"
      mv -f "{{bin_dir}}/hj-team.tmp" "{{bin_dir}}/hj-team"
    fi

mod verify 'verify.just'

# Copy the Herdr mods (and the shared helpers in herdr/lib) into the app's home, which loads them live
herdr-mods:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ${HERDR_APP_HOME+x} && ! -d "$HERDR_APP_HOME" ]]; then
      echo "HERDR_APP_HOME must be an existing directory: $HERDR_APP_HOME" >&2
      exit 1
    fi
    home="${HERDR_APP_HOME:-$HOME/.config/herdr-app}"
    if [ ! -d "$home" ]; then echo "no Herdr app home at $home: mods skipped"; exit 0; fi
    # Stage the registry before copying. Only the currently generated names are protected from --delete.
    registry=$(mktemp -d)
    trap 'rm -rf -- "$registry"' EXIT
    index="$registry/settings-index.js"
    printf 'import { HJ_CONFIG } from "./hj-config.js";\n' > "$index"
    entries=" HJ_CONFIG.settings," i=0
    for source in herdr/hj-*/settings.js; do
      [ -f "$source" ] || continue
      name=${source%/*}
      name=${name##*/}
      cp -f "$source" "$registry/settings-$name.js"
      printf 'import s%s from "./settings-%s.js";\n' "$i" "$name" >> "$index"
      entries="$entries s$i,"
      i=$((i+1))
    done
    printf '\nexport default [%s ];\n' "$entries" >> "$index"
    for mod in herdr/hj-*/; do
      dest="$home/mods/$(basename "$mod")"
      mkdir -p "$dest"
      libs=()
      # Leave unchanged helpers alone: a write into a mod folder can reload that mod and cut off its running work.
      for lib in herdr/lib/*.js; do
        name=${lib##*/}
        cmp -s "$lib" "$dest/$name" || cp -f "$lib" "$dest/$name"
        libs+=("--exclude=$name")
      done
      if [ "$mod" = herdr/hj-config/ ]; then
        for generated in "$registry"/settings-*.js; do
          name=${generated##*/}
          cmp -s "$generated" "$dest/$name" || cp -f "$generated" "$dest/$name"
          libs+=("--exclude=$name")
        done
      fi
      if [ "$mod" = herdr/hj-team/ ] || [ "$mod" = herdr/hj-inbox/ ]; then
        cmp -s herdr/hj-artifacts/settings.js "$dest/artifacts-settings.js" || cp -f herdr/hj-artifacts/settings.js "$dest/artifacts-settings.js"
        cmp -s herdr/hj-artifacts/links.js "$dest/artifact-links.js" || cp -f herdr/hj-artifacts/links.js "$dest/artifact-links.js"
        libs+=("--exclude=artifacts-settings.js" "--exclude=artifact-links.js")
      fi
      if [ "$mod" = herdr/hj-team/ ]; then
        cmp -s herdr/hj-inbox/view.js "$dest/inbox-view.js" || cp -f herdr/hj-inbox/view.js "$dest/inbox-view.js"
        libs+=("--exclude=inbox-view.js")
        cmp -s skills/hj-team/scripts/model-pool.mjs "$dest/model-pool.js" || cp -f skills/hj-team/scripts/model-pool.mjs "$dest/model-pool.js"
        libs+=("--exclude=model-pool.js")
      fi
      rsync -a --delete --exclude=gpui-kit.d.ts --exclude=jsconfig.json "${libs[@]}" "$mod" "$dest/"
    done

# Rebuild hj-review's Lezer parsers (herdr/hj-review/lezer) from herdr/lezer's pinned packages
herdr-lezer:
    cd herdr/lezer && npm ci && node build.mjs

# Rebuild hj-icons' glyphs (herdr/hj-icons/icons) from the packages herdr/icons/build.mjs pins
herdr-icons:
    node herdr/icons/build.mjs

register:
    claude plugin marketplace add {{github}}
    claude plugin install {{plugin}}@{{plugin}}
    codex plugin marketplace add {{github}}
    codex plugin add {{plugin}}@{{plugin}}
    pi install "{{pi_source}}"

link:
    #!/usr/bin/env bash
    set -euo pipefail
    for dir in {{link_dirs}}; do
      mkdir -p "$dir"
      for skill in "$PWD"/skills/*/; do
        ln -sfn "${skill%/}" "$dir/$(basename "$skill")"
      done
    done
