
const { execFile } = await import("node:child_process");
const { bin: EGO_REC_BIN, env: EGO_REC_ENV, speed: SPEED, show: SHOW } = globalThis.__egoRec;
// A longer pause in the recording is the user away, not the pace of the flow.
const MAX_GAP = 30_000;
const ACT_TIMEOUT = 15_000;
const CONFIRM_TIMEOUT = 30_000;
const FORM_TIMEOUT = 600_000;
// A gesture whose target never shows plays at its recorded point instead, unless it may pay.
const AIM_TIMEOUT = 5000;
// How long a following goto waits for the step before it to reach its page.
const FOLLOW_TIMEOUT = 3000;
// A gesture that ran this much longer than recorded says so.
const LAG_NOTE_MS = 100;
const CDP_TIMEOUT = 5000;
const CSS_LOCATOR = "loc=css:";
const fetchedSecrets = new Set();

function egoRec(...argv) {
  return new Promise((resolve, reject) => {
    execFile(EGO_REC_BIN, argv, { env: EGO_REC_ENV }, (error, stdout, stderr) => {
      if (error) reject(new Error(`ego-rec ${argv[0]} ${argv[1]}: ${stderr.trim()}`));
      else resolve(stdout);
    });
  });
}

function clean(text) {
  let out = String(text);
  for (const secret of fetchedSecrets) out = out.replaceAll(secret, "***");
  return out;
}

// A finished run hands its space to the user, who keeps its name; the next run takes the first free one.
async function openSpace() {
  const held = new Set((await listTaskSpaces()).filter((s) => s.ownership === "user" || s.ownership === "agentDelegatedToUser").map((s) => s.name));
  let name = SCRIPT;
  for (let n = 2; held.has(name); n += 1) name = `${SCRIPT} (${n})`;
  return taskSpace(name);
}

/**
 * ego lite keeps an agent's space in a hidden window and shows only the space the user is in. A window the
 * extension opens becomes a new space of the user's, in front, so a shown run opens one and claims it.
 * Finishing the space that opened it right away once closed the new window instead, so it ends with the run.
 */
let opener = null;
const endOpener = () => opener?.finish({ keep: [] }).catch(() => {});

async function openShownSpace() {
  const mark = `ego-rec-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  opener = await taskSpace(`${SCRIPT} (opener)`);
  try {
    const before = new Set((await listTaskSpaces()).map((s) => s.id));
    const extension = opener.page("p1");
    await extension.goto(`chrome-extension://${EXT_ID}/ui.css`);
    await extension.evaluate((mark) => chrome.windows.create({ url: `data:text/html,<title>${mark}</title>`, focused: true }).then(() => {}), mark);
    const deadline = Date.now() + ACT_TIMEOUT;
    for (;;) {
      const space = (await listTaskSpaces()).find((s) => !before.has(s.id) && (s.recentTabTitles ?? []).includes(mark));
      if (space) return await claimTaskSpace(space.id);
      if (Date.now() >= deadline) throw new Error("the window for --show never opened");
      await sleep(200);
    }
  } catch (error) {
    await endOpener();
    throw error;
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const cdp = (page, method, params) => page.cdp(method, params, { timeout: CDP_TIMEOUT });

const task = SHOW ? await openShownSpace() : await openSpace();
// The extension opened the shown window's tab, so the run adopts it; a test closes it to close the window.
const pages = [SHOW ? await task.adopt((await task.tabs())[0].page) : task.page("p1")];
// With `--show`, the page in front is the one the current step acts on.
let shown = null;
const touchPages = new Set();
// Under a device's pixel ratio the page sees CDP wheel deltas scaled by screen / device ratio.
const WHEEL_SCALE = VIEWPORT ? VIEWPORT.dpr / (await pages[0].evaluate(() => devicePixelRatio).catch(() => VIEWPORT.dpr)) : 1;

// Emulation lasts while this process runs: a page kept for the user returns to the browser's size.
async function emulate(page) {
  if (!VIEWPORT) return;
  const { width, height, dpr, mobile, touch, user_agent: userAgent } = VIEWPORT;
  await cdp(page, "Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: dpr, mobile, screenWidth: width, screenHeight: height });
  if (touch > 0) {
    await cdp(page, "Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: touch });
    touchPages.add(page);
  }
  if (userAgent) await cdp(page, "Emulation.setUserAgentOverride", { userAgent });
}

async function ensureInputs(keys) {
  if (!keys.length) return;
  const missing = JSON.parse(await egoRec("input", "missing", REC, ...keys));
  if (!missing.length) return;
  const form = await task.newPage();
  await form.goto(`chrome-extension://${EXT_ID}/input.html?rec=${REC}&keys=${encodeURIComponent(missing.join(","))}`);
  await form.waitForFunction(() => window.__egoRecDone === true, undefined, { timeout: FORM_TIMEOUT });
  await form.close();
}

async function input(key) {
  const value = JSON.parse(await egoRec("input", "get", REC, key))[key];
  if (value === undefined) throw new Error(`no value for ${key}`);
  fetchedSecrets.add(value);
  return value;
}

async function firstLocator(page, locators, timeout = ACT_TIMEOUT) {
  const deadline = Date.now() + timeout;
  for (;;) {
    for (const locator of locators) {
      const found = await page.waitForSelector(locator, { state: "visible", timeout: 300 }).then(() => true, () => false);
      if (found) return locator;
    }
    if (Date.now() >= deadline) return null;
    await page.waitForTimeout(200);
  }
}

async function act(page, locators, action) {
  const deadline = Date.now() + ACT_TIMEOUT;
  const selectors = cssOf(locators);
  for (;;) {
    let failure;
    for (const locator of locators) {
      try {
        return await action(locator);
      } catch (error) {
        failure = error;
      }
    }
    if (Date.now() >= deadline) throw failure;
    if (selectors.length) await page.evaluate(revealInPage, selectors).catch(() => {});
    await page.waitForTimeout(250);
  }
}

/** The page a URL names, whatever its query and hash. */
function pathOf(href) {
  const { origin, pathname } = new URL(href);
  return origin + pathname.replace(/\/$/, "");
}

/** Whether the page reaches `url`'s path by itself; the query and hash may differ. */
async function arrives(page, url) {
  const deadline = Date.now() + FOLLOW_TIMEOUT;
  for (;;) {
    if (pathOf(await page.url()) === pathOf(url)) return true;
    if (Date.now() >= deadline) return false;
    await page.waitForTimeout(200);
  }
}

/**
 * Runs in the page. Scrolls the nearest rendered ancestor of each missing target into view, for
 * lists that render an item's parts only once it shows. Each compound before a combinator names
 * an ancestor.
 */
function revealInPage(targets) {
  const find = ({ css, nth }) => {
    try {
      return document.querySelectorAll(css)[nth ?? 0] ?? null;
    } catch {
      return null;
    }
  };
  for (const target of targets) {
    if (find(target)) return;
    const cuts = [];
    let quote = null;
    let depth = 0;
    for (let i = 0; i < target.css.length; i += 1) {
      const c = target.css[i];
      if (c === "\\") i += 1;
      else if (quote) quote = c === quote ? null : quote;
      else if (c === '"' || c === "'") quote = c;
      else if (c === "[" || c === "(") depth += 1;
      else if (c === "]" || c === ")") depth -= 1;
      else if (c === " " && depth === 0) cuts.push(i);
    }
    for (const cut of cuts.reverse()) {
      const css = target.css.slice(0, cut).replace(/[\s>]+$/, "");
      const ancestor = css && find({ css });
      if (!ancestor) continue;
      const box = ancestor.getBoundingClientRect();
      if (box.bottom <= 0 || box.top >= innerHeight || box.right <= 0 || box.left >= innerWidth) ancestor.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
      break;
    }
  }
}

/** The CSS locators as `{css, nth}`, with `>> nth=` counting matches from 0 as ego-browser does. */
const cssOf = (locators) =>
  (locators ?? [])
    .filter((l) => l.startsWith(CSS_LOCATOR))
    .map((l) => {
      const [, css, nth] = /^(.*?)(?:\s*>>\s*nth=(\d+))?$/s.exec(l.slice(CSS_LOCATOR.length));
      return { css, nth: nth === undefined ? null : Number(nth) };
    });

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function urlPattern(template) {
  const escaped = template.split("{}").map(escapeRegExp).join("[^/]+");
  return new RegExp(`^${escaped}/?([?#].*)?$`);
}

async function stepValue(step) {
  if ("secret" in step.value) {
    if (!START_INPUTS.includes(step.value.secret)) await ensureInputs([step.value.secret]);
    return input(step.value.secret);
  }
  if ("param" in step.value) return String(PARAMS[step.value.param]);
  return step.value.literal;
}

/** Answers the step's dialogs as recorded, each once it opens. `acceptDialog` reports false while none is open. */
async function answerDialogs(page, step) {
  for (const dialog of step.dialogs ?? []) {
    const deadline = Date.now() + ACT_TIMEOUT;
    for (;;) {
      const answered = dialog.accept ? await page.acceptDialog(dialog.text ?? undefined) : await page.dismissDialog();
      if (answered) break;
      if (Date.now() >= deadline) throw new Error(`step ${step.n}: the recorded ${dialog.kind} "${dialog.message}" never opened`);
      await sleep(200);
    }
  }
}

async function perform(page, step) {
  switch (step.kind) {
    case "goto":
      if (!step.follows || !(await arrives(page, step.value.literal))) await page.goto(step.value.literal, { timeout: ACT_TIMEOUT * 2 });
      break;
    case "click":
      await act(page, step.locators, (locator) => page.click(locator, { timeout: 3000 }));
      break;
    case "fill": {
      const value = await stepValue(step);
      await act(page, step.locators, (locator) => page.fill(locator, value, { clearFirst: true, timeout: 3000 }));
      await settleSegmentedValue(page, step, value);
      break;
    }
    case "select": {
      const value = await stepValue(step);
      await act(page, step.locators, (locator) => page.selectOption(locator, value, { timeout: 3000 }));
      break;
    }
    case "press":
      if (step.locators?.length) await act(page, step.locators, (locator) => page.press(locator, step.value.literal));
      else await page.keyboard.press(step.value.literal);
      break;
    case "gesture":
      await gesture(page, step);
      break;
    case "traverse":
      await traverse(page, step);
      break;
  }
}

/**
 * Typing reaches a date or time input one segment at a time from wherever the caret lands, so it can leave the
 * field empty or half set. The recorded value is the input's own ISO form, so the filled input takes it whole.
 */
async function settleSegmentedValue(page, step, value) {
  const held = await page.evaluate((value) => {
    const input = document.activeElement;
    if (!(input instanceof HTMLInputElement) || !["date", "time", "datetime-local", "month", "week"].includes(input.type)) return null;
    if (input.value === value) return value;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
    return input.value;
  }, value);
  if (held !== null && held !== value) throw new Error(`step ${step.n}: the ${step.locators[0]} field holds "${held}", not the recorded value`);
}

/** Back or Forward to the entry holding the step's page, or loads that page when history has none. */
async function traverse(page, step) {
  const url = step.value.literal;
  const history = await cdp(page, "Page.getNavigationHistory").catch(() => null);
  const entry = history && historyEntry(history, step.delta, url);
  if (entry) {
    const moved = await Promise.all([
      page.waitForURL(new RegExp(`^${escapeRegExp(entry.url)}$`), { timeout: ACT_TIMEOUT }),
      cdp(page, "Page.navigateToHistoryEntry", { entryId: entry.id }),
    ]).then(
      () => true,
      () => false,
    );
    if (moved) return void (await page.waitForLoadState().catch(() => {}));
  }
  await page.goto(url, { timeout: ACT_TIMEOUT * 2 });
}

/**
 * The entry `delta` away when it holds `url`'s page, else the nearest one that does, looking the
 * way `delta` points first. Replay's history can be shorter than the recording's, or hold a
 * redirect the recording did not.
 */
function historyEntry({ currentIndex, entries }, delta, url) {
  const at = (index) => (index !== currentIndex && entries[index] && pathOf(entries[index].url) === pathOf(url) ? entries[index] : null);
  if (delta && at(currentIndex + delta)) return at(currentIndex + delta);
  const way = delta > 0 ? 1 : -1;
  for (let d = 1; d < entries.length; d += 1) {
    const entry = at(currentIndex + way * d) ?? at(currentIndex - way * d);
    if (entry) return entry;
  }
  return null;
}

/**
 * Runs in the page. The recorded point when the target is still under it or a scroll puts it back
 * there, else the same spot in the target's visible part, else that spot once the target is
 * scrolled into view. Null while the target is not rendered.
 */
function aimInPage({ selectors, x, y, fx, fy }) {
  const target = selectors
    .map(({ css, nth }) => {
      try {
        return document.querySelectorAll(css)[nth ?? 0] ?? null;
      } catch {
        return null;
      }
    })
    .find(Boolean);
  if (!target) return null;
  const hits = (px, py) => {
    const hit = document.elementFromPoint(px, py);
    return Boolean(hit && (hit === target || target.contains(hit)));
  };
  if (hits(x, y)) return { x, y };
  // The page may have scrolled without a recorded input, such as Back restoring its position.
  if (fx != null && fy != null) {
    const box = target.getBoundingClientRect();
    const [left, top] = [scrollX, scrollY];
    scrollBy({ left: box.left + fx * box.width - x, top: box.top + fy * box.height - y, behavior: "instant" });
    if (hits(x, y)) return { x, y };
    scrollTo({ left, top, behavior: "instant" });
  }
  const spot = () => {
    const box = target.getBoundingClientRect();
    const view = visualViewport ?? { offsetLeft: 0, offsetTop: 0, width: innerWidth, height: innerHeight };
    let left = Math.max(box.left, view.offsetLeft);
    let top = Math.max(box.top, view.offsetTop);
    let right = Math.min(box.right, view.offsetLeft + view.width);
    let bottom = Math.min(box.bottom, view.offsetTop + view.height);
    for (let node = target.parentElement; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      const clip = node.getBoundingClientRect();
      if (style.overflowX !== "visible") [left, right] = [Math.max(left, clip.left), Math.min(right, clip.right)];
      if (style.overflowY !== "visible") [top, bottom] = [Math.max(top, clip.top), Math.min(bottom, clip.bottom)];
    }
    if (right - left < 2 || bottom - top < 2) return null;
    const px = Math.min(Math.max(box.left + (fx ?? 0.5) * box.width, left + 1), right - 1);
    const py = Math.min(Math.max(box.top + (fy ?? 0.5) * box.height, top + 1), bottom - 1);
    return hits(px, py) ? { x: px, y: py } : null;
  };
  const seen = spot();
  if (seen) return seen;
  target.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
  return spot();
}

/** Where the gesture starts. `strict` refuses the recorded point when the target cannot be hit there. */
async function aim(page, step, strict) {
  const { x, y, fx, fy } = step.gesture;
  const selectors = cssOf(step.locators);
  if (!selectors.length) return { x, y };
  const deadline = Date.now() + (strict ? ACT_TIMEOUT : AIM_TIMEOUT);
  for (;;) {
    const point = await page.evaluate(aimInPage, { selectors, x, y, fx, fy }).catch(() => null);
    if (point) return point;
    if (Date.now() >= deadline) break;
    await page.evaluate(revealInPage, selectors).catch(() => {});
    await page.waitForTimeout(250);
  }
  if (strict) throw new Error(`no visible target for the gesture of step ${step.n}`);
  console.log(`step ${step.n}: no visible target; the gesture played at its recorded point`);
  return { x, y };
}

/**
 * Plays samples (`[dt, ...]`) at their recorded times, calling `dispatch(from, to)` with the index
 * range that fell due. The page takes one input per frame, about 17 ms, so samples that fall due
 * together go out as fewer events. Returns how much longer than recorded the replay ran.
 */
async function paced(samples, dispatch) {
  const started = performance.now();
  for (let i = 0; i < samples.length; ) {
    const wait = samples[i][0] - (performance.now() - started);
    if (wait > 0) await sleep(wait);
    const now = performance.now() - started;
    let end = i + 1;
    while (end < samples.length && samples[end][0] <= now) end += 1;
    await dispatch(i, end);
    i = end;
  }
  return performance.now() - started - (samples.at(-1)?.[0] ?? 0);
}

/**
 * Indexes where the path turns back on some axis. Folding keeps them, so the page still reaches
 * each extreme and sees each reversal. `coords` gives a sample's positions.
 */
function pivots(samples, coords) {
  const keep = new Set();
  let heading = [];
  for (let k = 1; k + 1 < samples.length; k += 1) {
    const [a, b, c] = [samples[k - 1], samples[k], samples[k + 1]].map(coords);
    if (a.length !== b.length || b.length !== c.length) {
      heading = [];
      continue;
    }
    b.forEach((value, axis) => {
      heading[axis] = Math.sign(value - a[axis]) || heading[axis] || 0;
      if (heading[axis] * Math.sign(c[axis] - value) < 0) keep.add(k);
    });
  }
  return keep;
}

/** Due wheel samples add up while their modifiers and directions agree, so a reversal still goes out. */
function wheelEvents(due) {
  const events = [];
  for (const [, dx, dy, modifiers] of due) {
    const last = events.at(-1);
    if (last && last.modifiers === modifiers && Math.sign(last.dx) === Math.sign(dx) && Math.sign(last.dy) === Math.sign(dy)) {
      last.dx += dx;
      last.dy += dy;
    } else events.push({ dx, dy, modifiers });
  }
  return events;
}

/** The due samples that go out: every pivot, every one `boundary` says must, and the last. */
function kept(from, to, turns, boundary = () => false) {
  const out = [];
  for (let k = from; k < to; k += 1) if (k === to - 1 || turns.has(k) || boundary(k)) out.push(k);
  return out;
}

const mouse = (page, params) => cdp(page, "Input.dispatchMouseEvent", params);
const fingers = (points) => points.map(([id]) => id).join();

/** `arm` runs just before the first input reaches the page. */
async function gesture(page, step, arm) {
  const { x, y } = await aim(page, step, Boolean(arm));
  arm?.();
  const { wheel, drag, touch } = step.gesture.input;
  let overrun = 0;
  if (wheel) {
    await mouse(page, { type: "mouseMoved", x, y });
    overrun = await paced(wheel, async (from, to) => {
      for (const { dx, dy, modifiers } of wheelEvents(wheel.slice(from, to))) {
        await mouse(page, { type: "mouseWheel", x, y, deltaX: dx * WHEEL_SCALE, deltaY: dy * WHEEL_SCALE, modifiers });
      }
    });
  } else if (drag) {
    const at = ([, dx, dy]) => ({ x: x + dx, y: y + dy });
    await mouse(page, { type: "mouseMoved", x, y });
    await mouse(page, { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    const moves = drag.slice(1);
    if (!moves.length) moves.push([0, 0, 0]);
    const turns = pivots(moves, ([, dx, dy]) => [dx, dy]);
    // The last sample is the release.
    overrun = await paced(moves, async (from, to) => {
      for (const k of kept(from, to, turns)) await mouse(page, { type: "mouseMoved", ...at(moves[k]), button: "left", buttons: 1 });
      if (to === moves.length) await mouse(page, { type: "mouseReleased", ...at(moves.at(-1)), button: "left", buttons: 0, clickCount: 1 });
    });
  } else if (touch) {
    if (!touchPages.has(page)) {
      await cdp(page, "Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: Math.max(1, ...touch.map(([, points]) => points.length)) });
      touchPages.add(page);
    }
    let down = 0;
    const lift = step.gesture.cancelled ? "touchCancel" : "touchEnd";
    const send = async (points) => {
      const type = points.length === 0 ? lift : points.length > down ? "touchStart" : "touchMove";
      await cdp(page, "Input.dispatchTouchEvent", { type, touchPoints: points.map(([id, dx, dy]) => ({ id, x: x + dx, y: y + dy })) });
      down = points.length;
    };
    const turns = pivots(touch, ([, points]) => points.flatMap(([, dx, dy]) => [dx, dy]));
    // A finger down or up always goes out.
    const changes = (k) => k + 1 < touch.length && fingers(touch[k + 1][1]) !== fingers(touch[k][1]);
    overrun = await paced(touch, async (from, to) => {
      for (const k of kept(from, to, turns, changes)) await send(touch[k][1]);
    });
    if (down > 0) await send([]);
  }
  if (overrun > LAG_NOTE_MS) console.log(`step ${step.n}: the gesture ran ${Math.round(overrun)} ms longer than recorded`);
}

async function waitForResponse(page, expect) {
  const deadline = Date.now() + CONFIRM_TIMEOUT;
  const sent = new Map();
  for (;;) {
    for (const event of await page.events()) {
      const params = event.params ?? {};
      if (event.method === "Network.requestWillBeSent" && params.request?.method === expect.method) {
        if (urlPattern(expect.url).test(params.request.url)) sent.set(params.requestId, true);
      }
      if (event.method === "Network.responseReceived" && sent.has(params.requestId)) {
        const status = params.response.status;
        if (status >= 400) throw new Error(`${expect.method} ${expect.url} answered ${status}`);
        return;
      }
    }
    if (Date.now() >= deadline) throw new Error(`no response from ${expect.method} ${expect.url}`);
    await page.waitForTimeout(200);
  }
}

async function performAtMostOnce(page, step) {
  const isGesture = step.kind === "gesture";
  const locator = isGesture ? null : await firstLocator(page, step.locators);
  if (!isGesture && !locator) throw new Error(`no locator matched for step ${step.n}`);
  if (step.expect?.response) {
    await page.cdp("Network.enable");
    await page.events();
  }
  // A paying drag or swipe plays once, as recorded; only a click becomes a click.
  if (isGesture) await gesture(page, step, () => (armed = true));
  else {
    armed = true;
    await page.click(locator, { timeout: 5000 });
  }
  await answerDialogs(page, step);
  if (step.expect?.response) await waitForResponse(page, step.expect.response);
  if (step.expect?.url) await page.waitForURL(urlPattern(step.expect.url), { timeout: CONFIRM_TIMEOUT });
  if (!step.expect && step === STEPS.at(-1)) throw new Error("the payment has no observable confirmation");
}

// Set once a payment click may have happened: from here on, no failure proves it did not.
let armed = false;
let current = STEPS[0];
let stepStarted = Date.now();
try {
  await emulate(pages[0]);
  await ensureInputs(START_INPUTS);
  for (let index = 0; index < STEPS.length; index += 1) {
    const step = STEPS[index];
    current = step;
    if (STOP_BEFORE_AT_MOST_ONCE && step.n === TEST_STOP_STEP) {
      console.log(`STOPPED before step ${step.n}; test mode never runs it.`);
      break;
    }
    const page = pages[step.tab ?? 0];
    if (SHOW && page !== shown) {
      shown = page;
      await cdp(page, "Page.bringToFront", {}).catch(() => {});
    }
    if (LOGIN && step.n === LOGIN.from) {
      const present = await firstLocator(page, step.locators, 3000);
      if (!present && (!LOGIN.post_url || urlPattern(LOGIN.post_url).test(await page.url()))) {
        index = STEPS.findIndex((s) => s.n === LOGIN.to);
        console.log(`already logged in; skipped steps ${LOGIN.from}-${LOGIN.to}`);
        continue;
      }
    }
    // Time the replay already spent since the previous step counts toward the recorded pause.
    const wait = SPEED && step.gap ? Math.min(step.gap, MAX_GAP) / SPEED - (Date.now() - stepStarted) : 0;
    if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
    stepStarted = Date.now();
    const opensTab = STEPS[index + 1]?.tab === pages.length;
    const popup = opensTab ? page.waitForEvent("popup", { timeout: ACT_TIMEOUT }) : null;
    if (step.at_most_once) await performAtMostOnce(page, step);
    else {
      await perform(page, step);
      await answerDialogs(page, step);
    }
    if (popup) {
      pages.push(await popup);
      await emulate(pages.at(-1));
    }
    if (step.expect?.url && !step.at_most_once) await page.waitForURL(urlPattern(step.expect.url), { timeout: ACT_TIMEOUT });
  }
  console.log(`OK ${SCRIPT}`);
  // A real run leaves its pages open so the user can carry on from where it ended; a test leaves nothing.
  const keep = STOP_BEFORE_AT_MOST_ONCE ? [] : pages.map((page) => page.label).filter(Boolean);
  if (SHOW && !keep.length) await pages[0].close();
  await task.finish({ keep });
  await endOpener();
  if (keep.length) console.log(`kept ${keep.length} page(s) for you ${task.name ? `in task space "${task.name}"` : "in the window it ran in"}`);
} catch (error) {
  console.error(`FAILED at step ${current.n}: ${clean(error?.message ?? error)}`);
  const snapshot = await pages.at(-1).snapshot().catch(() => "");
  if (snapshot) console.error(clean(snapshot));
  await endOpener();
  if (armed) {
    console.error("UNKNOWN: verify before rerunning");
    process.exit(3);
  }
  process.exit(1);
}
