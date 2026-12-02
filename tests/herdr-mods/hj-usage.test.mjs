import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import * as model from "../../herdr/hj-usage/model.js";
import declaration from "../../herdr/hj-usage/settings.js";
import { createModConfig, expandHome } from "../../herdr/lib/mod-config.js";
import { defaultsOf } from "../../herdr/lib/mod-settings.js";

const defaultAzureServices = defaultsOf(declaration).azure.services;

const { PROVIDERS, ageLabel, begin, due, fail, initialState, parseEnvFile, peak, resetLabel, succeed, summary, usd } = model;

const now = Date.parse("2026-11-27T00:30:00Z");
const provider = (name) => PROVIDERS.find(({ id }) => id === name);
const openrouter = provider("openrouter");
const key = { usage_daily: 0.1, usage_weekly: 3.1, limit: 25, limit_remaining: 20 };
const credits = { total_credits: 100, total_usage: 12 };
const section = openrouter.parse({ key, credits }, now);

test("the provider registry declares the OpenRouter activity destination", () => {
  assert.equal(openrouter.url, "https://openrouter.ai/activity");
});

test("OpenRouter normalizes amounts and keeps calendar week distinct from 7-day usage", () => {
  const { id, tag, rows } = section;
  assert.equal(id, "openrouter");
  assert.equal(tag, null);
  assert.deepEqual(rows, [
    { kind: "amount", label: "Today", amount: 0.1, note: "UTC" },
    { kind: "amount", label: "Week", amount: 3.1, note: "UTC Mon–Sun" },
    { kind: "amount", label: "Balance", amount: 88, of: 100, percent: 12 },
    { kind: "amount", label: "Key limit", amount: 20, of: 25, percent: 20 },
  ]);
});

test("7-day usage adds today to all activity in the six completed UTC days", () => {
  const activity = [
    { date: "2026-11-20", usage: 99 },
    { date: "2026-11-21", usage: 1 },
    { date: "2026-11-26", usage: 2 },
    { date: "2026-11-26", usage: 3 },
    { date: "2026-11-27", usage: 99 },
  ];
  const week = openrouter.parse({ key, activity }, now).rows[1];
  assert.equal(week.label, "7-day");
  assert.equal(week.amount, 6.1);
  assert.equal(openrouter.parse({ key, activity: [] }, now).rows[1].amount, key.usage_daily);
});

test("partial responses still show available rows without inventing a limit or spend", () => {
  assert.deepEqual(openrouter.parse({ credits }, now).rows.map(({ label }) => label), ["Balance"]);
  assert.deepEqual(openrouter.parse({ key: { ...key, limit: null } }, now).rows.map(({ label }) => label), ["Today", "Week"]);
  assert.equal(openrouter.parse({ activity: null }, now), null);
  assert.equal(openrouter.parse({ credits: { total_credits: 0, total_usage: 0 } }, now).rows[0].percent, undefined);
});

test("provider state ignores old generations; retries wait without renewing last success", () => {
  const idle = initialState();
  const { pollMs, staleMs } = openrouter;
  assert.equal(due(idle, now, pollMs), true);
  const loading = begin(idle, now);
  assert.equal(due(loading, now + 59_999, pollMs), false);
  assert.equal(due(loading, now + 60_000, pollMs), true);
  const ready = succeed(loading, loading.gen, section, now);
  assert.equal(due(ready, now + pollMs - 1, pollMs), false);
  assert.equal(due(ready, now + pollMs, pollMs), true);

  const retryAt = now + staleMs;
  const retry = begin(ready, retryAt);
  assert.strictEqual(succeed(retry, loading.gen, null, retryAt), retry);
  assert.strictEqual(fail(retry, loading.gen, "failed"), retry);
  const failed = fail(retry, retry.gen, "failed");
  assert.equal(failed.phase, "failed");
  assert.equal(failed.at, now);
  assert.strictEqual(failed.section, section);
  assert.equal(due(failed, retryAt + pollMs - 1, pollMs), false);
  assert.equal(due(failed, retryAt + pollMs, pollMs), true);
  const rate = fail(retry, retry.gen, "rate");
  assert.strictEqual(rate.section, section);
  assert.equal(due(rate, retryAt + 2 * pollMs - 1, pollMs), false);
  assert.equal(due(rate, retryAt + 2 * pollMs, pollMs), true);
  assert.equal(due(rate, retryAt + 30 * 60_000, 20 * 60_000), true);
  const missing = fail(retry, retry.gen, "missing");
  assert.equal(missing.section, null);
  assert.equal(missing.at, null);
  assert.equal(due(missing, retryAt + 30 * 60_000 - 1, pollMs), false);
  assert.equal(due(missing, retryAt + 30 * 60_000, pollMs), true);
});

test("stale ratios remain in the tooltip, but cannot set the gauge peak", () => {
  const loading = begin(initialState(), now);
  const states = { openrouter: succeed(loading, loading.gen, section, now) };
  assert.equal(peak(states, now), 20);
  assert.equal(summary(states, now), "Usage limits · OpenRouter 20% used");
  assert.equal(peak(states, now + openrouter.staleMs), null);
  assert.equal(summary(states, now + openrouter.staleMs), "Usage limits · OpenRouter 20% · 15m ago");
  assert.equal(summary(states, now + 120 * 60_000), "Usage limits · OpenRouter 20% · 2h ago");
  states.openrouter = succeed(loading, loading.gen, openrouter.parse({ key: { usage_daily: 200 } }, now), now);
  assert.equal(peak(states, now), null);
});

test("formats time and credit figures; dotenv is parsed, never evaluated", () => {
  assert.equal(usd(0), "$0.00");
  assert.equal(usd(0.001), "<$0.01");
  assert.equal(usd(-1.2), "−$1.20");
  assert.equal(ageLabel(null, now), "");
  assert.equal(ageLabel(now - 120_000, now), "2m ago");
  assert.equal(resetLabel(new Date(now + 3_601_000).toISOString(), now), "Resets in 1h 1m");
  assert.equal(resetLabel(now, now), "Reset due");

  const text = "# Example\r\nOTHER=x\r\nexport OPENROUTER_API_KEY = 'fake#key' # note\r\nLAST=example # ignored\r\n";
  assert.equal(parseEnvFile(text, "OPENROUTER_API_KEY"), "fake#key");
  assert.equal(parseEnvFile(text, "LAST"), "example");
  assert.equal(parseEnvFile(text, "OPENROUTER"), null);
  assert.equal(parseEnvFile('TOKEN="$(run)"', "TOKEN"), "$(run)");
  assert.equal(parseEnvFile('TOKEN="unterminated', "TOKEN"), null);
});

test("Claude keeps both quota windows and parses ISO resets", () => {
  const resets_at = "2026-11-27T04:30:00Z";
  const claude = provider("claude");
  const actual = claude.parse({ five_hour: { utilization: 0, resets_at }, seven_day: { utilization: 62.5 } }, now);
  assert.equal(claude.url, "https://claude.ai/settings/usage");
  assert.deepEqual(actual.rows, [
    { kind: "percent", label: "5-hour", percent: 0, note: null, resetAt: Date.parse(resets_at) },
    { kind: "percent", label: "7-day", percent: 62.5, note: null },
  ]);
  const withFable = claude.parse({
    five_hour: { utilization: 33, resets_at },
    seven_day: { utilization: 78, resets_at },
    limits: [
      { kind: "session", group: "session", percent: 33, resets_at, scope: null },
      { kind: "weekly_all", group: "weekly", percent: 78, resets_at, scope: null },
      { kind: "weekly_scoped", group: "weekly", percent: 98, resets_at, scope: { model: { id: null, display_name: "Fable" }, surface: null } },
    ],
  }, now);
  assert.deepEqual(withFable.rows, [
    { kind: "percent", label: "5-hour", percent: 33, note: null, resetAt: Date.parse(resets_at) },
    { kind: "percent", label: "7-day", percent: 78, note: null, resetAt: Date.parse(resets_at) },
    { kind: "percent", label: "7-day", percent: 98, note: "Fable", resetAt: Date.parse(resets_at) },
  ]);
  assert.equal(claude.parse({ five_hour: { utilization: null } }, now), null);
});

test("Codex distinguishes window length, normalizes relative and absolute resets, and sanitizes plan", () => {
  const codex = provider("codex");
  const data = { plan_type: "plus", rate_limit: {
    primary_window: { limit_window_seconds: 604800, percent_left: 25, reset_at: now / 1000 + 86_400 },
    secondary_window: { limit_window_seconds: 18000, used_percent: 35, reset_after_seconds: 7200 },
  } };
  const actual = codex.parse(data, now);
  assert.equal(actual.tag, "Plus");
  assert.deepEqual(actual.rows.map(({ label, percent, resetAt }) => [label, percent, resetAt]), [
    ["5-hour", 35, now + 7_200_000], ["7-day", 75, now + 86_400_000],
  ]);
  assert.equal(codex.parse({ ...data, plan_type: "arbitrary-raw-value" }, now).tag, null);
  assert.equal(codex.parse({}, now), null);
});

test("Antigravity parses only quota lines and converts percent left to percent used", () => {
  const raw = { text: [
    "Signed in as ignored@example.com",
    "Claude and GPT models\tWeekly Limit Remaining\t100%\t1970-01-01T00:00:00Z",
    "Gemini Models\tFive Hour Limit Remaining\t79%\t2026-11-27T04:30:00Z",
  ].join("\n") };
  const agy = provider("antigravity");
  assert.deepEqual(agy.parse(raw, now).rows, [
    { kind: "percent", label: "5-hour", percent: 21, note: "Gemini", resetAt: Date.parse("2026-11-27T04:30:00Z") },
    { kind: "percent", label: "7-day", percent: 0, note: "Claude/GPT" },
  ]);
  assert.equal(agy.parse({ text: "Not signed in" }, now), null);
});

test("OpenCode Go is optional and shows only present rolling, weekly, and monthly windows", () => {
  const opencode = provider("opencode");
  const data = { go: { rolling: { percent: 100, limited: true, resetsAt: now + 60_000 }, monthly: { percent: 7 } } };
  assert.deepEqual(opencode.parse({ data }, now), { id: "opencode", tag: "Limited", rows: [
    { kind: "percent", label: "Rolling", percent: 100, note: null, resetAt: now + 60_000 },
    { kind: "percent", label: "Monthly", percent: 7, note: null },
  ] });
  assert.equal(opencode.parse({ data: { go: null } }, now), null);
});

test("last-success cache serializes normalized values, ignores secrets and restores its age", () => {
  const token = "fake-auth-token-should-not-persist";
  const open = begin(initialState(), now);
  const ready = succeed(open, open.gen, { ...section, raw: { token }, rows: section.rows.map((r) => ({ ...r, token })) }, now);
  const failed = fail(begin(ready, now + 60_000), now + 60_000, token);
  const json = model.encodeCache({ openrouter: failed });
  assert.equal(json.includes(token), false);
  const stored = model.restoreCache(json, now + 1);
  assert.deepEqual(stored, { openrouter: { phase: "ready", section, at: now, error: null, gen: 0 } });
  assert.equal(due(stored.openrouter, now + 1, openrouter.pollMs), false);
  assert.equal(peak(stored, now + openrouter.staleMs), null);
  assert.deepEqual(model.restoreCache("invalid", now), {});
  assert.deepEqual(model.restoreCache(json, now - 1), {});
  assert.ok(model.restoreCache(json, now + 7 * 86_400_000).openrouter);
  assert.deepEqual(model.restoreCache(json, now + 7 * 86_400_000 + 1), {});
});

const response = (data) => ({ ok: true, json: async () => data });
const openrouterFixture = (url) => response({ data: url.endsWith("/key") ? key : credits });
const dotenvAndConfig = async (path) => path.endsWith("config.json") ? null : "OPENROUTER_API_KEY=fake";
const hostTurn = () => new Promise((resolve) => setImmediate(resolve));

async function viewHarness({ providers = [openrouter], storage = new Map(), readTextFile = dotenvAndConfig,
  fetch = openrouterFixture, exec = () => assert.fail("OpenRouter does not spawn a process") } = {}) {
  const source = await readFile(new URL("../../herdr/hj-usage/main.js", import.meta.url), "utf8");
  const reader = createModConfig({ settings: declaration, home: () => "/test", exec, readTextFile, onLoadError() {} });
  const snapshot = await reader.loadSafe();
  const jobs = [], timers = [], clicks = new Map(), urls = [], labels = [];
  let nowMs = now, visible = true;
  const cx = {
    spawn(fn) { jobs.push(fn(cx)); }, notify() {}, open_url(url) { urls.push(url); },
    timer: { after(delay, callback) {
      const timer = { delay, callback, cancelled: false, cancel() { this.cancelled = true; } };
      timers.push(timer);
      return timer;
    } },
  };
  function element() {
    let id;
    const el = new Proxy({}, { get(_, method) {
      if (method === "when") return (enabled, fn) => enabled ? fn(el) : el;
      if (method === "id") return (value) => { id = value; return el; };
      if (method === "on_click") return (fn) => { clicks.set(id, fn); return el; };
      if (method === "child") return (node) => { if (typeof node === "string") labels.push(node); return el; };
      return () => el;
    } });
    return el;
  }
  // As in hj-menu.test, inject the native host stand-ins around the actual view.
  const Usage = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\nUsage", {
    ...model, PROVIDERS: providers, expandHome, declaration, defaultsOf, View: class {}, Date: { now: () => nowMs },
    createModConfig: () => ({
      isCurrent: () => true,
      mount(_view, cx, options) { options.onConfig(snapshot); options.onChange(snapshot, cx); }, wake() {}, unmount() {},
    }),
    watchFolder() {},
    div: element, svg: element, v_flex: element, h_flex: element, Popover: { new: element },
    checking: () => false, props: () => ({ part: "status" }), theme: () => ({}),
    window: Object.assign(() => ({ visible, platform: "macos" }), { viewport_size: () => ({ height: 820 }) }),
    localStorage: { getItem: (key) => storage.get(key), setItem: (key, value) => storage.set(key, value) },
    nextCommand: () => new Promise(() => {}), home: () => "/test", notify: () => {}, exec, readTextFile, fetch,
  });
  return { view: new Usage(), cx, jobs, timers, clicks, urls, storage, labels,
    advance: (ms) => { nowMs += ms; }, setVisible(value) { visible = value; } };
}

test("the Herdr view is dormant until opened and stops its tick when closed", async () => {
  const { view, cx, jobs, timers, clicks, urls, storage, advance } = await viewHarness();
  const stats = () => ({ ...view.stats });
  view.init();
  assert.equal(jobs.length, 0);
  view.render(cx);
  assert.equal(jobs.length, 1, "the render only opens an event inbox");
  assert.equal(timers.length, 0);
  assert.deepEqual(stats(), { fetch: 0, exec: 0, read: 0, cacheReads: 0, cacheWrites: 0, panelBuilds: 0, ticks: 0 });

  view.setOpen(true, cx);
  await jobs[1];
  view.render(cx);
  const opened = { fetch: 2, exec: 0, read: 1, cacheReads: 1, cacheWrites: 1, panelBuilds: 1, ticks: 0 };
  assert.deepEqual(stats(), opened);
  assert.ok(storage.size, "successful usage got cached");
  clicks.get("usage-link-openrouter")(null, cx);
  assert.deepEqual(urls, ["https://openrouter.ai/activity"]);
  assert.deepEqual(stats(), opened);
  assert.equal(timers[0].delay, 30_000);

  advance(30_000);
  timers[0].callback(cx);
  assert.equal(view.stats.ticks, 1);
  assert.equal(view.stats.fetch, 2);
  view.setOpen(false, cx);
  assert.equal(timers[1].cancelled, true);
  const closed = stats();
  view.setOpen(true, cx);
  assert.deepEqual(stats(), closed, "a reopen inside 60 seconds starts no new IO");
  view.setOpen(false, cx);
  assert.equal(timers[2].cancelled, true);
  advance(120_000);
  timers[1].callback(cx); // even a callback already queued at close cannot do work
  view.render(cx);
  assert.deepEqual(stats(), closed);
});

test("OpenCode Go retains cached limits on failure but clears them when no longer subscribed", async () => {
  const opencode = provider("opencode");
  const section = opencode.parse({ data: { go: { monthly: { percent: 75 } } } }, now);
  const key = "usage-sections-v1";
  const cache = model.encodeCache({ opencode: { section, at: now - opencode.pollMs } });
  for (const body of [{ data: { go: null } }, { location: { directory: "/test" }, data: null }, { data: {} }, {}]) {
    const storage = new Map([[key, cache]]);
    let result = { code: 1, stdout: "" };
    const { view, cx, jobs, advance } = await viewHarness({ providers: [opencode], storage, exec: async () => result });
    view.init();
    view.setOpen(true, cx);
    await jobs[0];
    assert.equal(view.states.opencode.error, "failed");
    assert.deepEqual(view.states.opencode.section, section);
    assert.equal(storage.get(key), cache);
    view.setOpen(false, cx);

    result = { code: 0, stdout: JSON.stringify(body) };
    advance(opencode.pollMs);
    view.setOpen(true, cx);
    await jobs[1];
    assert.equal(view.states.opencode.error, "missing");
    assert.equal(view.states.opencode.section, null);
    const missingAt = now + opencode.pollMs;
    const nextAttempt = missingAt + 30 * 60_000;
    assert.equal(due(view.states.opencode, nextAttempt - 1, opencode.pollMs), false);
    assert.equal(due(view.states.opencode, nextAttempt, opencode.pollMs), true);
    assert.deepEqual(model.restoreCache(storage.get(key), missingAt), {});
  }
});

test("60-second watchdog retries only a stuck provider and ignores its late generation", async () => {
  const blocked = [];
  const claude = provider("claude");
  const { view, cx, jobs, timers, storage, advance } = await viewHarness({ providers: [openrouter, claude],
    exec: async () => ({ code: 0, stdout: '{"claudeAiOauth":{"accessToken":"stub"}}' }),
    fetch: async (url) => {
      if (url.includes("anthropic.com")) return response({ five_hour: { utilization: 62 } });
      if (blocked.length < 2) return new Promise((resolve) => blocked.push({ url, resolve }));
      return openrouterFixture(url);
    },
  });
  view.init();
  view.setOpen(true, cx);
  await hostTurn();
  assert.equal(blocked.length, 2);
  assert.equal(view.states.claude.phase, "ready");
  assert.equal(view.states.openrouter.phase, "loading");
  const oldGen = view.states.openrouter.gen;
  advance(30_000);
  timers[0].callback(cx);
  assert.equal(jobs.length, 1, "before the deadline, do not start a second request");
  assert.ok(model.restoreCache(storage.get("usage-sections-v1"), now + 30_000).claude,
    "a hung provider does not block another provider's cache write");
  advance(30_000);
  timers[1].callback(cx);
  await jobs[1];
  const newer = view.states.openrouter;
  assert.notEqual(newer.gen, oldGen);
  assert.equal(newer.phase, "ready");
  for (const { url, resolve } of blocked) {
    resolve(response({ data: url.endsWith("/key") ? { ...key, usage_daily: 999 } : credits }));
  }
  await jobs[0];
  assert.strictEqual(view.states.openrouter, newer);
  assert.equal(view.stats.fetch, 5, "two OpenRouter requests retried, not the Claude request");
});

test("close then immediate reopen recovers both providers without rereading settings", async () => {
  let releaseCredential;
  const credential = new Promise((resolve) => { releaseCredential = resolve; });
  const io = [];
  const { view, cx, jobs } = await viewHarness({ providers: [openrouter, provider("codex")],
    readTextFile(path) {
      io.push(path);
      if (path.endsWith("config.json")) return null;
      if (path.endsWith("auth.json")) return '{"tokens":{"access_token":"stub"}}';
      return credential;
    },
    fetch: async (url) => url.includes("chatgpt.com")
      ? response({ rate_limit: { primary_window: { used_percent: 10 } } }) : openrouterFixture(url),
  });
  view.init();
  view.setOpen(true, cx);
  await hostTurn();
  view.setOpen(false, cx);
  view.setOpen(true, cx);
  releaseCredential("OPENROUTER_API_KEY=fake");
  await jobs[0];
  await Promise.all(jobs.slice(1));
  assert.equal(view.states.openrouter.phase, "ready");
  assert.equal(view.states.codex.phase, "ready");
  assert.equal(io.filter((path) => path.endsWith("config.json")).length, 1);
  assert.equal(view.stats.read, io.length - 1, "provider stats exclude the settings snapshot");
  assert.equal(view.stats.fetch, 3);
});

test("remembers the working CLI route and does not reread broken config on manual refresh", async () => {
  const calls = [];
  const { view, cx, jobs, clicks, advance } = await viewHarness({ providers: [provider("antigravity")],
    readTextFile: async () => 'broken-json-containing-private-config',
    exec: async (command) => {
      calls.push(command);
      if (command === "agy") throw new Error("No such file or directory (os error 2)");
      return { code: 0, stdout: "Gemini Models\tFive Hour Limit Remaining\t79%" };
    },
  });
  view.init();
  view.setOpen(true, cx);
  await jobs[0];
  assert.equal(view.states.antigravity.phase, "ready");
  view.render(cx);
  const click = clicks.get("usage-refresh");
  click(null, cx);
  await jobs.at(-1);
  assert.deepEqual(calls, ["agy", "/test/.local/bin/mise", "/test/.local/bin/mise"]);
  assert.equal(view.stats.read, 0);
  click(null, cx);
  assert.equal(calls.length, 3);
  advance(10_000);
  click(null, cx);
  await jobs.at(-1);
  assert.equal(calls.length, 4);
  view.setOpen(false, cx);
  advance(10_000);
  click(null, cx);
  assert.equal(calls.length, 4, "even a stale refresh callback cannot work after close");
});

test("a CLI timeout does not trigger a second launch through mise", async () => {
  const { view, cx, jobs } = await viewHarness({ providers: [provider("antigravity")],
    exec: async () => { throw new Error("Failed to start: execution timed out"); },
  });
  view.init();
  view.setOpen(true, cx);
  await jobs[0];
  assert.equal(view.stats.exec, 1);
  assert.equal(view.states.antigravity.error, "failed");
});

test("auth failure without a cache still shows a fixed sign-in hint without backend text", async () => {
  const { view, cx, jobs, labels } = await viewHarness({ providers: [provider("claude")],
    exec: async () => ({ code: 0, stdout: '{"claudeAiOauth":{"accessToken":"stub"}}' }),
    fetch: async () => ({ ok: false, status: 401, json: () => assert.fail("error body must not be read") }),
  });
  view.init();
  view.setOpen(true, cx);
  await jobs[0];
  view.render(cx);
  assert.equal(view.states.claude.error, "auth");
  assert.ok(labels.includes("Claude"));
  assert.ok(labels.includes("Sign in with Claude Code"));
  assert.equal(view.stats.cacheWrites, 0);
});

test("hidden windows stop the tick and resume only while the panel stays open", async () => {
  const { view, cx, jobs, timers, advance, setVisible } = await viewHarness();
  view.init();
  setVisible(false);
  view.setOpen(true, cx);
  assert.equal(view.stats.cacheReads, 0);
  assert.equal(timers.length, 0);
  setVisible(true);
  view.render(cx);
  await jobs[1];
  assert.equal(view.stats.fetch, 2);
  setVisible(false);
  advance(30_000);
  timers[0].callback(cx);
  assert.equal(view.stats.ticks, 0);
  assert.equal(timers.length, 1);
  setVisible(true);
  view.render(cx);
  assert.equal(timers.length, 2);
  assert.equal(view.stats.fetch, 2);
});

const creditUsage = (count) => ({ plan_type: "prolite", rate_limit: { primary_window: { used_percent: 90 } },
  rate_limit_reset_credits: { available_count: count } });

test("Codex banked count comes only from usage and is not cached", () => {
  const codex = provider("codex");
  for (const count of [undefined, 0, -1, "4", 1.5]) assert.equal(codex.parse(creditUsage(count), now).banked, undefined);
  const section = codex.parse(creditUsage(4), now);
  assert.equal(section.banked, 4);
  const cached = model.encodeCache({ codex: { section, at: now } });
  assert.equal(model.restoreCache(cached, now).codex.section.banked, undefined);
});

test("Codex reset row and title open the same usage page; each refresh makes one GET and no POST", async () => {
  const calls = [];
  let count = 4;
  const { view, cx, jobs, clicks, labels, urls } = await viewHarness({ providers: [provider("codex")],
    readTextFile: async (path) => path.endsWith("auth.json") ? '{"tokens":{"access_token":"stub"}}' : null,
    fetch: async (url, options) => {
      calls.push([options.method ?? "GET", url]);
      return response(creditUsage(count));
    },
  });
  const getUsage = ["GET", "https://chatgpt.com/backend-api/wham/usage"];
  view.init();
  view.render(cx);
  assert.deepEqual(calls, []);
  view.setOpen(true, cx);
  await jobs[1];
  view.render(cx);
  assert.deepEqual(calls, [getUsage]);
  assert.equal(labels.filter((label) => label === "4 banked resets").length, 1);
  assert.ok(labels.includes("4"), "the gauge badge shows the count");
  assert.deepEqual([...clicks.keys()].sort(), ["banked-link-codex", "usage-link-codex", "usage-refresh"]);
  clicks.get("banked-link-codex")(null, cx);
  clicks.get("usage-link-codex")(null, cx);
  const usageUrl = "https://chatgpt.com/settings/usage";
  assert.deepEqual(urls, [usageUrl, usageUrl]);
  assert.deepEqual(calls, [getUsage], "neither link causes provider IO");
  count = 0;
  clicks.get("usage-refresh")(null, cx);
  await jobs[2];
  assert.deepEqual(calls, [getUsage, getUsage]);
  labels.length = 0;
  view.render(cx);
  assert.equal(labels.includes("4 banked resets"), false);
  assert.equal(labels.includes("4"), false);
});

test("Claude checks its app only on click and uses the web URL when the app is missing", async () => {
  for (const launchCode of [0, 1]) {
    const appCalls = [];
    const { view, cx, jobs, clicks, urls } = await viewHarness({ providers: [provider("claude")],
      exec: async (command, args) => {
        if (command === "/usr/bin/security") return { code: 0, stdout: '{"claudeAiOauth":{"accessToken":"stub"}}' };
        appCalls.push([command, ...args]);
        return { code: launchCode };
      },
      fetch: async () => response({ five_hour: { utilization: 12 } }),
    });
    view.init();
    view.render(cx);
    assert.equal(view.stats.exec, 0);
    view.setOpen(true, cx);
    await jobs[1];
    view.render(cx);
    assert.deepEqual(appCalls, []);
    clicks.get("usage-link-claude")(null, cx);
    await jobs[2];
    assert.deepEqual(appCalls, [["/usr/bin/open", "-b", "com.anthropic.claudefordesktop", "claude://claude.ai/settings/usage"]]);
    assert.deepEqual(urls, launchCode === 0 ? [] : ["https://claude.ai/settings/usage"]);
    assert.equal(view.stats.fetch, 1);
  }
});

test("Microsoft AI parses daily Azure Cost Management rows across month boundaries and currencies", () => {
  const azure = provider("azure");
  const dec2 = Date.parse("2026-12-02T12:00:00Z");
  assert.deepEqual(model.azureQueryWindow(dec2), {
    from: "2026-11-26", to: "2026-12-02", today: "2026-12-02", sevenDaysAgo: "2026-11-26", monthStart: "2026-12-01",
  });
  const parsed = azure.parse({
    query: {
      properties: {
        columns: [
          { name: "PreTaxCost", type: "Number" },
          { name: "UsageDate", type: "Number" },
          { name: "Currency", type: "String" },
        ],
        rows: [
          [1.25, 20261125, "USD"], // outside 7-day and December
          [2.5, 20261128, "USD"],  // inside 7-day, outside December
          [3.1, 20261201, "USD"],  // inside 7-day and December
          [0.4, "2026-12-02T00:00:00Z", "USD"], // today
        ],
      },
    },
  }, dec2);
  assert.equal(azure.url, "https://portal.azure.com/#view/Microsoft_Azure_CostManagement/Menu/~/costanalysis");
  assert.deepEqual(parsed, {
    id: "azure",
    tag: null,
    rows: [
      { kind: "amount", label: "Today", amount: 0.4, currency: "USD", note: "UTC" },
      { kind: "amount", label: "7-day", amount: 6.0, currency: "USD", note: "UTC" },
      { kind: "amount", label: "Month", amount: 3.5, currency: "USD", note: "UTC" },
    ],
  });

  const krw = azure.parse({
    allServices: true,
    query: {
      properties: {
        columns: [{ name: "Cost", type: "Number" }, { name: "UsageDate", type: "Number" }, { name: "Currency", type: "String" }],
        rows: [[1450.4, 20261202, "KRW"]],
      },
    },
  }, dec2);
  assert.equal(krw.tag, "All");
  assert.equal(model.money(krw.rows[0].amount, krw.rows[0].currency), "₩1,450");
  assert.equal(model.money(0.4, "KRW"), "<₩1");
  assert.equal(model.money(12.5, "EUR"), "€12.50");
  assert.equal(model.money(3.2, "SGD"), "3.20 SGD");
  const restored = model.restoreCache(model.encodeCache({ azure: { section: krw, at: dec2 } }), dec2);
  assert.equal(restored.azure.section.rows[0].currency, "KRW");

  const zero = azure.parse({ properties: { columns: [{ name: "PreTaxCost" }, { name: "UsageDate" }], rows: [] } }, dec2);
  assert.deepEqual(zero.rows.map((r) => r.amount), [0, 0, 0]);
  assert.equal(azure.parse({ properties: {} }, dec2), null);
});

test("Microsoft AI uses az CLI when the default credentials file is absent and filters Cognitive Services", async () => {
  const requests = [];
  const execCalls = [];
  const reads = [];
  const { view, cx, jobs, clicks, urls, labels } = await viewHarness({ providers: [provider("azure")],
    readTextFile: async (path) => { reads.push(path); return null; },
    exec: async (command, args) => {
      execCalls.push([command, ...args]);
      return { code: 0, stdout: JSON.stringify({ accessToken: "az-tok", subscription: "sub-123" }) };
    },
    fetch: async (url, options) => {
      requests.push({ url, method: options.method, auth: options.headers.Authorization, body: JSON.parse(options.body) });
      return response({
        properties: {
          columns: [{ name: "PreTaxCost" }, { name: "UsageDate" }, { name: "Currency" }],
          rows: [[0.5, 20261127, "USD"], [1.5, 20261122, "USD"]],
        },
      });
    },
  });
  view.init();
  view.setOpen(true, cx);
  await jobs[0];
  view.render(cx);
  assert.deepEqual(reads, ["/test/.herdr/hj-usage/config.json", "/test/.config/sops-nix/secrets/rendered/env/AZURE_COST.env"]);
  assert.deepEqual(execCalls, [["az", "account", "get-access-token", "--resource", "https://management.azure.com/", "--output", "json"]]);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].method, "POST");
  assert.equal(requests[0].url, "https://management.azure.com/subscriptions/sub-123/providers/Microsoft.CostManagement/query?api-version=2023-11-01");
  assert.equal(requests[0].auth, "Bearer az-tok");
  assert.deepEqual(requests[0].body.dataset.filter, { dimensions: { name: "ServiceName", operator: "In", values: defaultAzureServices } });
  assert.ok(defaultAzureServices.includes("Foundry Tools"));
  assert.ok(defaultAzureServices.includes("Foundry Models"));
  assert.deepEqual(requests[0].body.timePeriod, { from: "2026-11-01T00:00:00Z", to: "2026-11-27T23:59:59Z" });
  assert.ok(labels.includes("Microsoft AI"));
  assert.ok(labels.includes("$0.50"));
  assert.ok(labels.includes("$2.00"));
  clicks.get("usage-link-azure")(null, cx);
  assert.deepEqual(urls, ["https://portal.azure.com/#view/Microsoft_Azure_CostManagement/Menu/~/costanalysis"]);
});

test("Microsoft AI supports Service Principal dotenv credentials and custom scope/services", async () => {
  const requests = [];
  const { view, cx, jobs, labels } = await viewHarness({ providers: [provider("azure")],
    readTextFile: async (path) => {
      if (path.endsWith("config.json")) {
        return JSON.stringify({ azure: { credentialsFile: "~/azure.env", scope: "/subscriptions/sub-9/resourceGroups/ai-rg", services: [] } });
      }
      if (path === "/test/azure.env") {
        return "AZURE_TENANT_ID=tenant-1\nAZURE_CLIENT_ID=client-1\nAZURE_CLIENT_SECRET=secret-1\n";
      }
      return null;
    },
    exec: () => assert.fail("Service Principal auth must not invoke az CLI"),
    fetch: async (url, options) => {
      requests.push({ url, method: options.method, body: options.body });
      if (url.includes("login.microsoftonline.com")) return response({ access_token: "sp-tok" });
      return response({
        properties: {
          columns: [{ name: "PreTaxCost" }, { name: "UsageDate" }, { name: "Currency" }],
          rows: [[4200, 20261127, "KRW"]],
        },
      });
    },
  });
  view.init();
  view.setOpen(true, cx);
  await jobs[0];
  view.render(cx);
  assert.equal(requests.length, 2);
  assert.equal(requests[0].url, "https://login.microsoftonline.com/tenant-1/oauth2/v2.0/token");
  assert.equal(requests[1].url, "https://management.azure.com/subscriptions/sub-9/resourceGroups/ai-rg/providers/Microsoft.CostManagement/query?api-version=2023-11-01");
  assert.equal(JSON.parse(requests[1].body).dataset.filter, undefined);
  assert.ok(labels.includes("All"));
  assert.ok(labels.includes("₩4,200"));
});

test("Microsoft AI uses the default dotenv with SP keys but does not fall back if an override is absent", async () => {
  const defaultPath = "/test/.config/sops-nix/secrets/rendered/env/AZURE_COST.env";
  for (const override of [false, true]) {
    const reads = [], requests = [], commands = [];
    const { view, cx, jobs } = await viewHarness({ providers: [provider("azure")],
      readTextFile: async (path) => {
        reads.push(path);
        if (path.endsWith("config.json")) return override ? '{"azure":{"credentialsFile":"~/missing.env"}}' : null;
        if (path === defaultPath) return "AZURE_TENANT_ID=tenant-1\nAZURE_CLIENT_ID=client-1\nAZURE_CLIENT_SECRET=test-only\nAZURE_SUBSCRIPTION_ID=sub-1\n";
        return null;
      },
      exec: async (command) => { commands.push(command); return { code: 1 }; },
      fetch: async (url) => {
        requests.push(url);
        if (url.endsWith("/token")) return response({ access_token: "sp-token" });
        return response({ properties: { columns: [{ name: "PreTaxCost" }, { name: "UsageDate" }], rows: [] } });
      },
    });
    view.init();
    view.setOpen(true, cx);
    await jobs[0];
    assert.equal(reads.at(-1), override ? "/test/missing.env" : defaultPath);
    assert.deepEqual(commands, []);
    if (override) {
      assert.equal(view.states.azure.error, "auth");
      assert.deepEqual(requests, []);
    } else {
      assert.equal(requests.length, 2);
      assert.match(requests[0], /^https:\/\/login\.microsoftonline\.com\//);
    }
  }
});

test("Microsoft AI shows Sign in with Azure when unauthenticated and fails without retry on az timeout", async () => {
  const missing = await viewHarness({ providers: [provider("azure")],
    readTextFile: async () => null,
    exec: async () => { throw new Error("No such file or directory (os error 2)"); },
  });
  missing.view.init();
  missing.view.setOpen(true, missing.cx);
  await missing.jobs[0];
  missing.view.render(missing.cx);
  assert.equal(missing.view.states.azure.error, "auth");
  assert.ok(missing.labels.includes("Microsoft AI"));
  assert.ok(missing.labels.includes("Sign in with Azure"));

  const timedOut = await viewHarness({ providers: [provider("azure")],
    readTextFile: async () => null,
    exec: async () => { throw new Error("Failed to start: execution timed out"); },
  });
  timedOut.view.init();
  timedOut.view.setOpen(true, timedOut.cx);
  await timedOut.jobs[0];
  assert.equal(timedOut.view.stats.exec, 1);
  assert.equal(timedOut.view.states.azure.error, "failed");

  const badScope = await viewHarness({ providers: [provider("azure")],
    readTextFile: async (path) => path.endsWith("config.json")
      ? JSON.stringify({ azure: { scope: "subscriptions/../evil" } })
      : null,
    exec: async () => ({ code: 0, stdout: JSON.stringify({ accessToken: "tok", subscription: "sub-1" }) }),
  });
  badScope.view.init();
  badScope.view.setOpen(true, badScope.cx);
  await badScope.jobs[0];
  assert.equal(badScope.view.states.azure.error, "auth");
});
