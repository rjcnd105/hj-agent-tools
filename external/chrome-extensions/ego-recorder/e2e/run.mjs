// Drives the user's running ego lite in one TaskSpace, so it uses their real profile, data directory,
// and Keychain. It touches only what it creates: its own recording, ledger, cookie, and mock origin.
const EXT_ID = "hacjfebiagkihcmmobkiniihcclmlhpd";

if (typeof taskSpace === "undefined") {
  const { spawnSync } = await import("node:child_process");
  const fs = await import("node:fs");
  const os = await import("node:os");
  const path = await import("node:path");
  const { fileURLToPath } = await import("node:url");
  const self = fileURLToPath(import.meta.url);
  const manifest = path.join(os.homedir(), "Library/Application Support/Google/Chrome/NativeMessagingHosts/com.hj.ego_recorder.json");
  let bin;
  try {
    bin = JSON.parse(fs.readFileSync(manifest, "utf8")).path;
    if (!path.isAbsolute(bin) || !fs.statSync(bin).isFile()) throw new Error("expected an absolute executable path");
    fs.accessSync(bin, fs.constants.X_OK);
  } catch (error) {
    console.error(`PREFLIGHT install the native host before testing.\n  ${manifest}: ${error.message}`);
    process.exit(2);
  }
  console.log("Testing installed native host:", bin);
  const config = {
    root: path.resolve(path.dirname(self), ".."),
    bin,
    idleMs: Number(process.env.E2E_IDLE_MS ?? 65_000),
    env: { HOME: os.homedir(), PATH: process.env.PATH, TMPDIR: os.tmpdir() },
  };
  const source = `globalThis.__e2e = ${JSON.stringify(config)};\n${fs.readFileSync(self, "utf8")}`;
  process.exit(spawnSync("ego-browser", ["nodejs"], { input: source, stdio: ["pipe", "inherit", "inherit"] }).status ?? 1);
}

// The embedded runtime exits on a pending await unless a timer keeps its loop alive.
const keepAlive = setInterval(() => {}, 1000);
const { execFileSync, spawn } = await import("node:child_process");
const fs = await import("node:fs");
const path = await import("node:path");
const { root: ROOT, bin: BIN, idleMs: IDLE_MS, env: childEnv } = globalThis.__e2e;
const { startMock } = await import(path.join(ROOT, "e2e/mock.mjs"));
const DIST = path.join(ROOT, "extension/dist");
const SERVICE = "ego-recorder";
const ONCE_SUFFIX = "#once";
const REC_HOME = path.join(childEnv.HOME, ".local/share/ego-recorder");
const POPUP = `chrome-extension://${EXT_ID}/popup.html`;
const SENSITIVE_KEYS = ["login.username", "login.password", "card.number", "card.exp", "card.cvc"];

const CANARY = {
  email: "canary.user+e2e@example.test",
  password: "C@nary!Pass 77",
  number: "CANARYPANQ4111",
  exp: "EXPCANARYZ",
  cvc: "CVC7Q3",
};

const tmp = fs.mkdtempSync(path.join(childEnv.TMPDIR, "ego-rec-e2e-"));

const failures = [];
const measured = {};
const transcript = [];

function check(condition, message, detail) {
  if (condition) {
    console.log(`PASS ${message}`);
    return;
  }
  failures.push(message);
  console.log(`FAIL ${message}${detail === undefined ? "" : `\n     ${String(detail).slice(0, 2000)}`}`);
}

function egoRecSync(...args) {
  const output = execFileSync(BIN, args, { env: childEnv, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  transcript.push(output);
  return output;
}

function egoRec(args, timeout = 120_000) {
  return new Promise((resolve) => {
    const started = Date.now();
    const child = spawn(BIN, args, { env: childEnv, stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    child.stdout.on("data", (d) => (output += d));
    child.stderr.on("data", (d) => (output += d));
    const timer = setTimeout(() => child.kill("SIGKILL"), timeout);
    child.on("close", (code, signal) => {
      clearTimeout(timer);
      transcript.push(output);
      resolve({ code, signal, output, ms: Date.now() - started });
    });
  });
}

const task = await taskSpace("ego-recorder e2e");
const tab = task.page("p1");
const recordingsBefore = new Set(fs.existsSync(path.join(REC_HOME, "recordings")) ? fs.readdirSync(path.join(REC_HOME, "recordings")) : []);
let mock;
let recordedTabId;
let scriptPath;
let scriptSpace;
let galleryScript;
let galleryScriptSpace;
let historyScriptSpace;
let scope;
let recording = false;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ego lite orders only the windows the user can see on screen; an agent's own space stays off it.
const ONSCREEN_JXA = `ObjC.import("CoreGraphics");
const list = ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly | $.kCGWindowListExcludeDesktopElements, 0));
const ids = [];
for (let i = 0; i < list.count; i++) {
  const w = list.objectAtIndex(i);
  if (ObjC.unwrap(w.objectForKey("kCGWindowLayer")) === 0 && ObjC.unwrap(w.objectForKey("kCGWindowOwnerName")) === "ego lite") ids.push(ObjC.unwrap(w.objectForKey("kCGWindowNumber")));
}
ids.join(",");`;
/** The ids of ego lite's windows on screen, sorted. */
const onscreenWindows = () => execFileSync("osascript", ["-l", "JavaScript", "-e", ONSCREEN_JXA]).toString().trim().split(",").filter(Boolean).sort().join(",");

async function until(probe, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let failure;
  for (;;) {
    try {
      const value = await probe();
      if (value) return value;
      failure = undefined;
    } catch (error) {
      failure = error;
    }
    if (Date.now() >= deadline) throw new Error(`timed out waiting for ${label}${failure ? `: ${failure.message}` : ""}`);
    await sleep(100);
  }
}

const rectOf = (page, selector) =>
  until(
    () =>
      page.evaluate((sel) => {
        const element = document.querySelector(sel);
        if (!element) return null;
        element.scrollIntoView({ block: "center" });
        const r = element.getBoundingClientRect();
        return r.width ? { x: r.x, y: r.y, w: r.width, h: r.height } : null;
      }, selector),
    `element ${selector}`,
  );

async function click(page, selector) {
  const r = await rectOf(page, selector);
  await page.mouse.click(r.x + r.w / 2, r.y + r.h / 2);
}

async function clickAndType(page, selector, text) {
  await click(page, selector);
  await page.keyboard.type(text);
}

/** A cross-origin frame's fields are reachable only by page coordinates, which the mock frame reports. */
async function clickInFrame(page, field) {
  const rects = await until(
    () =>
      page.evaluate(() => {
        document.querySelector("#pg").contentWindow.postMessage("rects", "*");
        return window.__frameRects;
      }),
    "frame field positions",
  );
  const frame = await rectOf(page, "#pg");
  const inner = rects[field];
  await page.mouse.click(frame.x + inner.x + inner.w / 2, frame.y + inner.y + inner.h / 2);
}

const extensionWorkerListed = async () =>
  (await task.cdp("Target.getTargets")).targetInfos.some((t) => t.type === "service_worker" && t.url.includes(EXT_ID));

/** chrome.action.openPopup() needs the frontmost app, so the real popup page runs in a tab, told which tab it targets. */
async function openPopup() {
  const page = await task.newPage();
  await page.goto(`${POPUP}?tab=${recordedTabId}`);
  await until(() => page.evaluate(() => document.querySelector("#record") !== null), "popup render");
  return page;
}

/**
 * Starts recording the test tab and returns the ID the recorder gives this recording. Every later step
 * names that ID, so a recording made elsewhere during the suite can never be compiled or replayed.
 */
async function startOwnRecording(label) {
  const popup = await openPopup();
  await click(popup, "#record[aria-pressed=false]");
  await until(() => popup.evaluate(() => document.querySelector("#record[aria-pressed=true]") !== null), `recording state for ${label}`);
  recording = true;
  const answer = await popup.evaluate(() => chrome.runtime.sendMessage({ to: "state" }));
  await popup.close();
  const rec = answer?.ok && answer.state?.tabId === recordedTabId ? answer.state.rec : undefined;
  if (!rec || recordingsBefore.has(rec)) throw new Error(`${label}: the recorder is not recording the test tab: ${JSON.stringify(answer)}`);
  return rec;
}

/** Throws unless `rec` is the stopped recording this suite started on the mock origin. */
async function ownRecording(popup, rec, label) {
  await until(() => popup.evaluate((id) => document.querySelector(`li[data-rec="${id}"]`) !== null, rec), `${label} in the popup list`, 20_000);
  const meta = JSON.parse(fs.readFileSync(path.join(REC_HOME, "recordings", rec, "meta.json"), "utf8"));
  if (meta.id !== rec || !meta.start_url.startsWith(`${mock.origin}/`)) throw new Error(`${label}: recording ${rec} starts at ${meta.start_url}, not on ${mock.origin}`);
}

const badge = (popup) => popup.evaluate(() => chrome.action.getBadgeText({}));

/** ego lite refuses CDP cookie reads, so the mock clears its own session cookie. */
async function deleteMockCookie() {
  await tab.goto(`${mock.origin}/logout`);
}

/** Types into a form and reports what it showed. A running script closes the form once it sees the flag. */
async function answerForm(page, values) {
  await until(() => page.evaluate(() => document.querySelector("form input") !== null), "form fields");
  const shown = await page.evaluate(() => ({
    names: [...document.querySelectorAll("form input[type=password]")].map((i) => i.name),
    boxes: document.querySelectorAll("form input[type=checkbox]").length,
    focused: document.activeElement?.name,
    text: document.body.innerText,
  }));
  for (const name of shown.names) await clickAndType(page, `[name="${name}"]`, values[name]);
  await page.keyboard.press("Enter");
  shown.done = await until(() => page.evaluate(() => window.__egoRecDone === true).catch(() => true), "form done").catch(() => false);
  return shown;
}

/** A run finished with kept pages hands its space to the user, so later runs number theirs. */
const isSpaceOf = (name, space) => name !== undefined && (space.name === name || space.name.startsWith(`${name} (`));
const isScriptSpace = (space) => isSpaceOf(scriptSpace, space);
const keptSpaces = async () => (await listTaskSpaces()).filter((s) => isScriptSpace(s) && s.ownership === "user");

/** `ego-rec run` works in its own TaskSpace, so the form is reached through that space. */
async function formInScriptSpace(finished) {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (finished()) throw new Error("the command ended without opening a form");
    for (const space of (await listTaskSpaces()).filter((s) => isScriptSpace(s) && s.ownership === "agent")) {
      const form = (await (await taskSpace(space.id)).tabs()).find((t) => t.url.includes("/input.html"));
      if (form) return form.page;
    }
    await sleep(200);
  }
  throw new Error("timed out waiting for the input form");
}

async function runWithForm(args, values) {
  let finished = false;
  const running = egoRec(args).then((result) => {
    finished = true;
    return result;
  });
  const form = await formInScriptSpace(() => finished)
    .then((page) => answerForm(page, values))
    .catch((error) => ({ error: error.message }));
  return { ...(await running), form };
}

function variants(value) {
  const utf8 = Buffer.from(value);
  const b64 = utf8.toString("base64");
  return [
    value,
    value.toLowerCase(),
    encodeURIComponent(value),
    encodeURIComponent(value).replaceAll("%20", "+"),
    b64,
    b64.replace(/=+$/, ""),
    b64.replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, ""),
    JSON.stringify(value).slice(1, -1),
  ];
}

function walk(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const full = path.join(dir, e.name);
    return e.isDirectory() ? walk(full) : [full];
  });
}

function canaryHits(sources) {
  const hits = [];
  for (const [name, bytes] of sources) {
    for (const [label, canary] of Object.entries(CANARY)) {
      for (const variant of new Set(variants(canary))) {
        if (bytes.includes(variant)) hits.push(`${label} as ${JSON.stringify(variant)} in ${name}`);
      }
    }
  }
  return hits;
}

function keychainHasItems() {
  return SENSITIVE_KEYS.some((key) => {
    try {
      execFileSync("security", ["find-generic-password", "-s", SERVICE, "-a", `${scope}/${key}`], { stdio: "ignore" });
      return true;
    } catch {
      return false;
    }
  });
}

async function preflight() {
  const problem = (text) => {
    throw Object.assign(new Error(text), { preflight: true });
  };
  await tab.goto(POPUP).catch(() =>
    problem(`the extension is not loaded in ego lite. At chrome://extensions, load the unpacked folder\n  ${DIST}`),
  );
  await until(() => tab.evaluate(() => document.querySelector("#record") !== null), "popup render");
  await sleep(1000);
  const state = await tab.evaluate(() => ({
    recording: document.querySelector("#record[aria-pressed=true]") !== null,
    message: document.querySelector("#message").hidden ? "" : document.querySelector("#message").innerText,
  }));
  if (state.message) problem(`the popup reports: ${state.message}`);
  if (state.recording) problem("a recording is in progress in ego lite. Stop it first, since the extension records one tab at a time.");
}

async function main() {
  await preflight();

  mock = await startMock();
  scope = new URL(mock.origin).host;
  await tab.goto(`${mock.origin}/login`);
  const lookup = await task.newPage();
  await lookup.goto(POPUP);
  recordedTabId = await lookup.evaluate((origin) => chrome.tabs.query({}).then((tabs) => tabs.find((t) => t.url.startsWith(origin))?.id), mock.origin);
  await lookup.close();
  if (recordedTabId === undefined) throw new Error("chrome.tabs cannot see the TaskSpace tab");

  const rec = await startOwnRecording("the checkout recording");
  const recordingStarted = Date.now();

  await clickAndType(tab, "#email", CANARY.email);
  await clickAndType(tab, "#password", CANARY.password);
  await click(tab, "#login");
  await until(async () => (await tab.evaluate(() => location.pathname + document.readyState)) === "/checkoutcomplete", "checkout page");

  await clickAndType(tab, "#qty", "3");
  await tab.keyboard.press("Tab");
  await tab.keyboard.type("f");
  await until(() => tab.evaluate(() => document.querySelector("#delivery").value === "fast"), "type-ahead on the delivery select");
  await clickInFrame(tab, "cardNumber");
  await tab.keyboard.type(CANARY.number);
  await clickInFrame(tab, "cardExp");
  await tab.keyboard.type(CANARY.exp);
  await clickInFrame(tab, "cardCvc");
  await tab.keyboard.type(CANARY.cvc);
  await click(tab, "#qty");

  const idleStart = Date.now();
  let workerGone = 0;
  let polls = 0;
  while (Date.now() - idleStart < IDLE_MS) {
    await sleep(5000);
    polls += 1;
    if (!(await extensionWorkerListed())) workerGone += 1;
  }
  measured.swIdleSeconds = Math.round((Date.now() - idleStart) / 1000);
  measured.swMissingPolls = `${workerGone}/${polls}`;
  check(workerGone === 0, `service worker stayed listed through ${measured.swIdleSeconds}s of idle recording`, measured.swMissingPolls);

  await click(tab, "#pay");
  await until(() => tab.acceptDialog(), "the pay confirm");
  await until(() => tab.evaluate(() => document.querySelector("#receipt").textContent !== ""), "receipt", 20_000);
  check(mock.state.charges === 1, "recorded session charged once", mock.state.charges);
  measured.recordingSeconds = Math.round((Date.now() - recordingStarted) / 1000);

  let popup = await openPopup();
  check((await badge(popup)) === "REC", "the toolbar badge reads REC while recording");
  await click(popup, "#goal");
  await popup.keyboard.insertText("E2E 결제 자동화");
  await click(popup, "#record[aria-pressed=true]");
  await until(() => popup.evaluate(() => document.querySelector("#record[aria-pressed=false]") !== null), "idle state in the popup", 20_000);
  recording = false;
  await ownRecording(popup, rec, "the checkout recording");
  const item = `li[data-rec="${rec}"]`;
  // The popup renders its idle state before the refreshed list arrives, so the row can still read as recording.
  const row = await until(
    async () => {
      const text = await popup.evaluate((sel) => document.querySelector(sel).innerText, item);
      return /단계/.test(text) && text;
    },
    "the stopped recording's row",
    20_000,
  );
  check(/E2E|주문|로그인/.test(row) && /단계/.test(row), "assertion 1: recording appears in the popup list with title, time and step count", row);
  check((await badge(popup)) === "", "the badge clears after stop");
  const folder = await popup.evaluate((sel) => {
    const site = document.querySelector(sel).closest("li.site");
    return { site: site?.dataset.site, open: site?.querySelector("details").open };
  }, item);
  check(folder.site === new URL(mock.origin).hostname && folder.open, "the recording sits in its site's folder, open for the current tab", JSON.stringify(folder));

  const dir = path.join(REC_HOME, "recordings", rec);
  check(!fs.existsSync(path.join(dir, "spool.ndjson")), "the spool is gone after stop");
  const flow = JSON.parse(fs.readFileSync(path.join(dir, "flow.json"), "utf8"));
  scope = flow.scope;
  const api = (needle) => flow.api.find((a) => a.url_template.includes(needle));
  const tokenize = api("/api/tokenize");
  const charge = api("/api/charge");
  check(tokenize && tokenize.top === false, "assertion 2: the iframe's tokenize call appears in flow.json", JSON.stringify(flow.api));
  const csrfDep = charge?.deps.find((d) => d.field.includes("csrf"));
  check(csrfDep && api("/api/csrf")?.id === csrfDep.from.id, "assertion 2: the charge's CSRF field traces back to the csrf response", JSON.stringify(charge));
  const payStep = flow.steps.find((s) => s.at_most_once);
  check(payStep?.expect?.response?.url.includes("/api/charge"), "the Pay click is at_most_once and expects the charge response", JSON.stringify(payStep));
  const confirmed = payStep?.dialogs ?? [];
  check(confirmed.length === 1 && confirmed[0].kind === "confirm" && confirmed[0].message === "결제하시겠습니까?" && confirmed[0].accept, "the Pay click carries the confirm the user accepted", JSON.stringify(confirmed));
  const inputKeys = flow.inputs.map((i) => i.key).sort();
  check(JSON.stringify(inputKeys) === JSON.stringify([...SENSITIVE_KEYS].sort()), "flow inputs are the five sensitive fields", inputKeys);
  const qtyParam = flow.params.find((p) => p.recorded_value === "3");
  check(qtyParam, "qty became a param with its recorded value", JSON.stringify(flow.params));
  check(flow.steps.some((s) => s.kind === "select"), "the delivery choice became a select step", JSON.stringify(flow.steps));

  const prompt = egoRecSync("prompt", rec);
  measured.promptBytes = Buffer.byteLength(prompt);
  check(measured.promptBytes <= 1200, `assertion 4: prompt is ${measured.promptBytes} bytes, at most 1200`);

  await popup.evaluate(() => {
    navigator.clipboard.writeText = async (text) => {
      window.__copied = text;
    };
  });
  await click(popup, `${item} .copy`);
  const feedback = await until(() => popup.evaluate((sel) => document.querySelector(sel).textContent === "복사됨", `${item} .copy`), "copy feedback").catch(() => false);
  const copied = await popup.evaluate(() => window.__copied);
  check(feedback && copied === prompt, "assertion 4: the copy button hands over the exact prompt, with visible feedback", String(copied).slice(0, 200));

  const show = egoRecSync("show", rec);
  console.log(`--- prompt\n${prompt}--- show\n${show}---`);
  measured.showBytes = Buffer.byteLength(show);
  measured.showNetBytes = Buffer.byteLength(egoRecSync("show", rec, "--net"));
  for (const step of flow.steps) egoRecSync("show", rec, "--step", String(step.n));
  const shotStep = flow.steps.find((s) => s.shot !== undefined && s.shot !== null);
  if (shotStep) check(fs.existsSync(egoRecSync("show", rec, "--shot", String(shotStep.n)).trim()), "--shot prints an existing path");

  for (const key of ["login.username", "login.password", "card.number", "card.exp"]) {
    const label = { "login.username": "email", "login.password": "password", "card.number": "number", "card.exp": "exp" }[key];
    const value = JSON.parse(execFileSync(BIN, ["input", "get", rec, key], { env: childEnv, encoding: "utf8" }))[key];
    check(value === CANARY[label], `assertion 3: ${key} is in the Keychain`, "value differs");
  }
  check(JSON.parse(egoRecSync("input", "missing", rec, "card.cvc"))[0] === "card.cvc", "CVC was never persisted");

  const chipText = await popup.evaluate((sel) => document.querySelector(sel).innerText, item);
  check(chipText.includes("저장됨") && chipText.includes("입력 필요"), "popup chips show 저장됨 and 입력 필요", chipText);
  await click(popup, `${item} .chip.missing`);
  const chipTab = await until(async () => (await task.tabs()).find((t) => t.url.includes("/input.html")), "the form opened by the chip");
  const chipPage = chipTab.label ? chipTab.page : await task.adopt(chipTab.page);
  const chipForm = await answerForm(chipPage, { "card.cvc": CANARY.cvc });
  check(chipForm.done && JSON.stringify(chipForm.names) === '["card.cvc"]', "clicking 입력 필요 opens the form", JSON.stringify(chipForm));
  await chipPage.close();
  await popup.close();

  scriptPath = path.join(tmp, "automations", `ego-rec-e2e-${new URL(mock.origin).port}.mjs`);
  fs.mkdirSync(path.dirname(scriptPath), { recursive: true });
  const compileStart = Date.now();
  egoRecSync("compile", rec, "-o", scriptPath);
  measured.compileMs = Date.now() - compileStart;
  scriptSpace = JSON.parse(/const SCRIPT = ("[^"]+");/.exec(fs.readFileSync(scriptPath, "utf8"))[1]);

  const charges = () => mock.state.charges;
  const tested = await egoRec(["test", scriptPath]);
  measured.testMs = tested.ms;
  check(tested.code === 0 && charges() === 1 && mock.state.attempts === 1, `assertion 5: test exits 0, charges stay at 1, stops before Pay (${tested.ms}ms)`, `code ${tested.code} charges ${charges()}\n${tested.output}`);
  check(tested.output.includes("STOPPED before step") && tested.output.includes("already logged in"), "assertion 5: test reports the stop and the logged-in skip", tested.output);

  const loggedIn = await runWithForm(["run", scriptPath], { "card.cvc": CANARY.cvc });
  check(loggedIn.code === 0 && charges() === 2 && loggedIn.output.includes("already logged in"), "assertion 5: run in the logged-in state charges exactly once", `code ${loggedIn.code} charges ${charges()}\n${loggedIn.output}\n${JSON.stringify(loggedIn.form)}`);
  check(mock.state.lastCharge?.qty === "3" && mock.state.lastCharge?.delivery === "fast", "the replayed charge carries the recorded qty and delivery", JSON.stringify(mock.state.lastCharge));
  const kept = await keptSpaces();
  check(kept.length === 1 && loggedIn.output.includes("kept 1 page(s)"), "a real run hands its pages to the user, where a test left none", JSON.stringify(kept));
  check(
    JSON.stringify(loggedIn.form.names) === '["card.cvc"]' && loggedIn.form.boxes === 0 && loggedIn.form.focused === "card.cvc" && loggedIn.form.text?.includes("이번 실행에만 사용") && loggedIn.form.done,
    "assertion 6: the form shows only the CVC, focused, with no save box, and completes",
    JSON.stringify(loggedIn.form),
  );
  check(JSON.parse(egoRecSync("input", "missing", rec, "card.cvc"))[0] === "card.cvc", "assertion 6: the once-only CVC is gone after the run");

  await deleteMockCookie();
  const loginsBefore = mock.state.logins;
  const loggedOut = await runWithForm(["run", scriptPath], { "card.cvc": CANARY.cvc });
  check(loggedOut.code === 0 && charges() === 3 && mock.state.logins === loginsBefore + 1, "assertion 5: run in the logged-out state logs in and charges exactly once", `code ${loggedOut.code} charges ${charges()} logins ${mock.state.logins}\n${loggedOut.output}\n${JSON.stringify(loggedOut.form)}`);

  mock.state.hang = true;
  const attemptsBefore = mock.state.attempts;
  const unknown = await runWithForm(["run", scriptPath], { "card.cvc": CANARY.cvc });
  mock.state.hang = false;
  check(unknown.code === 3 && unknown.output.includes("UNKNOWN: verify before rerunning") && mock.state.attempts === attemptsBefore + 1, "assertion 7: a charge with no answer exits 3 with UNKNOWN after one attempt", `code ${unknown.code} attempts ${mock.state.attempts}\n${unknown.output.slice(-800)}`);
  const refused = await egoRec(["run", scriptPath]);
  check(refused.code === 4 && refused.output.includes("--again") && mock.state.attempts === attemptsBefore + 1, "assertion 7: the next run is refused and touches nothing", `code ${refused.code}\n${refused.output}`);
  const chargesBefore = charges();
  const again = await runWithForm(["run", scriptPath, "--again", "--param", `${qtyParam?.name}=5`], { "card.cvc": CANARY.cvc });
  check(again.code === 0 && charges() === chargesBefore + 1, "assertion 7: --again runs and charges", `code ${again.code} charges ${charges()}\n${again.output}\n${JSON.stringify(again.form)}`);
  check(mock.state.lastCharge?.qty === "5", "--param overrides the recorded qty", JSON.stringify(mock.state.lastCharge));

  const linked = fs.realpathSync(scriptPath);
  check(egoRecSync("list").includes(`script ${linked}`), "ego-rec list names the script compile linked");
  const linkedPrompt = egoRecSync("prompt", rec);
  check(linkedPrompt.includes(linked) && Buffer.byteLength(linkedPrompt) <= 1200, "the prompt points an agent at the linked script, within 1200 bytes", linkedPrompt);

  // The popup replays the linked script at 4x: each step waits out a quarter of its recorded pause, capped at 30s.
  const SPEED = 4;
  const skipped = (n) => flow.login && n >= flow.login.from && n <= flow.login.to;
  const paced = flow.steps.filter((s) => !skipped(s.n)).reduce((sum, s) => sum + Math.min(s.gap_ms ?? 0, 30_000), 0) / SPEED;
  popup = await openPopup();
  // The list arrives from the host after the popup renders.
  await until(() => popup.evaluate((sel) => document.querySelector(sel) !== null, item), "the popup row");
  const runButton = `${item} .run`;
  const rowText = () => popup.evaluate((sel) => document.querySelector(sel).innerText, item);
  check((await rowText()).includes(path.basename(scriptPath)), "the popup row names the linked script", await rowText());
  check((await popup.evaluate((sel) => document.querySelector(sel)?.textContent, `${item} .run-show`)) === "실행 및 보기", "each row offers 실행 및 보기 beside 실행", await rowText());
  await popup.evaluate((sel) => {
    const select = document.querySelector(sel);
    select.value = "4";
    select.dispatchEvent(new Event("change"));
  }, `${item} select.speed`);
  await click(popup, runButton);
  check((await popup.evaluate((sel) => document.querySelector(sel).textContent, runButton)) === "결제 포함 · 다시 눌러 실행" && charges() === chargesBefore + 1, "run asks in-page before a paying replay");
  const popupStart = Date.now();
  await click(popup, runButton);
  const runningShown = await until(() => popup.evaluate((sel) => document.querySelector(sel).disabled, runButton), "the run button while running").catch(() => false);
  check(runningShown, "the run button is disabled while the replay runs");
  const popupForm = await formInScriptSpace(() => false)
    .then((page) => answerForm(page, { "card.cvc": CANARY.cvc }))
    .catch((error) => ({ error: error.message }));
  await until(() => charges() === chargesBefore + 2, "the popup replay's charge", 120_000).catch(() => {});
  measured.popupRunMs = Date.now() - popupStart;
  measured.pacedMs = Math.round(paced);
  check(charges() === chargesBefore + 2 && popupForm.done, "assertion 9: the popup run button replays the linked script and charges once", `charges ${charges()} form ${JSON.stringify(popupForm)}`);
  check(measured.popupRunMs >= paced, `assertion 9: at ${SPEED}x the replay took ${measured.popupRunMs}ms, at least the paced ${measured.pacedMs}ms`);
  const finished = await until(
    async () => {
      const text = await rowText();
      return /실행 성공/.test(text) && text;
    },
    "the popup's run status",
    30_000,
  ).catch(() => rowText());
  check(/실행 성공/.test(finished), "the popup reports the finished run", finished);
  const runLog = path.join(REC_HOME, "runs", `${scriptSpace}.log`);
  check(fs.existsSync(runLog) && fs.readFileSync(runLog, "utf8").includes(`OK ${scriptSpace}`), "the popup run leaves its output in the run log");
  await popup.close();

  const ledger = path.join(REC_HOME, "runs", `${scriptSpace}.jsonl`);
  const sources = [...walk(dir), ledger, runLog].map((file) => [path.relative(REC_HOME, file), fs.readFileSync(file)]);
  sources.push(["compiled script", fs.readFileSync(scriptPath)], ["cli and run output", Buffer.from(transcript.join("\n"))]);
  const hits = canaryHits(sources);
  check(hits.length === 0, `assertion 3: no canary in ${sources.length} sources (prompt, show, flow, events, blobs, script, run output)`, hits.join("\n"));
  const sessionLeaks = sources.filter(([, bytes]) => [...mock.sessions].some((session) => bytes.includes(session))).map(([name]) => name);
  check(mock.sessions.size > 0 && sessionLeaks.length === 0, "no session cookie value in any source", sessionLeaks.join("\n"));
  const loosePaths = [REC_HOME, path.join(REC_HOME, "recordings"), dir, ...walk(dir)].filter((file) => fs.statSync(file).mode & 0o077);
  check(loosePaths.length === 0, "recording files and directories are private to the user", loosePaths.join("\n"));

  check(keychainHasItems(), "the Keychain holds this recording's items before delete");
  popup = await openPopup();
  const newName = "체크아웃 · 카드 결제";
  await click(popup, `${item} .rename`);
  await popup.evaluate((sel) => document.querySelector(sel).select(), `${item} .title-edit`);
  await popup.keyboard.type(newName);
  await popup.keyboard.press("Enter");
  const renamed = await until(
    async () => {
      const shown = await popup.evaluate((sel) => document.querySelector(sel)?.textContent, `${item} .title`);
      return shown === newName && shown;
    },
    "the renamed row",
  ).catch(() => null);
  check(renamed === newName && egoRecSync("list").includes(newName), "the popup renames a recording, and list shows the new name");
  const removeButton = `${item} .delete`;
  await click(popup, removeButton);
  check((await popup.evaluate((sel) => document.querySelector(sel).textContent, removeButton)) === "정말 삭제" && fs.existsSync(dir), "delete asks in-page before removing anything");
  await click(popup, removeButton);
  await until(() => !fs.existsSync(dir), "recording directory removal");
  check(!fs.existsSync(dir), "assertion 8: delete removes the recording directory");
  check(!keychainHasItems(), "assertion 8: delete removes the Keychain items");
  await popup.close();

  await gestures();
  await traversal();
}

const near = (a, b, tolerance = 2) => typeof a === "number" && typeof b === "number" && Math.abs(a - b) <= tolerance;

/**
 * Records wheel, drag and touch input on a page under mobile device emulation, as DevTools sets it,
 * then replays the script on an unemulated page: the page must report the same size and the same effects.
 */
async function gestures() {
  const send = (method, params) => tab.cdp(method, params, { timeout: 5000 });
  const mouse = (params) => send("Input.dispatchMouseEvent", params);
  const touch = (type, points) => send("Input.dispatchTouchEvent", { type, touchPoints: points });
  const MOBILE = { width: 390, height: 844, deviceScaleFactor: 3, mobile: true, screenWidth: 390, screenHeight: 844 };
  await send("Emulation.setDeviceMetricsOverride", MOBILE);
  await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
  // Picking a phone in DevTools also swaps the user agent; the recorder reads mobile from it.
  await send("Emulation.setUserAgentOverride", {
    userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36",
    userAgentMetadata: { platform: "Android", platformVersion: "14", architecture: "", model: "Pixel 8", mobile: true },
  });
  await tab.goto(`${mock.origin}/gallery`);

  const rec = await startOwnRecording("the gallery recording");

  const center = async (selector) => {
    const r = await rectOf(tab, selector);
    return { x: r.x + r.w / 2, y: r.y + r.h / 2 };
  };
  const wheelAt = await center("#scroller");
  await mouse({ type: "mouseMoved", ...wheelAt });
  for (let i = 0; i < 6; i += 1) {
    await mouse({ type: "mouseWheel", ...wheelAt, deltaX: 100, deltaY: 0 });
    await sleep(16);
  }
  await sleep(800);

  const knob = await center("#knob");
  await mouse({ type: "mouseMoved", ...knob });
  await mouse({ type: "mousePressed", ...knob, button: "left", buttons: 1, clickCount: 1 });
  // Out 150 px and back 60, with a held pause at the turn, so dropped moves or a flattened pace show.
  const dragPath = [...Array.from({ length: 10 }, (_, i) => 15 * (i + 1)), ...Array.from({ length: 4 }, (_, i) => 150 - 15 * (i + 1))];
  for (const [i, dx] of dragPath.entries()) {
    await mouse({ type: "mouseMoved", x: knob.x + dx, y: knob.y, button: "left", buttons: 1 });
    await sleep(i === 9 ? 200 : 16);
  }
  await mouse({ type: "mouseReleased", x: knob.x + 90, y: knob.y, button: "left", buttons: 0, clickCount: 1 });
  await sleep(800);

  const swipe = await center("#swipe");
  await touch("touchStart", [swipe]);
  const swipePath = [...Array.from({ length: 8 }, (_, i) => -20 * (i + 1)), ...Array.from({ length: 3 }, (_, i) => -160 + 20 * (i + 1))];
  for (const [i, dx] of swipePath.entries()) {
    await touch("touchMove", [{ x: swipe.x + dx, y: swipe.y }]);
    await sleep(i === 7 ? 200 : 16);
  }
  await touch("touchEnd", []);
  await sleep(800);

  // Taps inside carousel slides: one on a caption, one on the image inside a button.
  for (const selector of [".swiper-slide:nth-child(2) .caption", ".swiper-slide:nth-child(3) .card img"]) {
    const at = await center(selector);
    await touch("touchStart", [at]);
    await sleep(60);
    await touch("touchEnd", []);
    await sleep(600);
  }

  await click(tab, "#done");
  await until(() => mock.state.gallery.length === 1, "the recorded gallery report");
  const recorded = mock.state.gallery[0];
  measured.galleryRecorded = recorded;
  check(
    recorded.scroll > 0 && near(recorded.drag, 90) && near(recorded.dragMax, 150) && recorded.dragTurns === 1 && near(recorded.swipe, -100) && near(recorded.swipeMin, -160) && recorded.swipeTurns === 1 && recorded.caption === 2 && recorded.card === 3 && recorded.w === 390,
    "the gallery input took effect while recording, turns included",
    JSON.stringify(recorded),
  );

  const popup = await openPopup();
  await click(popup, "#record[aria-pressed=true]");
  await until(() => popup.evaluate(() => document.querySelector("#record[aria-pressed=false]") !== null), "idle state after the gallery", 20_000);
  recording = false;
  await ownRecording(popup, rec, "the gallery recording");
  await popup.close();
  await send("Emulation.clearDeviceMetricsOverride", {});
  await send("Emulation.setTouchEmulationEnabled", { enabled: false });

  const flow = JSON.parse(fs.readFileSync(path.join(REC_HOME, "recordings", rec, "flow.json"), "utf8"));
  const inputs = flow.steps.filter((s) => s.kind === "gesture").map((s) => Object.keys(s.gesture.input)[0]);
  check(JSON.stringify(inputs) === '["wheel","drag","touch"]', "wheel, drag and touch each became a gesture step", JSON.stringify(flow.steps));
  const done = flow.steps.at(-1);
  check(done?.kind === "click" && done.locators.some((l) => l.includes("done")), "the button after the gestures is still a click step", JSON.stringify(done));
  const targets = fs
    .readFileSync(path.join(REC_HOME, "recordings", rec, "events.ndjson"), "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line))
    .filter((e) => e.type === "action" && e.event.kind === "click")
    .map((e) => e.event.target);
  const caption = targets.find((t) => t.tag === "p");
  check(caption?.name === null && caption.slide?.index === 2 && caption.slide.count === 3 && caption.hit === null, "a tap in a slide keeps the slide's place as an index, not a name", JSON.stringify(caption));
  const card = targets.find((t) => t.tag === "button" && t.id !== "done");
  check(card?.hit?.tag === "img" && card.name === "상품 3" && card.slide?.index === 3, "a tap on a button's image records the button and the image it hit", JSON.stringify(card));
  const slideSteps = flow.steps.filter((s) => s.kind === "click" && !s.locators.some((l) => l.includes("done")));
  check(
    slideSteps.length === 2 && slideSteps.flatMap((s) => s.locators).every((l) => !l.includes(" / ") && !l.includes("nth-of-type")) && slideSteps[1].locators[0] === "loc=role:button[name='상품 3']",
    "slide steps name neither the slide's place label nor a sibling position",
    JSON.stringify(slideSteps),
  );
  const viewport = flow.viewport;
  check(viewport?.width === 390 && viewport.height === 844 && viewport.dpr === 3 && viewport.mobile === true && viewport.touch === 1, "the flow keeps the emulated device", JSON.stringify(viewport));
  const show = egoRecSync("show", rec);
  console.log(`--- gallery show\n${show}---`);

  galleryScript = path.join(tmp, "automations", `ego-rec-e2e-gallery-${new URL(mock.origin).port}.mjs`);
  egoRecSync("compile", rec, "-o", galleryScript);
  galleryScriptSpace = JSON.parse(/const SCRIPT = ("[^"]+");/.exec(fs.readFileSync(galleryScript, "utf8"))[1]);
  for (const speed of [[], ["--speed", "1"]]) {
    const before = mock.state.gallery.length;
    const tested = await egoRec(["test", galleryScript, ...speed]);
    const replayed = mock.state.gallery[before];
    const label = speed.length ? "at 1x" : "at full speed";
    measured[`galleryReplayed ${label}`] = replayed;
    check(tested.code === 0 && replayed, `the gallery replay ${label} exits 0 and reports`, `code ${tested.code}\n${tested.output}`);
    check(replayed?.w === 390 && replayed.sw === 390 && replayed.dpr === 3 && replayed.touch === 1, `the replay ${label} runs under the recorded device emulation`, JSON.stringify(replayed));
    const both = `recorded ${JSON.stringify(recorded)} replayed ${JSON.stringify(replayed)}`;
    check(
      near(replayed?.scroll, recorded.scroll) && near(replayed?.drag, recorded.drag) && near(replayed?.swipe, recorded.swipe) && replayed?.caption === recorded.caption && replayed?.card === recorded.card,
      `the replay ${label} scrolls, drags, swipes and taps the slides as recorded`,
      both,
    );
    check(
      near(replayed?.dragMax, recorded.dragMax) && near(replayed?.swipeMin, recorded.swipeMin) && replayed?.dragTurns === recorded.dragTurns && replayed?.swipeTurns === recorded.swipeTurns,
      `the replay ${label} reaches the same extremes and turns back where the recording did`,
      both,
    );
    // Gestures play at the recorded pace at any --speed; the tolerance covers CDP dispatch latency.
    const PACE_MS = 150;
    check(
      ["wheelMs", "dragMs", "swipeMs"].every((key) => near(replayed?.[key], recorded[key], PACE_MS)),
      `the replay ${label} keeps each gesture's duration within ${PACE_MS}ms`,
      `${both}\n${tested.output}`,
    );
  }
}

/**
 * Records a link, a pushState, then Back within the document and Back across documents, the way the
 * browser's Back button moves. Replay must move through history too, leaving the entries ahead.
 */
async function traversal() {
  const send = (method, params) => tab.cdp(method, params, { timeout: 5000 });
  // The Back button and history.back() both reach NavigationController::GoToIndex, as this does.
  const back = async () => {
    const { currentIndex, entries } = await send("Page.getNavigationHistory", {});
    await send("Page.navigateToHistoryEntry", { entryId: entries[currentIndex - 1].id });
  };
  const at = (pathname) => until(async () => (await tab.evaluate(() => location.pathname + document.readyState)) === `${pathname}complete`, `the page at ${pathname}`);
  await tab.goto(`${mock.origin}/hist/a`);
  const rec = await startOwnRecording("the history recording");
  await click(tab, "#next");
  await at("/hist/b");
  await click(tab, "#tab");
  await at("/hist/b/2");
  await sleep(600);
  await back();
  await at("/hist/b");
  await sleep(600);
  await back();
  await at("/hist/a");
  await sleep(600);
  await click(tab, "#done");
  await until(() => mock.state.history.length === 1, "the recorded history report");
  const recorded = mock.state.history[0];
  measured.historyRecorded = recorded;
  check(recorded.path === "/hist/a" && recorded.ahead === 2, "Back while recording leaves two entries ahead", JSON.stringify(recorded));

  const popup = await openPopup();
  await click(popup, "#record[aria-pressed=true]");
  await until(() => popup.evaluate(() => document.querySelector("#record[aria-pressed=false]") !== null), "idle state after the history recording", 20_000);
  recording = false;
  await ownRecording(popup, rec, "the history recording");
  await popup.close();

  const show = egoRecSync("show", rec);
  console.log(`--- history show\n${show}---`);
  const flow = JSON.parse(fs.readFileSync(path.join(REC_HOME, "recordings", rec, "flow.json"), "utf8"));
  const kinds = flow.steps.map((s) => s.kind);
  check(JSON.stringify(kinds) === '["goto","click","click","traverse","traverse","click"]', "each Back became one traverse step", show);
  const traverses = flow.steps.filter((s) => s.kind === "traverse").map((s) => [new URL(s.value.literal).pathname, s.delta]);
  check(JSON.stringify(traverses) === '[["/hist/b",-1],["/hist/a",-1]]', "each traverse keeps its page and moves one entry back", JSON.stringify(traverses));
  check(!flow.steps.some((s) => s.follows), "no Back is left as a goto that follows", show);
  const next = flow.steps[1];
  check(next?.expect?.url?.endsWith("/hist/b"), "the link click still expects its own page", JSON.stringify(next));

  const script = path.join(tmp, "automations", `ego-rec-e2e-history-${new URL(mock.origin).port}.mjs`);
  egoRecSync("compile", rec, "-o", script);
  historyScriptSpace = JSON.parse(/const SCRIPT = ("[^"]+");/.exec(fs.readFileSync(script, "utf8"))[1]);
  // The user may open windows of their own meanwhile, so the check follows the ids the run added.
  const before = onscreenWindows();
  const opened = new Set();
  const sampler = setInterval(() => onscreenWindows().split(",").filter((id) => id && !before.split(",").includes(id)).forEach((id) => opened.add(id)), 300);
  const tested = await egoRec(["test", script, "--show"]).finally(() => clearInterval(sampler));
  // The browser closes the window a moment after the test exits.
  const closed = await until(() => onscreenWindows() === before, "the shown window to close", 5000).then(() => true, () => false);
  const replayed = mock.state.history[1];
  measured.historyReplayed = replayed;
  check(tested.code === 0 && replayed, "the history replay exits 0 and reports", `code ${tested.code}\n${tested.output}`);
  check(replayed?.path === "/hist/a" && replayed.ahead === recorded.ahead, "the replay moves Back through history, leaving the entries ahead", `recorded ${JSON.stringify(recorded)} replayed ${JSON.stringify(replayed)}\n${tested.output}`);
  check(opened.size > 0 && closed, "with --show the replay runs in a new window on screen, which the test closes", `on screen: before ${before}, opened ${[...opened]}, after ${onscreenWindows()}`);
}

/** Each step stands alone, so one failure cannot leave the rest of the test's state behind. */
async function cleanup() {
  const attempt = async (label, work) => {
    try {
      await work();
    } catch (error) {
      console.log(`CLEANUP ${label}: ${error.message}`);
    }
  };
  if (recording) {
    await attempt("stop recording", async () => {
      const popup = await openPopup();
      await click(popup, "#record[aria-pressed=true]");
      await until(() => popup.evaluate(() => document.querySelector("#record[aria-pressed=false]") !== null), "idle state", 20_000);
      await popup.close();
    });
  }
  const recordings = path.join(REC_HOME, "recordings");
  if (mock && fs.existsSync(recordings)) {
    for (const id of fs.readdirSync(recordings).filter((name) => !recordingsBefore.has(name))) {
      const meta = fs.readFileSync(path.join(recordings, id, "meta.json"), "utf8");
      if (meta.includes(mock.origin)) await attempt(`remove recording ${id}`, () => egoRecSync("rm", id));
    }
  }
  // A recording's run history is named by its slug, the SCRIPT its compiled script declares.
  for (const name of [scriptSpace, galleryScriptSpace, historyScriptSpace].filter(Boolean)) {
    for (const ext of ["jsonl", "log", "lock"]) fs.rmSync(path.join(REC_HOME, "runs", `${name}.${ext}`), { force: true });
  }
  if (scope) {
    for (const key of SENSITIVE_KEYS) {
      for (const account of [`${scope}/${key}`, `${scope}/${key}${ONCE_SUFFIX}`]) {
        try {
          execFileSync("security", ["delete-generic-password", "-s", SERVICE, "-a", account], { stdio: "ignore" });
        } catch {}
      }
    }
  }
  if (mock) await attempt("session cookie", deleteMockCookie);
  if (scriptSpace || galleryScriptSpace || historyScriptSpace) {
    await attempt("script spaces", async () => {
      for (const space of (await listTaskSpaces()).filter((s) => isScriptSpace(s) || isSpaceOf(galleryScriptSpace, s) || isSpaceOf(historyScriptSpace, s))) {
        const owned =
          space.ownership === "user" ? await claimTaskSpace(space.id) : space.ownership === "agentDelegatedToUser" ? await takeOverTaskSpace(space.id) : await taskSpace(space.id);
        await owned.finish({ keep: [] });
      }
    });
  }
  mock?.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  await attempt("test space", () => task.finish({ keep: [] }));
}

let exitCode = 0;
try {
  await main();
} catch (error) {
  if (error.preflight) {
    console.log(`PREFLIGHT ${error.message}`);
    exitCode = 2;
  } else {
    failures.push(error.message);
    console.log(`FATAL ${error.stack}`);
  }
}
if (exitCode === 0) {
  if (failures.length > 0) exitCode = 1;
  console.log(`measured ${JSON.stringify(measured)}`);
  console.log(failures.length ? `${failures.length} FAILED` : "ALL PASSED");
}
await cleanup();
clearInterval(keepAlive);
process.exit(exitCode);
