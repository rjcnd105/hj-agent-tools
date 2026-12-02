// Herdr Teams PO compaction survival extension for Pi (earendil-works/pi).
//
// Keeps a Pi session's Herdr Teams PO role, workflow, sub-session context
// hygiene rules, and live run state intact across multiple context compactions.
// Fast no-op when this terminal does not own any live hc-team runs.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const REFRESH_TTL_MS = 60_000;

export default function hcTeamPoAnchor(pi: ExtensionAPI): void {
  if (!process.env.HC_TERMINAL_ID) return;

  let cachedBrief = "";
  let lastFetchedAt = 0;
  let dirty = true;

  const fetchBrief = async (cwd: string): Promise<string> => {
    const now = Date.now();
    if (!dirty && now - lastFetchedAt < REFRESH_TTL_MS) return cachedBrief;
    dirty = false;
    lastFetchedAt = now;
    try {
      const res = await pi.exec("hc-team", ["po-brief", "--hook", "plain"], { cwd });
      cachedBrief = (res?.stdout ?? "").trim();
    } catch {
      cachedBrief = "";
    }
    return cachedBrief;
  };

  pi.on("session_compact", () => {
    dirty = true;
  });

  pi.on("session_switch", () => {
    dirty = true;
  });

  pi.on("before_agent_start", async (event: any, ctx: any) => {
    const brief = await fetchBrief(ctx?.cwd || process.cwd());
    if (!brief) return;
    if (event?.systemPromptOptions?.sections) {
      event.systemPromptOptions.sections.hc_team_po = brief;
      return;
    }
    if (typeof event?.systemPrompt === "string") {
      return { systemPrompt: `${event.systemPrompt}\n\n${brief}` };
    }
  });
}
