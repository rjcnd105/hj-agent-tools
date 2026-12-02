import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { parseSettings } from "../../herdr/lib/mod-settings.js";

const source = await readFile(new URL("../../herdr/lib/hj-config.js", import.meta.url));
const { HJ_CONFIG, clickName, matchesAny, modifiersMatch, openInApp, patternError } =
  await import(`data:text/javascript;base64,${source.toString("base64")}`);

const validate = (raw) => parseSettings(HJ_CONFIG.settings, raw);

test("the declaration leaves the browser unset, turns Option-click on, and cleans keys and patterns", () => {
  assert.deepEqual(validate({}),
    { links: { browser: "", agentsClick: true, agentsModifiers: ["alt"], patterns: [] } });
  assert.deepEqual(
    validate({ links: { browser: "  Safari ", agentsClick: false, agentsModifiers: ["platform", "fn", "control", "control"],
      patterns: [" localhost ", "", 3, "localhost", "dev\\."] }, other: 1 }),
    { links: { browser: "Safari", agentsClick: false, agentsModifiers: ["control", "platform"], patterns: ["localhost", "dev\\."] } },
  );
  assert.deepEqual(validate({ links: { browser: " ", agentsClick: "yes", agentsModifiers: "alt", patterns: "x" } }).links,
    { browser: "", agentsClick: true, agentsModifiers: ["alt"], patterns: [] });
  // No keys is a choice (a plain click), not a missing setting.
  assert.deepEqual(validate({ links: { agentsModifiers: [] } }).links.agentsModifiers, []);
});

test("modifiersMatch wants exactly the chosen keys and ignores Fn", () => {
  const click = (held) => ({ shift: false, control: false, alt: false, platform: false, function: false, ...held });
  assert.equal(modifiersMatch(["alt"], click({ alt: true })), true);
  assert.equal(modifiersMatch(["alt"], click({ alt: true, function: true })), true);
  assert.equal(modifiersMatch(["alt"], click({ alt: true, shift: true })), false);
  assert.equal(modifiersMatch(["alt", "shift"], click({ alt: true })), false);
  assert.equal(modifiersMatch(["control", "platform"], click({ control: true, platform: true })), true);
  assert.equal(modifiersMatch([], click({})), true);
  assert.equal(modifiersMatch([], click({ platform: true })), false);
  assert.equal(modifiersMatch(["alt"], undefined), false);
  assert.equal(clickName(["shift", "alt"]), "Option-Shift-click");
  assert.equal(clickName([]), "Click");
});

test("matchesAny is case-insensitive and skips patterns that don't compile", () => {
  assert.equal(matchesAny(["^https?://localhost"], "HTTP://LOCALHOST:3000/"), true);
  assert.equal(matchesAny(["("], "http://localhost"), false);
  assert.equal(matchesAny(["(", "example\\.com"], "https://example.com/a"), true);
  assert.equal(matchesAny([], "https://example.com"), false);
  assert.equal(patternError("^https://"), null);
  assert.match(patternError("("), /./);
});

test("openInApp runs open -a and reports what open said", async () => {
  const calls = [];
  await openInApp(async (cmd, args) => { calls.push([cmd, args]); return { code: 0, stdout: "", stderr: "" }; },
    "ego lite", "http://localhost:3000");
  assert.deepEqual(calls, [["/usr/bin/open", ["-a", "ego lite", "http://localhost:3000"]]]);
  await assert.rejects(
    openInApp(async () => ({ code: 1, stdout: "", stderr: "Unable to find application named 'nope'\n" }), "nope", "http://x"),
    /Unable to find application named 'nope'/,
  );
});
