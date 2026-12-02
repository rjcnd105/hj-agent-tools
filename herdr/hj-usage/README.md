# hj-usage

A single Herdr status-bar gauge for subscription limits. Click it to see the latest usage, reset times, and the number of banked Codex resets. The panel's refresh button starts a manual update, at most once every 10 seconds.

## Install and place the gauge

On first install, copy `mod.json` before `main.js`. Herdr watches the mods directory. If it sees the script before the manifest's `"place": "none"`, it can auto-dock a separate 320 px block.

```sh
dest="${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods/hj-usage"
mkdir -p "$dest"
cp herdr/hj-usage/mod.json "$dest/"
just herdr-mods
herdr-app check "$dest"
```

In a personal layout such as `~/.config/herdr-app/layouts/main-skillshare.json`, replace the existing bottom `workspace-status` block with this row. Keep one `hj-usage` block per window; remove any auto-docked copy outside the row.

```json
{
  "id": "status-row",
  "type": "row",
  "size": { "px": 28 },
  "background": "chrome",
  "gap": 0,
  "divider": { "width": 0 },
  "resizable": false,
  "children": [
    { "id": "status", "type": "block", "size": { "weight": 1 }, "content": { "mod": "workspace-status" } },
    { "id": "hj-usage", "type": "block", "size": { "px": 36 }, "content": { "mod": "hj-usage", "props": { "part": "status" } } }
  ]
}
```

## Providers and credentials

| Provider | Source | Title opens |
| --- | --- | --- |
| Claude | Claude Code's macOS Keychain entry (`Claude Code-credentials`) | Claude desktop usage on macOS, or [Claude usage](https://claude.ai/settings/usage) if the app is absent |
| Codex | ChatGPT login in `~/.codex/auth.json` | [ChatGPT usage](https://chatgpt.com/settings/usage) |
| Antigravity | Signed-in `agy -p /usage` | No link |
| OpenCode Go | Signed-in `opencode api GET /api/experimental/usage/limits` | No link |
| OpenRouter | `OPENROUTER_API_KEY` in `~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env` | [OpenRouter activity](https://openrouter.ai/activity) |
| Microsoft AI | Azure Cost Management API via signed-in `az` CLI or Service Principal dotenv (`~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env`), filtered to Microsoft Foundry / Azure AI services by default | [Azure Cost Analysis](https://portal.azure.com/#view/Microsoft_Azure_CostManagement/Menu/~/costanalysis) |

In `~/.herdr/hj-usage/config.json`, set `openrouter.keyFile` to override the default dotenv path. Optional `openrouter.managementKeyFile` points to a dotenv file containing `OPENROUTER_MANAGEMENT_KEY` (or `OPENROUTER_API_KEY`); it enables the rolling 7-day row. Without it, the Week row uses Monday–Sunday UTC. Codex reads `~/.codex/auth.json`. The `agy`, `opencode`, and `az` commands use Herdr's PATH, with mise as a fallback. Mod Configs shows the default OpenRouter key and Azure credentials paths as input values without writing them to disk. Clear either field to restore its default.

For Microsoft AI, sign in once with `az login` (with the **Cost Management Reader** or **Reader** role on the subscription), or use a dotenv file containing `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, and `AZURE_SUBSCRIPTION_ID` (or `AZURE_SCOPE`). If the default `AZURE_COST.env` is missing or has no service principal credentials, Usage uses the signed-in Azure CLI. If you set `azure.credentialsFile` to a different file, Usage requires valid service principal credentials there. Optional `azure.subscriptionId`, `azure.scope`, and `azure.services` override the target subscription/scope and `ServiceName` filter (defaults to Foundry Tools, Foundry Models, Foundry IQ, Cognitive Services, Azure OpenAI, Azure AI Services, and Azure Machine Learning; set `"services": []` to sum the whole subscription). Set paths and non-secret IDs only, never credential values. The mod never rotates credentials or puts them into its usage cache.

Click **N banked resets** to open the same Codex usage page as the title. Use credits there. The mod reads the count from the usage response; it does not list individual credits or change account state. The gauge keeps the last count while the panel is closed. Desktop app availability is checked only when a link is clicked.

## Check idle work

Set `"enabled": false` in the Usage settings to pause the panel. The status block shows **Off** and still watches its settings. The counters below measure provider work, not settings reads.

Run `herdr-app do hj-usage.stats` with `main-skillshare` visible. The counters appear in an eight-second toast; `herdr-app shot /tmp/hj-usage-stats.png` captures it. Before first open, `fetch`, `exec`, `read`, `cacheReads`, `cacheWrites`, `panelBuilds`, and `ticks` are all zero. The panel reads its last-success cache on open and refreshes due providers only while visible. The gauge can show stale usage in its tooltip without doing IO.

Close the panel with Escape or click outside, let any in-flight requests finish, then compare stats now and after 120 seconds. No new provider IO, panel builds, or ticks should start while closed. A successful request already in flight may finish and write its last-success cache. The development commands `herdr-app do hj-usage.open` and `herdr-app do hj-usage.close` let you repeat the check without clicking.
