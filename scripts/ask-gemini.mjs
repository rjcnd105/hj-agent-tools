#!/usr/bin/env node
/**
 * Background bridge to macOS /Applications/Gemini.app via agent-desktop AX tree.
 * Sends prompts without stealing window focus, polls the transcript scrollarea
 * via scoped --root snapshots (~300ms vs ~2.8s full), copies full Markdown via
 * Gemini's native copy-button, and restores the user's clipboard.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const DEFAULT_TIMEOUT_SEC = 300;
const FAST_POLL_MS = 800;
const FULL_POLL_MS = 1200;
const MAX_PROMPT_BYTES = 220_000;

export const CONCISE_SUFFIX =
  "[응답 형식] 인사말·배경 설명 금지. 결론, 파일 경로별 최소 변경 지시(핵심 스니펫만), 검증할 테스트만 간결한 마크다운으로 작성.";

export function parseArgs(argv) {
  const opts = {
    continueChat: false,
    keepChat: false,
    includeDiff: false,
    concise: false,
    stdin: false,
    json: false,
    help: false,
    outFile: null,
    timeoutSec: DEFAULT_TIMEOUT_SEC,
    cwd: process.cwd(),
    files: [],
    promptParts: [],
  };

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") {
      opts.help = true;
    } else if (a === "-c" || a === "--continue") {
      opts.continueChat = true;
    } else if (a === "--keep") {
      opts.keepChat = true;
    } else if (a === "--diff") {
      opts.includeDiff = true;
    } else if (a === "--concise") {
      opts.concise = true;
    } else if (a === "--stdin") {
      opts.stdin = true;
    } else if (a === "--json") {
      opts.json = true;
    } else if (a === "-o" || a === "--out") {
      const next = argv[++i];
      if (!next) throw new Error(`${a} requires an output file path`);
      opts.outFile = resolve(next);
    } else if (a === "-f" || a === "--file" || a === "--files") {
      const next = argv[++i];
      if (!next) throw new Error(`${a} requires a file path`);
      for (const part of next.split(",")) {
        const trimmed = part.trim();
        if (trimmed) opts.files.push(trimmed);
      }
    } else if (a === "--cwd") {
      const next = argv[++i];
      if (!next) throw new Error("--cwd requires a directory path");
      opts.cwd = resolve(next);
    } else if (a === "--timeout") {
      const next = Number(argv[++i]);
      if (!Number.isFinite(next) || next <= 0) throw new Error("--timeout must be a positive number of seconds");
      opts.timeoutSec = next;
    } else if (a === "--") {
      opts.promptParts.push(...argv.slice(i + 1));
      break;
    } else if (a.startsWith("-")) {
      throw new Error(`Unknown option: ${a}`);
    } else {
      opts.promptParts.push(a);
    }
  }
  return opts;
}

export function walkAx(node, fn, parent = null) {
  if (!node || typeof node !== "object") return;
  fn(node, parent);
  if (Array.isArray(node.children)) {
    for (const child of node.children) walkAx(child, fn, node);
  }
}

function subtreeHas(node, predicate) {
  let found = false;
  walkAx(node, (n) => {
    if (!found && predicate(n)) found = true;
  });
  return found;
}

export function isResponseCopyButton(node) {
  if (node.native_id?.value !== "copy-button") return false;
  if (!node.name) return true;
  return /대답 복사|copy response|copy answer/i.test(node.name);
}

export function inspectGeminiTree(tree) {
  let textfield = null;
  let sendButton = null;
  let stopButton = null;
  let tempChatButton = null;
  let newChatButton = null;
  let modelButton = null;
  let transcriptScrollRef = null;
  const responseCopyButtons = [];
  const allCopyButtons = [];
  const visibleTexts = [];

  walkAx(tree, (n) => {
    const id = n.native_id?.value || "";
    const offscreen = Array.isArray(n.states) && n.states.includes("offscreen");

    if (n.role === "textfield" && !offscreen) {
      textfield = n;
    }
    if (id === "send_button") sendButton = n;
    else if (id === "stop_button") stopButton = n;
    else if (id === "tempChat_button") tempChatButton = n;
    else if (id === "tab_stop_model_selector") modelButton = n;
    else if (id === "copy-button") {
      allCopyButtons.push(n);
      if (isResponseCopyButton(n)) responseCopyButtons.push(n);
    }

    if (n.role === "button" && !offscreen && (n.name === "새 채팅" || n.name === "New chat")) {
      newChatButton = n;
    }
    if (
      n.role === "statictext" &&
      !offscreen &&
      !id.startsWith("sidebar.") &&
      typeof n.value === "string" &&
      n.value.trim()
    ) {
      visibleTexts.push(n.value);
    }
    if (n.role === "scrollarea" && n.ref_id && !offscreen) {
      const isSidebar = subtreeHas(n, (c) => c.role === "outline" || (c.native_id?.value || "").startsWith("sidebar."));
      const isInput = subtreeHas(n, (c) => c.role === "textfield");
      if (!isSidebar && !isInput) {
        const hasTranscriptNode = subtreeHas(
          n,
          (c) => c.role === "row" || c.native_id?.value === "copy-button" || c.role === "statictext"
        );
        if (hasTranscriptNode) transcriptScrollRef = n.ref_id;
      }
    }
  });

  const copyButtons = responseCopyButtons.length > 0 ? responseCopyButtons : allCopyButtons;
  const isTempChat = Boolean(
    textfield &&
      typeof textfield.name === "string" &&
      /임시 채팅|temporary chat/i.test(textfield.name)
  );

  return {
    textfield,
    sendButton,
    stopButton,
    tempChatButton,
    newChatButton,
    modelButton,
    transcriptScrollRef,
    copyButtons,
    visibleTexts,
    isTempChat,
  };
}

export function isResponseSettled(state, prevCopyCount, sawStop) {
  if (state.stopButton) return false;
  if (state.copyButtons.length > prevCopyCount) return true;
  if (sawStop && state.copyButtons.length > 0 && prevCopyCount === 0) return true;
  return false;
}

export function buildPromptPayload({
  prompt,
  files = [],
  includeDiff = false,
  concise = false,
  cwd = process.cwd(),
}) {
  const sections = [];
  const trimmedPrompt = String(prompt ?? "").trim();
  if (!trimmedPrompt) throw new Error("Prompt is empty");

  sections.push(trimmedPrompt);

  if (files.length > 0) {
    const fileBlocks = [];
    for (const rawPath of files) {
      const abs = resolve(cwd, rawPath);
      if (!existsSync(abs)) throw new Error(`File not found: ${rawPath}`);
      const st = statSync(abs);
      if (!st.isFile()) throw new Error(`Not a regular file: ${rawPath}`);
      const rel = relative(cwd, abs) || rawPath;
      const content = readFileSync(abs, "utf8");
      fileBlocks.push(`<file path="${rel}">\n${content}\n</file>`);
    }
    sections.push(`## Attached Files\n\n${fileBlocks.join("\n\n")}`);
  }

  if (includeDiff) {
    const diff = readCurrentDiff(cwd);
    if (diff) {
      sections.push(`## Current Diff\n\n\`\`\`diff\n${diff}\n\`\`\``);
    }
  }

  if (concise) {
    sections.push(CONCISE_SUFFIX);
  }

  const combined = sections.join("\n\n");
  const bytes = Buffer.byteLength(combined, "utf8");
  if (bytes > MAX_PROMPT_BYTES) {
    throw new Error(
      `Prompt payload is ${(bytes / 1024).toFixed(1)} KB (limit ${(MAX_PROMPT_BYTES / 1024).toFixed(0)} KB for AX input). Narrow --files or trim the diff.`
    );
  }
  return combined;
}

function readCurrentDiff(cwd) {
  try {
    execFileSync("jj", ["root"], { cwd, stdio: "ignore" });
    return execFileSync("jj", ["diff", "--git"], { cwd, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }).trim();
  } catch {
    try {
      return execFileSync("git", ["diff"], { cwd, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }).trim();
    } catch {
      return "";
    }
  }
}

function sleepMs(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function ad(...args) {
  const raw = execFileSync("agent-desktop", args, {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  const parsed = JSON.parse(raw);
  if (!parsed.ok) {
    throw new Error(`agent-desktop ${args[0]} failed: ${JSON.stringify(parsed)}`);
  }
  return parsed;
}

function snapshotGemini(rootRef = null) {
  const args = rootRef ? ["snapshot", "--app", "Gemini", "--root", rootRef] : ["snapshot", "--app", "Gemini"];
  const res = ad(...args);
  return inspectGeminiTree(res.data?.tree);
}

function waitForState(predicate, timeoutMs = 6000, stepMs = 300, rootRef = null) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    try {
      last = snapshotGemini(rootRef);
      if (predicate(last)) return last;
    } catch {
      // Transient AX snapshot error during SwiftUI re-render.
    }
    sleepMs(stepMs);
  }
  return last;
}

function ensureGeminiWindow() {
  const existing = waitForState((s) => Boolean(s.textfield || s.newChatButton || s.tempChatButton), 1500, 300);
  if (existing && (existing.textfield || existing.newChatButton || existing.tempChatButton)) return existing;

  ad("launch", "Gemini");
  const launched = waitForState((s) => Boolean(s.textfield || s.newChatButton || s.tempChatButton), 8000, 500);
  if (launched && (launched.textfield || launched.newChatButton || launched.tempChatButton)) return launched;

  throw new Error("Gemini.app window is not accessible. Open /Applications/Gemini.app (not minimized) and retry.");
}

function prepareChat(state, { continueChat, keepChat }) {
  if (continueChat) {
    if (state.textfield) return state;
    return waitForState((s) => Boolean(s.textfield), 5000, 300) || state;
  }

  let cur = state;
  if (keepChat) {
    if (cur.newChatButton) {
      ad("click", cur.newChatButton.ref_id);
      cur = waitForState((s) => Boolean(s.textfield && !s.isTempChat && s.copyButtons.length === 0), 6000, 350) || cur;
    }
    return cur;
  }

  // Fresh temporary chat (keeps sidebar clean).
  if ((!cur.tempChatButton || cur.copyButtons.length > 0) && cur.newChatButton) {
    ad("click", cur.newChatButton.ref_id);
    cur = waitForState((s) => Boolean(s.tempChatButton && s.textfield), 6000, 350) || cur;
  }
  if (cur.tempChatButton && !cur.isTempChat) {
    ad("click", cur.tempChatButton.ref_id);
    cur = waitForState((s) => Boolean(s.textfield && s.isTempChat), 6000, 350) || cur;
  }
  if (!cur.textfield) {
    cur = waitForState((s) => Boolean(s.textfield), 5000, 350) || cur;
  }
  return cur;
}

function copyViaButton(copyButtonRef, fallbackTexts) {
  let originalClipboard = null;
  try {
    originalClipboard = execFileSync("pbpaste", { encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
  } catch {
    originalClipboard = null;
  }

  const sentinel = `__ASK_GEMINI_SENTINEL_${process.pid}_${Date.now()}__`;
  try {
    execFileSync("pbcopy", { input: sentinel });
    ad("click", copyButtonRef);
    const deadline = Date.now() + 3500;
    while (Date.now() < deadline) {
      sleepMs(120);
      const current = execFileSync("pbpaste", { encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
      if (current && current !== sentinel) return current;
    }
  } finally {
    if (originalClipboard !== null) {
      try {
        execFileSync("pbcopy", { input: originalClipboard });
      } catch {
        // Best-effort clipboard restore.
      }
    }
  }

  return fallbackTexts.join("\n").trim();
}

export function askGeminiApp(opts) {
  const startedAt = Date.now();
  const promptText = buildPromptPayload({
    prompt: opts.prompt,
    files: opts.files,
    includeDiff: opts.includeDiff,
    concise: opts.concise,
    cwd: opts.cwd,
  });

  let state = ensureGeminiWindow();
  state = prepareChat(state, { continueChat: opts.continueChat, keepChat: opts.keepChat });

  if (!state.textfield) {
    throw new Error("Could not locate Gemini.app prompt textfield in AX tree.");
  }

  const prevCopyCount = state.copyButtons.length;
  const modelLabel = state.modelButton?.name || "Gemini";
  const mode = opts.continueChat ? "continue" : opts.keepChat ? "saved" : "temporary";
  let transcriptRoot = state.transcriptScrollRef;

  ad("set-value", state.textfield.ref_id, promptText);
  const afterInput = waitForState((s) => Boolean(s.sendButton), 4000, 250);
  if (!afterInput?.sendButton) {
    throw new Error("Gemini.app send_button did not appear after set-value.");
  }
  if (afterInput.transcriptScrollRef) transcriptRoot = afterInput.transcriptScrollRef;

  ad("click", afterInput.sendButton.ref_id);

  const deadline = Date.now() + opts.timeoutSec * 1000;
  let sawStop = false;
  let settledState = null;
  let scopedPolls = 0;
  let fullPolls = 0;

  while (Date.now() < deadline) {
    sleepMs(transcriptRoot ? FAST_POLL_MS : FULL_POLL_MS);
    let poll;
    try {
      if (transcriptRoot) {
        poll = snapshotGemini(transcriptRoot);
        scopedPolls++;
      } else {
        poll = snapshotGemini();
        fullPolls++;
        if (poll.transcriptScrollRef) transcriptRoot = poll.transcriptScrollRef;
      }
    } catch {
      // Root ref may have remounted when first message created the transcript scrollarea.
      transcriptRoot = null;
      continue;
    }

    if (poll.stopButton) {
      sawStop = true;
      continue;
    }

    if (isResponseSettled(poll, prevCopyCount, sawStop)) {
      sleepMs(350);
      try {
        const confirm = snapshotGemini(transcriptRoot);
        if (transcriptRoot) scopedPolls++;
        else fullPolls++;
        if (!confirm.stopButton && confirm.copyButtons.length > prevCopyCount) {
          settledState = confirm;
          break;
        }
      } catch {
        transcriptRoot = null;
      }
    }
  }

  if (!settledState) {
    throw new Error(`Timed out after ${opts.timeoutSec}s waiting for Gemini.app response.`);
  }

  const lastCopy = settledState.copyButtons[settledState.copyButtons.length - 1];
  const response = copyViaButton(lastCopy.ref_id, settledState.visibleTexts);
  if (!response) {
    throw new Error("Gemini.app finished responding, but response text could not be captured.");
  }

  let outputFile = null;
  if (opts.outFile) {
    mkdirSync(dirname(opts.outFile), { recursive: true });
    writeFileSync(opts.outFile, response.endsWith("\n") ? response : `${response}\n`, "utf8");
    outputFile = opts.outFile;
  }

  return {
    ok: true,
    model: modelLabel,
    mode,
    elapsedMs: Date.now() - startedAt,
    scopedPolls,
    fullPolls,
    outputFile,
    response,
  };
}

function usage() {
  return `Usage: ask-gemini [options] <prompt>

Send a prompt to /Applications/Gemini.app in the background via macOS AX
and print its Markdown response to stdout (without stealing window focus).

Options:
  -c, --continue        Continue in the currently open Gemini.app chat
      --keep            Start a regular saved chat (default: temporary chat)
      --concise         Append compact output format instruction (saves tokens)
  -f, --file <paths>    Attach local file(s) (comma-separated or repeatable)
      --diff            Include current jj diff --git (or git diff)
  -o, --out <path>      Write response Markdown to file as well
      --cwd <dir>       Working directory for relative files and diff
      --stdin           Read prompt text from stdin
      --timeout <sec>   Wait timeout in seconds (default: ${DEFAULT_TIMEOUT_SEC})
      --json            Emit JSON envelope { ok, model, mode, elapsedMs, ... }
  -h, --help            Show this help`;
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    if (opts.help) {
      console.log(usage());
      process.exit(0);
    }
    const prompt = opts.stdin ? readFileSync(0, "utf8") : opts.promptParts.join(" ");
    if (!prompt.trim()) {
      console.error(usage());
      process.exit(2);
    }
    const result = askGeminiApp({ ...opts, prompt });
    if (opts.json) {
      console.log(JSON.stringify(result, null, 2));
    } else {
      process.stdout.write(result.response.endsWith("\n") ? result.response : `${result.response}\n`);
    }
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`ask-gemini: ${message}`);
    process.exit(1);
  }
}
