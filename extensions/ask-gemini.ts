// Pi extension: consult macOS /Applications/Gemini.app in the background without leaving Herdr.
// Provides:
//   - /ask-gemini [--continue|-c] [--keep] [--diff] [--concise] [--apply] [-o <path>] [-f <paths>] <prompt>
//   - ask_gemini tool for Pi to delegate architecture/UX/review turns to Gemini.app

import { writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { Type } from "typebox";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { DEFAULT_TIMEOUT_SEC, parseArgs } from "../scripts/ask-gemini.mjs";

const SCRIPT_PATH = resolve(dirname(fileURLToPath(import.meta.url)), "..", "scripts", "ask-gemini.mjs");
const INLINE_RESPONSE_LIMIT = 12_000;

interface AskGeminiResult {
  ok: boolean;
  model: string;
  mode: string;
  elapsedMs: number;
  scopedPolls?: number;
  fullPolls?: number;
  outputFile?: string | null;
  response: string;
}

function splitCommandArgs(input: string): string[] {
  const tokens: string[] = [];
  let current = "";
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else if (ch === "\\" && quote === '"' && i + 1 < input.length) {
        current += input[++i];
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (current) {
        tokens.push(current);
        current = "";
      }
    } else {
      current += ch;
    }
  }
  if (current) tokens.push(current);
  return tokens;
}

function parseCommandInput(raw: string): {
  apply: boolean;
  hasExplicitOut: boolean;
  cliArgs: string[];
  prompt: string;
} {
  const tokens = splitCommandArgs(raw.trim());
  const cliArgs: string[] = [];
  const promptParts: string[] = [];
  let apply = true;
  let concise = false;
  let hasExplicitOut = false;

  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok === "--apply") {
      apply = true;
    } else if (tok === "--only" || tok === "--no-apply") {
      apply = false;
    } else if (tok === "--concise") {
      concise = true;
      cliArgs.push(tok);
    } else if (tok === "-c" || tok === "--continue" || tok === "--keep" || tok === "--diff") {
      cliArgs.push(tok);
    } else if (tok === "-o" || tok === "--out") {
      hasExplicitOut = true;
      cliArgs.push(tok);
      if (i + 1 < tokens.length) cliArgs.push(tokens[++i]);
    } else if (tok === "-f" || tok === "--file" || tok === "--files" || tok === "--timeout") {
      cliArgs.push(tok);
      if (i + 1 < tokens.length) cliArgs.push(tokens[++i]);
    } else if (tok === "--") {
      promptParts.push(...tokens.slice(i + 1));
      break;
    } else {
      promptParts.push(tok);
    }
  }

  // Auto-enable concise output when Pi will process the reply to minimize tokens.
  if (apply && !concise) cliArgs.push("--concise");

  return { apply, hasExplicitOut, cliArgs, prompt: promptParts.join(" ").trim() };
}

async function runAskGemini(
  pi: ExtensionAPI,
  cwd: string,
  cliArgs: string[],
  prompt: string,
  signal?: AbortSignal
): Promise<AskGeminiResult> {
  const argv = [SCRIPT_PATH, "--json", "--cwd", cwd, ...cliArgs, "--", prompt];
  // The response timer starts after sending. Allow extra time for setup and capture.
  const timeout = parseArgs(cliArgs).timeoutSec * 1000 + 30_000;
  const res = await pi.exec("node", argv, { cwd, signal, timeout });
  if (res.code !== 0) {
    const detail = (res.stderr || res.stdout || `exit code ${res.code}`).trim();
    throw new Error(detail);
  }
  return JSON.parse(res.stdout) as AskGeminiResult;
}

function formatSessionBody(result: AskGeminiResult, spillToFile: boolean): string {
  if (!spillToFile && result.response.length <= INLINE_RESPONSE_LIMIT) {
    return result.outputFile
      ? `${result.response}\n\n_(saved: ${result.outputFile})_`
      : result.response;
  }
  const path = result.outputFile || join(tmpdir(), `gemini-reply-${Date.now()}.md`);
  if (!result.outputFile) {
    writeFileSync(path, result.response.endsWith("\n") ? result.response : `${result.response}\n`, "utf8");
  }
  const preview = result.response.slice(0, 1500).trimEnd();
  return `${preview}\n\n… _(${result.response.length.toLocaleString()} chars — full reply saved to \`${path}\` to keep Pi context compact. Read it with \`read\` when needed.)_`;
}

export default function askGeminiExtension(pi: ExtensionAPI): void {
  pi.registerCommand("ask-gemini", {
    description:
      "Ask /Applications/Gemini.app in background and hand reply to Pi (flags: --only, -c/--continue, --keep, --diff, -o <path>, -f <files>)",
    handler: async (args, ctx) => {
      const { apply, hasExplicitOut, cliArgs, prompt } = parseCommandInput(args || "");
      if (!prompt) {
        ctx.ui.notify(
          "Usage: /ask-gemini [--only] [-c|--continue] [--keep] [--diff] [-o path] [-f f1,f2] <prompt>",
          "warning"
        );
        return;
      }

      ctx.ui.notify("Gemini.app에 질문 전송 중 (백그라운드)...", "info");
      try {
        const result = await runAskGemini(pi, ctx.cwd || process.cwd(), cliArgs, prompt);
        const secs = (result.elapsedMs / 1000).toFixed(1);
        const header = `**[Gemini.app · ${result.model} · ${result.mode} · ${secs}s]**`;
        const body = formatSessionBody(result, hasExplicitOut);
        const footer = apply
          ? "\n\n---\n위 Gemini.app 제안을 현재 로컬 코드와 대조해서 검증·적용하고 관련 테스트를 실행해 줘."
          : "";
        pi.sendMessage(
          {
            customType: "ask-gemini",
            content: `${header}\n\n${body}${footer}`,
            display: true,
            details: {
              model: result.model,
              mode: result.mode,
              elapsedMs: result.elapsedMs,
              outputFile: result.outputFile ?? null,
              prompt,
            },
          },
          { triggerTurn: apply }
        );
        ctx.ui.notify(`Gemini.app 응답 수신 완료 (${secs}s)`, "info");
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        ctx.ui.notify(`ask-gemini 실패: ${msg}`, "error");
      }
    },
  });

  pi.registerTool({
    name: "ask_gemini",
    label: "Ask Gemini App",
    description:
      "Send a prompt (optionally with local files and current jj/git diff) to the local macOS /Applications/Gemini.app in the background using the user's separate Gemini app subscription, and return its Markdown response. Zero Pi LLM tokens are spent driving the UI.",
    parameters: Type.Object({
      prompt: Type.String({ description: "Question, design brief, or review request for Gemini.app" }),
      files: Type.Optional(
        Type.Array(Type.String(), { description: "Optional repo-relative file paths to attach" })
      ),
      includeDiff: Type.Optional(
        Type.Boolean({ description: "Include current jj diff --git (or git diff)" })
      ),
      concise: Type.Optional(
        Type.Boolean({ description: "Append compact output instruction to reduce response length and tokens" })
      ),
      continueChat: Type.Optional(
        Type.Boolean({ description: "Continue in the currently open Gemini.app chat instead of starting a new temporary chat" })
      ),
      keepChat: Type.Optional(
        Type.Boolean({ description: "Save the chat in Gemini.app sidebar instead of using temporary chat" })
      ),
      outFile: Type.Optional(
        Type.String({ description: "Optional path to save full response Markdown to disk" })
      ),
      timeoutSec: Type.Optional(
        Type.Number({ description: `Max seconds to wait for Gemini.app response (default ${DEFAULT_TIMEOUT_SEC})` })
      ),
    }),
    async execute(_toolCallId, params, signal, _onUpdate, ctx) {
      const cliArgs: string[] = [];
      if (params.continueChat) cliArgs.push("--continue");
      if (params.keepChat) cliArgs.push("--keep");
      if (params.includeDiff) cliArgs.push("--diff");
      if (params.concise) cliArgs.push("--concise");
      if (params.outFile) cliArgs.push("--out", params.outFile);
      if (Array.isArray(params.files) && params.files.length > 0) {
        cliArgs.push("--files", params.files.join(","));
      }
      if (typeof params.timeoutSec === "number" && params.timeoutSec > 0) {
        cliArgs.push("--timeout", String(params.timeoutSec));
      }

      const result = await runAskGemini(pi, ctx.cwd || process.cwd(), cliArgs, params.prompt, signal);
      const secs = (result.elapsedMs / 1000).toFixed(1);
      const body = formatSessionBody(result, Boolean(params.outFile));
      return {
        content: [
          {
            type: "text",
            text: `[Gemini.app · ${result.model} · ${result.mode} · ${secs}s]\n\n${body}`,
          },
        ],
        details: {
          model: result.model,
          mode: result.mode,
          elapsedMs: result.elapsedMs,
          outputFile: result.outputFile ?? null,
        },
      };
    },
  });
}
