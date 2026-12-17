// Restore decision context for every Herdr terminal, including standalone Pi.
// Only a terminal that owns live hj-team runs also receives a PO brief.

import { existsSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const REFRESH_TTL_MS = 60_000;
const NOTICE_DIR = join(homedir(), ".local/state/herdr/agent-notices");

function safeTerminalId(id: string | undefined): string | null {
  if (!id || !/^[A-Za-z0-9._-]+$/.test(id) || id.includes("..")) return null;
  return id;
}

function registerNoticeHook(addr: string): void {
  try {
    const dir = join(NOTICE_DIR, ".hooked");
    mkdirSync(dir, { recursive: true });
    const tmp = join(dir, `.tmp.${process.pid}`);
    writeFileSync(tmp, `${JSON.stringify({ at: Date.now() })}\n`, "utf8");
    renameSync(tmp, join(dir, addr));
  } catch {
    // Non-fatal: falls back to hc send if marker cannot be written.
  }
}

function drainAgentNotices(addr: string): string {
  const file = join(NOTICE_DIR, `${addr}.jsonl`);
  if (!existsSync(file)) return "";
  const tmp = join(NOTICE_DIR, `.draining.${addr}.${process.pid}`);
  try {
    renameSync(file, tmp);
  } catch {
    return "";
  }
  try {
    const raw = readFileSync(tmp, "utf8");
    const lines: string[] = [];
    for (const line of raw.split("\n")) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      try {
        const parsed = JSON.parse(trimmed);
        if (typeof parsed?.text === "string" && parsed.text.trim()) lines.push(parsed.text.trim());
      } catch {
        lines.push(trimmed);
      }
    }
    return lines.join("\n");
  } catch {
    return "";
  } finally {
    try {
      unlinkSync(tmp);
    } catch {
      // Ignore cleanup errors.
    }
  }
}

export default function hjTeamPoAnchor(pi: ExtensionAPI): void {
  const terminalId = safeTerminalId(process.env.HC_TERMINAL_ID);
  if (!terminalId) return;

  registerNoticeHook(terminalId);

  let cachedBrief = "";
  let lastFetchedAt = 0;
  let dirty = true;

  const fetchBrief = async (cwd: string): Promise<string> => {
    const now = Date.now();
    if (!dirty && now - lastFetchedAt < REFRESH_TTL_MS) return cachedBrief;
    dirty = false;
    lastFetchedAt = now;
    try {
      const res = await pi.exec("hj-team", ["po-brief", "--hook", "plain"], { cwd });
      cachedBrief = (res?.stdout ?? "").trim();
    } catch {
      cachedBrief = "";
    }
    return cachedBrief;
  };

  const readDecisions = async (cwd: string) => {
    try {
      const result = await pi.exec("hj-team", ["human", "hook", "--hook", "plain"], { cwd, timeout: 5000 });
      if (result.code !== 0 || result.killed || result.truncated) return;
      const content = result.stdout.trim();
      if (content) return { content, timestamp: Date.now() };
    } catch {
      // No CLI or no readable store: leave this session boundary unmodified.
    }
  };
  let snapshot: ReturnType<typeof readDecisions> | undefined;
  const invalidate = () => {
    dirty = true;
    snapshot = undefined;
  };
  // /new, /resume and /fork start a replacement runtime. /tree does not.
  pi.on("session_start", invalidate);
  pi.on("session_tree", invalidate);
  pi.on("session_compact", invalidate);

  // Automatic compaction can continue straight to a model request without
  // before_agent_start. Overlay one snapshot without writing it to history.
  pi.on("context", async (event, ctx) => {
    const pending = (snapshot ??= readDecisions(ctx.cwd));
    const data = await pending;
    if (!data || pending !== snapshot) return;
    const message = { role: "custom" as const, customType: "hj-team-decisions", display: false, ...data };
    return { messages: [message, ...event.messages] };
  });

  pi.on("before_agent_start", async (event: any, ctx: any) => {
    const [brief, notices] = [await fetchBrief(ctx?.cwd || process.cwd()), drainAgentNotices(terminalId)];
    if (!brief && !notices) return;
    if (event?.systemPromptOptions?.sections) {
      if (brief) event.systemPromptOptions.sections.hj_team_po = brief;
      if (notices) event.systemPromptOptions.sections.herdr_notices = notices;
      return;
    }
    const extra = [brief, notices].filter(Boolean).join("\n\n");
    if (typeof event?.systemPrompt === "string") {
      return { systemPrompt: `${event.systemPrompt}\n\n${extra}` };
    }
  });
}
