import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  CONCISE_SUFFIX,
  buildPromptPayload,
  inspectGeminiTree,
  isResponseCopyButton,
  isResponseSettled,
  parseArgs,
} from "../scripts/ask-gemini.mjs";

describe("ask-gemini parseArgs", () => {
  it("allows 300 seconds by default and honors longer explicit response timeouts", () => {
    assert.equal(parseArgs(["hello"]).timeoutSec, 300);
    assert.equal(parseArgs(["--timeout", "450", "hello"]).timeoutSec, 450);
  });

  it("parses flags, comma-separated files, concise, out, and positional prompt", () => {
    const opts = parseArgs([
      "-c",
      "--diff",
      "--concise",
      "-o",
      "/tmp/out.md",
      "-f",
      "a.ts,b.ts",
      "--file",
      "c.ts",
      "--timeout",
      "90",
      "--json",
      "Review",
      "this",
    ]);
    assert.equal(opts.continueChat, true);
    assert.equal(opts.includeDiff, true);
    assert.equal(opts.concise, true);
    assert.equal(opts.outFile, "/tmp/out.md");
    assert.equal(opts.timeoutSec, 90);
    assert.equal(opts.json, true);
    assert.deepEqual(opts.files, ["a.ts", "b.ts", "c.ts"]);
    assert.deepEqual(opts.promptParts, ["Review", "this"]);
  });

  it("stops parsing flags after --", () => {
    const opts = parseArgs(["--", "--not-a-flag", "hello"]);
    assert.deepEqual(opts.promptParts, ["--not-a-flag", "hello"]);
  });
});

describe("ask-gemini AX tree inspection & settle detection", () => {
  it("extracts transcriptScrollRef and prefers response copy buttons over code-block copy buttons", () => {
    const tree = {
      role: "window",
      children: [
        {
          role: "scrollarea",
          ref_id: "@s:sidebar",
          children: [{ role: "outline", name: "사이드바" }],
        },
        {
          role: "scrollarea",
          ref_id: "@s:input",
          children: [{ role: "textfield", name: "임시 채팅에서 질문해 보세요", ref_id: "@s:e3" }],
        },
        {
          role: "scrollarea",
          ref_id: "@s:transcript",
          children: [
            {
              role: "row",
              children: [
                { role: "button", name: "코드 복사", native_id: { value: "copy-button" }, ref_id: "@s:codeCopy" },
                { role: "button", name: "대답 복사", native_id: { value: "copy-button" }, ref_id: "@s:respCopy" },
                { role: "statictext", value: "Visible answer", ref_id: "@s:e6" },
                { role: "statictext", value: "Hidden", states: ["offscreen"], ref_id: "@s:e7" },
              ],
            },
          ],
        },
        { role: "button", name: "새 채팅", ref_id: "@s:e1" },
        { role: "button", name: "임시 채팅", native_id: { value: "tempChat_button" }, ref_id: "@s:e2" },
        { role: "button", name: "제출", native_id: { value: "send_button" }, ref_id: "@s:e4" },
      ],
    };
    const state = inspectGeminiTree(tree);
    assert.equal(state.transcriptScrollRef, "@s:transcript");
    assert.equal(state.textfield?.ref_id, "@s:e3");
    assert.equal(state.isTempChat, true);
    assert.equal(state.copyButtons.length, 1);
    assert.equal(state.copyButtons[0].ref_id, "@s:respCopy");
    assert.equal(isResponseCopyButton({ native_id: { value: "copy-button" }, name: "코드 복사" }), false);
    assert.equal(isResponseCopyButton({ native_id: { value: "copy-button" }, name: "대답 복사" }), true);
    assert.deepEqual(state.visibleTexts, ["Visible answer"]);
  });

  it("requires stopButton absent and copyButtons increased to settle", () => {
    assert.equal(isResponseSettled({ stopButton: { ref_id: "x" }, copyButtons: [{ ref_id: "c1" }] }, 0, true), false);
    assert.equal(isResponseSettled({ stopButton: null, copyButtons: [{ ref_id: "c1" }] }, 1, true), false);
    assert.equal(isResponseSettled({ stopButton: null, copyButtons: [{ ref_id: "c1" }, { ref_id: "c2" }] }, 1, true), true);
  });
});

describe("ask-gemini buildPromptPayload", () => {
  it("attaches local files and appends concise suffix when requested", () => {
    const dir = mkdtempSync(join(tmpdir(), "ask-gemini-test-"));
    try {
      writeFileSync(join(dir, "sample.txt"), "hello world\n", "utf8");
      const out = buildPromptPayload({ prompt: "Check this", files: ["sample.txt"], concise: true, cwd: dir });
      assert.match(out, /^Check this/);
      assert.match(out, /<file path="sample\.txt">\nhello world\n\n<\/file>/);
      assert.ok(out.endsWith(CONCISE_SUFFIX));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
