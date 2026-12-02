import type { ActionKind } from "./generated/ActionKind";
import type { Anchor } from "./generated/Anchor";
import type { HiddenField } from "./generated/HiddenField";
import type { Hit } from "./generated/Hit";
import type { PointerSample } from "./generated/PointerSample";
import type { Slide } from "./generated/Slide";
import type { Target } from "./generated/Target";
import type { TouchPoint } from "./generated/TouchPoint";
import type { TouchSample } from "./generated/TouchSample";
import type { WheelSample } from "./generated/WheelSample";
import type { ContentMessage } from "./messages";
import { RECORDING_KEY } from "./messages";

const TEXT_CAP = 80;
const HIDDEN_CAP = 50;
const DEBOUNCE_MS = 400;
const NAME_SCAN_CAP = 500;
const WHEEL_IDLE_MS = 300;
// A full gesture keeps every second sample from then on, and a full wheel starts another.
const SAMPLE_CAP = 1000;
const DRAG_SLOP_PX = 8;
const TOUCH_SLOP_PX = 10;
// A wheel gesture replays at one point, so the pointer moving further starts another.
const WHEEL_MOVE_PX = 4;
// A drag further than this replays as the drag, which clicks again where it releases.
const CLICK_SLIP_PX = 24;
// A gesture's release can make the browser click. The click arrives within this window.
const GESTURE_CLICK_MS = 400;
const VIEWPORT_DEBOUNCE_MS = 300;
// What a click acts on; a press on one that the page lets through is a click even if the mouse
// slipped. A layout role such as a carousel slide's "group" is not one.
const CONTROL = ["button,a[href],input,select,textarea,summary,label,[onclick]", ...["button", "link", "checkbox", "radio", "switch", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "combobox", "slider", "spinbutton", "textbox", "searchbox", "treeitem"].map((role) => `[role=${role}]`)].join();
const NON_VALUE_INPUTS = new Set(["checkbox", "radio", "button", "submit", "reset", "image", "file"]);
const IMPLICIT_ROLE: Record<string, string> = { button: "button", select: "combobox", textarea: "textbox", summary: "button" };
// Roles that take their name from their content (WAI-ARIA 1.2 "Name From: contents"). Any other,
// such as a carousel slide's group, has only the name its author gives it.
const NAME_FROM_CONTENT = new Set(["button", "cell", "checkbox", "columnheader", "gridcell", "heading", "link", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "radio", "row", "rowheader", "switch", "tab", "tooltip", "treeitem"]);
// A slide label such as Swiper's "3 / 10", which gives a position, not a name.
const POSITION = /^\s*(\d+)\s*(?:\/|of)\s*(\d+)\s*$/i;
// Test id attributes, as Chrome DevTools Recorder reads them.
const TEST_ATTRS = ["data-testid", "data-test", "data-qa", "data-cy", "data-test-id", "data-qa-id", "data-testing"];
// Attributes that tell an element apart, most lasting first.
const NAMING_ATTRS = ["name", "aria-label", "href", "placeholder", "alt", "title", "role", "type"];
// A class a build hashes or a state toggles names nothing that lasts.
const FLEETING_CLASS = /\d{3}|^(css|sc|jsx|emotion|svelte)-|__[\w-]{5,}$|(^|[-_])(active|selected|current|hover|focus(ed)?|open(ed)?|show(n)?|visible|hidden|disabled|checked|expanded|collapsed|loading|loaded|lazy|prev|next|duplicate)($|[-_])/i;
// `>> nth=` picks among at most this many matches; past it a sibling path is clearer.
const NTH_CAP = 5;
const INPUT_ROLE: Record<string, string> = {
  button: "button",
  submit: "button",
  reset: "button",
  image: "button",
  checkbox: "checkbox",
  radio: "radio",
  range: "slider",
  number: "spinbutton",
  search: "searchbox",
};

let active = false;
let pendingField: Element | null = null;
let debounceTimer: ReturnType<typeof setTimeout> | null = null;
let wheel: { t: number; start: number; target: Element; x: number; y: number; at: Anchor; samples: WheelSample[] } | null = null;
let wheelTimer: ReturnType<typeof setTimeout> | null = null;
let drag: {
  t: number;
  start: number;
  pointer: number;
  target: Element;
  hit: Element;
  x: number;
  y: number;
  at: Anchor;
  samples: PointerSample[];
  moved: boolean;
  /** Taken once the press turns into a drag, before the page moves the element. */
  described: Target | null;
  native: boolean;
} | null = null;
let touch: {
  t: number;
  start: number;
  target: Element;
  hit: Element;
  x: number;
  y: number;
  at: Anchor;
  ids: Map<number, number>;
  samples: TouchSample[];
  moved: boolean;
  fingers: number;
} | null = null;
/** `travel` is how far a drag went from its press, in CSS pixels. */
type HeldGesture = { kind: "drag" | "touch" | "tap"; target: Element; message: ContentMessage; travel: number; timer: ReturnType<typeof setTimeout> };
let heldGesture: HeldGesture | null = null;
/** Which of a click and the gesture before it to post, decided once the page's handlers ran. */
let pendingClick: (() => void) | null = null;
/** The element the last primary press landed on, which the click that follows it was aimed at. */
let pressed: Element | null = null;
let viewportTimer: ReturnType<typeof setTimeout> | null = null;
const inflight = new Set<Promise<unknown>>();

function setActive(value: boolean): void {
  active = value;
  if (active) reportViewport();
  else forget();
}

/** A stopped recording drops whatever input is still waiting, so the next one starts clean. */
function forget(): void {
  for (const timer of [debounceTimer, wheelTimer, heldGesture?.timer ?? null]) if (timer) clearTimeout(timer);
  debounceTimer = wheelTimer = null;
  pendingField = null;
  wheel = drag = touch = heldGesture = null;
  pendingClick = null;
}

void chrome.storage.session
  .get(RECORDING_KEY)
  .then((stored) => setActive(Boolean(stored[RECORDING_KEY])))
  .catch(() => {});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "session" && RECORDING_KEY in changes) setActive(Boolean(changes[RECORDING_KEY]?.newValue));
});

function post(message: ContentMessage): void {
  const sent = chrome.runtime.sendMessage(message).catch(() => {});
  inflight.add(sent);
  void sent.finally(() => inflight.delete(sent));
}

function clean(text: string | null | undefined): string | null {
  const collapsed = text?.replace(/\s+/g, " ").trim();
  return collapsed ? collapsed.slice(0, TEXT_CAP) : null;
}

function labelText(element: Element): string | null {
  const labels = (element as HTMLInputElement).labels;
  const label = labels?.[0] ?? element.closest("label");
  return clean(label?.textContent);
}

function implicitRole(element: Element): string | null {
  const tag = element.localName;
  if (tag === "input") return INPUT_ROLE[(element as HTMLInputElement).type] ?? "textbox";
  if (tag === "a") return element.hasAttribute("href") ? "link" : null;
  return element.getAttribute("role") ?? IMPLICIT_ROLE[tag] ?? null;
}

function roleOf(element: Element): string | null {
  return element.getAttribute("role") ?? implicitRole(element);
}

/** Text as a name reads it: an image by its alt, an element by its own label, hidden parts left out. */
function contentText(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) return node.textContent ?? "";
  if (!(node instanceof Element) || node.getAttribute("aria-hidden") === "true" || ["script", "style", "template"].includes(node.localName)) return "";
  const own = node.getAttribute("aria-label") ?? (node.localName === "img" ? node.getAttribute("alt") : null);
  if (own?.trim()) return ` ${own} `;
  return Array.from(node.childNodes, contentText).join("");
}

function accessibleName(element: Element): string | null {
  const labelled = element.getAttribute("aria-labelledby");
  if (labelled) {
    const text = labelled.split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
    if (clean(text)) return clean(text);
  }
  const named = clean(element.getAttribute("aria-label")) ?? labelText(element);
  if (named) return named;
  if (element.localName === "input") {
    const input = element as HTMLInputElement;
    if (NON_VALUE_INPUTS.has(input.type)) return clean(input.value);
    return clean(input.placeholder) ?? clean(input.title);
  }
  if (element.localName === "img") return clean(element.getAttribute("alt")) ?? clean(element.getAttribute("title"));
  const role = roleOf(element);
  const content = role && NAME_FROM_CONTENT.has(role) ? clean(contentText(element)) : null;
  return content ?? clean(element.getAttribute("title"));
}

/** The carousel slide around an element, from its "n / N" label or Swiper's index. */
function slideOf(element: Element): Slide | null {
  const slide = element.closest('.swiper-slide, [aria-roledescription="slide"], [role="group"][aria-label]');
  if (!slide) return null;
  const position = POSITION.exec(slide.getAttribute("aria-label") ?? "");
  if (position) return { index: Number(position[1]), count: Number(position[2]) };
  const index = slide.getAttribute("data-swiper-slide-index");
  return index !== null && /^\d+$/.test(index) ? { index: Number(index) + 1, count: null } : null;
}

function isOnly(root: ParentNode, selector: string): boolean {
  try {
    return root.querySelectorAll(selector).length === 1;
  } catch {
    return false;
  }
}

function attrSelector(name: string, value: string): string {
  return `[${name}="${CSS.escape(value)}"]`;
}

/** Matches of `selector` under `root`, or none for one the browser rejects. */
function matches(root: ParentNode, selector: string): Element[] {
  try {
    return Array.from(root.querySelectorAll(selector));
  } catch {
    return [];
  }
}

/** Selectors for the element on its own, most lasting first. `bare` adds the tag alone. */
function selectors(element: Element, bare: boolean): string[] {
  const tag = CSS.escape(element.localName);
  const out: string[] = [];
  if (element.id && !/\d{3}|:/.test(element.id)) out.push(`#${CSS.escape(element.id)}`);
  for (const name of TEST_ATTRS) {
    const value = element.getAttribute(name);
    if (value) out.push(attrSelector(name, value));
  }
  for (const name of NAMING_ATTRS) {
    const value = element.getAttribute(name);
    const fleeting = (name === "aria-label" && POSITION.test(value ?? "")) || (name === "href" && (value?.includes("?") || (value?.length ?? 0) > 120));
    if (value && !fleeting) out.push(`${tag}${attrSelector(name, value)}`);
  }
  const classes = Array.from(element.classList)
    .filter((name) => !FLEETING_CLASS.test(name))
    .slice(0, 4)
    .map((name) => `.${CSS.escape(name)}`);
  out.push(...classes.map((name) => `${tag}${name}`));
  if (classes.length > 1) out.push(`${tag}${classes.join("")}`);
  if (bare) out.push(tag);
  return out;
}

/**
 * The shortest stable CSS for an element: its own selector when that is unique, else one inside the
 * nearest ancestor a selector names uniquely. A position comes last, since a re-render moves it:
 * `>> nth=` among the first few matches, else each step's place among its siblings.
 */
function cssPath(element: Element): { css: string; unique: boolean } {
  const own = selectors(element, true);
  const alone = own.find((selector) => matches(document, selector).length === 1);
  if (alone) return { css: alone, unique: true };
  let scope: { node: Element; css: string } | null = null;
  for (let node = element.parentElement; node && !scope; node = node.parentElement) {
    const css = selectors(node, false).find((selector) => matches(document, selector).length === 1);
    if (css) scope = { node, css };
  }
  const root: ParentNode = scope?.node ?? document;
  const prefix = scope ? `${scope.css} ` : "";
  const inside = own.find((selector) => matches(root, selector).length === 1);
  if (inside) return { css: prefix + inside, unique: true };
  for (const selector of own) {
    const index = matches(root, selector).indexOf(element);
    if (index >= 0 && index < NTH_CAP) return { css: `${prefix}${selector} >> nth=${index}`, unique: true };
  }
  const parts: string[] = [];
  for (let node: Element | null = element; node && node !== (scope?.node ?? document.documentElement); node = node.parentElement) {
    const current = node;
    const sameTag = Array.from(current.parentElement?.children ?? []).filter((c) => c.localName === current.localName);
    const position = sameTag.length > 1 ? `:nth-of-type(${sameTag.indexOf(current) + 1})` : "";
    parts.unshift(`${CSS.escape(current.localName)}${position}`);
  }
  const css = (scope ? [scope.css, ...parts] : parts).join(" > ");
  return { css, unique: matches(document, css).length === 1 };
}

/** Counts matching role plus name the way a replay locator would, with a cap for huge pages. */
function uniqueBy(element: Element, read: (candidate: Element) => string | null, value: string | null): boolean {
  if (!value) return false;
  const candidates = document.querySelectorAll("a,button,input,select,textarea,summary,[role]");
  if (candidates.length > NAME_SCAN_CAP) return false;
  const role = roleOf(element);
  let matches = 0;
  for (const candidate of candidates) {
    if (roleOf(candidate) === role && read(candidate) === value) matches += 1;
  }
  return matches === 1;
}

/** A slide's "n / N" is where it is, which `slideOf` keeps; as a name it would match any slide there. */
function nameOf(element: Element): string | null {
  const name = accessibleName(element);
  return name && POSITION.test(name) ? null : name;
}

/** `hit` is what the pointer touched, when the step acts on the control around it. */
function describe(element: Element, hit: Element = element): Target {
  const input = element as HTMLInputElement;
  const tag = element.localName;
  const testid = element.getAttribute("data-testid");
  const id = element.id || null;
  const nameAttr = element.getAttribute("name");
  const role = roleOf(element);
  const name = nameOf(element);
  const label = labelText(element);
  const { css, unique } = cssPath(element);
  const box = element.getBoundingClientRect();
  const raw: Hit | null = hit === element ? null : { tag: hit.localName, role: roleOf(hit), name: nameOf(hit), css: cssPath(hit).css };
  return {
    tag,
    role,
    name,
    label,
    text: tag === "input" || tag === "textarea" || tag === "select" ? null : clean(element.textContent),
    id,
    name_attr: nameAttr,
    input_type: tag === "input" ? input.type : null,
    autocomplete: element.getAttribute("autocomplete"),
    placeholder: element.getAttribute("placeholder"),
    testid,
    css,
    frame_url: location.href,
    unique: {
      testid: testid ? isOnly(document, attrSelector("data-testid", testid)) : false,
      role: uniqueBy(element, nameOf, name),
      id: id ? isOnly(document, attrSelector("id", id)) : false,
      name_attr: nameAttr ? isOnly(document, `${tag}${attrSelector("name", nameAttr)}`) : false,
      label: uniqueBy(element, labelText, label),
      css: unique,
    },
    href: element instanceof HTMLAnchorElement && element.hasAttribute("href") ? element.href : null,
    rect: [round1(box.left), round1(box.top), round1(box.width), round1(box.height)],
    slide: slideOf(element),
    hit: raw,
  };
}

function hiddenFields(): HiddenField[] {
  return Array.from(document.querySelectorAll<HTMLInputElement>("input[type=hidden]"))
    .slice(0, HIDDEN_CAP)
    .filter((field) => field.name && field.value)
    .map((field) => ({ name: field.name, value: field.value }));
}

function actionMessage(kind: ActionKind, element: Element, extra: { value?: string | null; key?: string | null; hidden?: HiddenField[]; hit?: Element } = {}): ContentMessage {
  return {
    to: "capture",
    action: { t: Date.now(), kind, target: describe(element, extra.hit), value: extra.value ?? null, key: extra.key ?? null, hidden: extra.hidden ?? [] },
  };
}

function send(kind: ActionKind, element: Element, extra: { value?: string | null; key?: string | null; hidden?: HiddenField[] } = {}): void {
  post(actionMessage(kind, element, extra));
}

function targetOf(event: Event): Element | null {
  const target = event.composedPath()[0];
  return target instanceof Element ? target : null;
}

function fieldValue(element: Element): string | null {
  if (element instanceof HTMLInputElement) return NON_VALUE_INPUTS.has(element.type) ? null : element.value;
  if (element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) return element.value;
  if (element instanceof HTMLElement && element.isContentEditable) return element.innerText;
  return null;
}

function flushInput(): void {
  if (debounceTimer) clearTimeout(debounceTimer);
  debounceTimer = null;
  const field = pendingField;
  pendingField = null;
  if (!field) return;
  const value = fieldValue(field);
  if (value !== null) send("input", field, { value });
}

/**
 * The control a press acts on: the hit element or the nearest one around it. Every pointer kind
 * goes through here, so a tap or swipe on a card's image names the card's link, as a click does.
 */
function clickable(element: Element): Element {
  return element.closest(CONTROL) ?? element;
}

/**
 * The click as the page shows it before its own handlers run, which may relabel, disable, or
 * remove the target, or send the request the click causes.
 */
function clickMessage(event: MouseEvent, raw: Element): ContentMessage | null {
  const element = clickable(raw);
  // The browser forwards a label click to its control, and that second click is the one to replay.
  if (element.localName === "label" && (element as HTMLLabelElement).control) return null;
  // Enter in a field makes the browser click the default button. The Enter is already a step.
  if (event.detail === 0 && document.activeElement !== element) return null;
  return actionMessage("click", element, { hidden: hiddenFields(), hit: raw });
}

/**
 * Replaying the gesture makes its click again, so only one of the two may become a step. A
 * carousel cancels the click that ends a swipe, and a tap the page kept from clicking replays as
 * the touch. A long drag replays as itself. A control the page let through was pressed, and its
 * click keeps a payment on its own step.
 */
function clickWins(held: HeldGesture, event: MouseEvent, raw: Element): boolean {
  if (event.defaultPrevented) return false;
  if (held.kind === "tap") return true;
  if (held.kind === "drag" && held.travel > CLICK_SLIP_PX) return false;
  return Boolean(raw.closest(CONTROL));
}

function settleClick(): void {
  const decide = pendingClick;
  pendingClick = null;
  decide?.();
}

document.addEventListener(
  "click",
  (event) => {
    if (!active || !event.isTrusted) return;
    const released = targetOf(event);
    const press = pressed;
    pressed = null;
    // A click goes to the nearest element holding both press and release. When the press opened a
    // menu, as a MUI Select does on mousedown, the release lands on its backdrop and the click on body.
    const raw = released && press?.isConnected && released !== press && released.contains(press) ? press : released;
    if (!raw) return;
    flushInput();
    settleClick();
    const message = clickMessage(event, raw);
    const held = heldGesture;
    // A tap makes one click, wherever the page's re-render moved it; a drag's lands on its own target.
    const follows = held && (held.kind === "tap" || held.target.contains(raw) || raw.contains(held.target));
    if (!follows) {
      if (message) post(message);
      return;
    }
    clearTimeout(held.timer);
    heldGesture = null;
    // Only the choice waits for the page's handlers, and a page that navigates away settles it on pagehide.
    pendingClick = () => {
      if (!clickWins(held, event, raw)) post(held.message);
      else if (message) post(message);
    };
    setTimeout(settleClick, 0);
  },
  true,
);

document.addEventListener(
  "input",
  (event) => {
    if (!active) return;
    const element = targetOf(event);
    if (!element || fieldValue(element) === null) return;
    // Leading edge: a sensitive field must seal the tab's screenshots from the first keystroke.
    const isNewField = pendingField !== element;
    if (isNewField) flushInput();
    pendingField = element;
    if (isNewField) {
      const first = element;
      send("input", first, { value: fieldValue(first) });
    }
    if (debounceTimer) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(flushInput, DEBOUNCE_MS);
  },
  true,
);

document.addEventListener(
  "change",
  (event) => {
    if (!active) return;
    const element = targetOf(event);
    if (!element) return;
    if (pendingField === element) flushInput();
    const value = fieldValue(element);
    if (value !== null) send("change", element, { value });
  },
  true,
);

document.addEventListener("focusout", () => active && flushInput(), true);

document.addEventListener(
  "submit",
  (event) => {
    if (!active) return;
    flushInput();
    const element = targetOf(event);
    if (element) send("submit", element, { hidden: hiddenFields() });
  },
  true,
);

document.addEventListener(
  "keydown",
  (event) => {
    if (!active || !event.isTrusted || !["Enter", "Tab", "Escape"].includes(event.key)) return;
    flushInput();
    const element = targetOf(event);
    if (element) send("key", element, { key: event.key, hidden: event.key === "Enter" ? hiddenFields() : [] });
  },
  true,
);

function round1(value: number): number {
  return Math.round(value * 10) / 10;
}

/**
 * A point in this frame, moved into the top frame's viewport through each frame above. Null below
 * a cross-origin frame, whose box this frame cannot see.
 */
function topPoint(x: number, y: number): { x: number; y: number } | null {
  let view: Window = window;
  try {
    while (view !== view.top) {
      const frame = view.frameElement;
      if (!frame) return null;
      const box = frame.getBoundingClientRect();
      x += box.left + frame.clientLeft;
      y += box.top + frame.clientTop;
      view = view.parent;
    }
  } catch {
    return null;
  }
  return { x, y };
}

/**
 * Event coordinates are what replay's CDP input takes, under device emulation too. Null where
 * replay could not find the point, so no gesture is recorded there.
 */
function anchorAt(element: Element, x: number, y: number): Anchor | null {
  const top = topPoint(x, y);
  if (!top) return null;
  if (window !== window.top) return { x: round1(top.x), y: round1(top.y), fx: null, fy: null };
  const box = element.getBoundingClientRect();
  const part = (offset: number, size: number) => (size > 0 ? Math.round(Math.min(1, Math.max(0, offset / size)) * 1000) / 1000 : 0.5);
  return { x: round1(x), y: round1(y), fx: part(x - box.left, box.width), fy: part(y - box.top, box.height) };
}

/** A finished drag or touch waits briefly, since the click its release may cause decides what it is. */
function holdGesture(kind: HeldGesture["kind"], target: Element, message: ContentMessage, travel = 0): void {
  releaseGesture();
  heldGesture = { kind, target, message, travel, timer: setTimeout(releaseGesture, GESTURE_CLICK_MS) };
}

function releaseGesture(): void {
  settleClick();
  const held = heldGesture;
  heldGesture = null;
  if (!held) return;
  clearTimeout(held.timer);
  post(held.message);
}

function flushWheel(): void {
  if (wheelTimer) clearTimeout(wheelTimer);
  wheelTimer = null;
  const gesture = wheel;
  wheel = null;
  if (!gesture) return;
  post({ to: "wheel", wheel: { t: gesture.t, target: describe(gesture.target), at: gesture.at, samples: gesture.samples } });
}

// Passive, so recording never changes how the page scrolls. Momentum events arrive here too.
document.addEventListener(
  "wheel",
  (event) => {
    if (!active || !event.isTrusted) return;
    const element = targetOf(event);
    if (!element) return;
    const { clientX: x, clientY: y } = event;
    if (wheel && (Math.hypot(x - wheel.x, y - wheel.y) > WHEEL_MOVE_PX || wheel.samples.length >= SAMPLE_CAP)) flushWheel();
    if (!wheel) {
      const at = anchorAt(element, x, y);
      if (!at) return;
      wheel = { t: Date.now(), start: event.timeStamp, target: element, x, y, at, samples: [] };
    }
    // The legacy fields are kept because they may separate a notched wheel from a trackpad where deltaX cannot.
    const legacy = event as WheelEvent & { wheelDeltaX?: number; wheelDeltaY?: number };
    wheel.samples.push({
      dt: round1(event.timeStamp - wheel.start),
      dx: event.deltaX,
      dy: event.deltaY,
      wdx: legacy.wheelDeltaX ?? null,
      wdy: legacy.wheelDeltaY ?? null,
      mode: event.deltaMode,
      shift: event.shiftKey,
      ctrl: event.ctrlKey,
      alt: event.altKey,
      meta: event.metaKey,
      cancelable: event.cancelable,
    });
    if (wheelTimer) clearTimeout(wheelTimer);
    wheelTimer = setTimeout(flushWheel, WHEEL_IDLE_MS);
  },
  { capture: true, passive: true },
);

/** Every second sample of a full gesture, keeping its ends and each one where it turns back or fingers change. */
function thin<T>(samples: T[], coords: (sample: T) => number[]): T[] {
  const points = samples.map(coords);
  return samples.filter((_, k) => {
    const [a, b, c] = [points[k - 1], points[k], points[k + 1]];
    if (!a || !b || !c || k % 2 === 0) return true;
    return a.length !== b.length || b.length !== c.length || b.some((value, axis) => (value - (a[axis] ?? value)) * ((c[axis] ?? value) - value) < 0);
  });
}

function dragSample(timeStamp: number, x: number, y: number, release = false): void {
  const gesture = drag;
  if (!gesture) return;
  const sample: PointerSample = { dt: round1(timeStamp - gesture.start), x: round1(x - gesture.x), y: round1(y - gesture.y) };
  const last = gesture.samples.at(-1);
  if (!release && last && last.x === sample.x && last.y === sample.y) return;
  if (gesture.samples.length >= SAMPLE_CAP) gesture.samples = thin(gesture.samples, (s) => [s.x, s.y]);
  gesture.samples.push(sample);
  if (!gesture.moved && Math.hypot(sample.x, sample.y) > DRAG_SLOP_PX) {
    gesture.moved = true;
    gesture.described = describe(gesture.target, gesture.hit);
  }
}

function endDrag(timeStamp: number, x: number | null, y: number | null): void {
  const gesture = drag;
  if (!gesture) return;
  const last = gesture.samples.at(-1) ?? { x: 0, y: 0 };
  dragSample(timeStamp, x ?? gesture.x + last.x, y ?? gesture.y + last.y, true);
  drag = null;
  if (!gesture.described) return;
  const travel = gesture.samples.reduce((far, s) => Math.max(far, Math.hypot(s.x, s.y)), 0);
  holdGesture("drag", gesture.target, { to: "drag", drag: { t: gesture.t, target: gesture.described, at: gesture.at, samples: gesture.samples } }, travel);
}

document.addEventListener(
  "pointerdown",
  (event) => {
    if (!active) return;
    flushInput();
    // A new press ends the wait for the last gesture's click: whatever it clicks is its own.
    if (event.isTrusted) releaseGesture();
    const hit = targetOf(event);
    pressed = event.isTrusted && event.button === 0 ? hit : null;
    if (!event.isTrusted || event.pointerType !== "mouse" || event.button !== 0 || !hit) return;
    const element = clickable(hit);
    const { clientX: x, clientY: y } = event;
    const at = anchorAt(element, x, y);
    if (!at) return;
    drag = { t: Date.now(), start: event.timeStamp, pointer: event.pointerId, target: element, hit, x, y, at, samples: [{ dt: 0, x: 0, y: 0 }], moved: false, described: null, native: false };
  },
  true,
);
document.addEventListener(
  "pointermove",
  (event) => {
    if (!drag || drag.native || event.pointerId !== drag.pointer || !event.isTrusted) return;
    // The button came up outside the page, where no pointerup reaches it.
    if ((event.buttons & 1) === 0) drag = null;
    else dragSample(event.timeStamp, event.clientX, event.clientY);
  },
  { capture: true, passive: true },
);
document.addEventListener(
  "pointerup",
  (event) => {
    if (drag && !drag.native && event.pointerId === drag.pointer) endDrag(event.timeStamp, event.clientX, event.clientY);
  },
  true,
);
// A native drag and drop takes the pointer over. Its moves then arrive as dragover, every 50 ms.
document.addEventListener("dragstart", () => drag && (drag.native = true), true);
document.addEventListener("pointercancel", (event) => drag && event.pointerId === drag.pointer && (drag.native = true), true);
document.addEventListener(
  "dragover",
  (event) => {
    if (drag?.native && event.isTrusted) dragSample(event.timeStamp, event.clientX, event.clientY);
  },
  { capture: true, passive: true },
);
document.addEventListener("dragend", (event) => drag?.native && endDrag(event.timeStamp, null, null), true);

function touchSample(event: TouchEvent): void {
  const gesture = touch;
  if (!gesture) return;
  const points: TouchPoint[] = Array.from(event.touches, (finger) => {
    let id = gesture.ids.get(finger.identifier);
    if (id === undefined) {
      id = gesture.ids.size;
      gesture.ids.set(finger.identifier, id);
    }
    return { id, x: round1(finger.clientX - gesture.x), y: round1(finger.clientY - gesture.y) };
  });
  gesture.fingers = Math.max(gesture.fingers, points.length);
  if (points.some((p) => Math.hypot(p.x, p.y) > TOUCH_SLOP_PX)) gesture.moved = true;
  const last = gesture.samples.at(-1);
  if (last && JSON.stringify(last.points) === JSON.stringify(points)) return;
  if (gesture.samples.length >= SAMPLE_CAP) gesture.samples = thin(gesture.samples, (s) => s.points.flatMap((p) => [p.x, p.y]));
  gesture.samples.push({ dt: round1(event.timeStamp - gesture.start), points });
}

// Passive like the wheel. Under DevTools touch emulation the mouse arrives here as touches.
document.addEventListener(
  "touchstart",
  (event) => {
    if (!active || !event.isTrusted) return;
    if (!touch) {
      releaseGesture();
      const hit = targetOf(event);
      const first = event.changedTouches[0];
      if (!hit || !first) return;
      const element = clickable(hit);
      const { clientX: x, clientY: y } = first;
      const at = anchorAt(element, x, y);
      if (!at) return;
      touch = { t: Date.now(), start: event.timeStamp, target: element, hit, x, y, at, ids: new Map(), samples: [], moved: false, fingers: 0 };
    }
    touchSample(event);
  },
  { capture: true, passive: true },
);
document.addEventListener("touchmove", (event) => event.isTrusted && touchSample(event), { capture: true, passive: true });
for (const type of ["touchend", "touchcancel"] as const) {
  document.addEventListener(
    type,
    (event) => {
      const gesture = touch;
      if (!gesture || !event.isTrusted) return;
      touchSample(event);
      if (event.touches.length > 0) return;
      touch = null;
      const cancelled = type === "touchcancel";
      // A tap or long press is its click when one follows, and a touch step when none does.
      const kind = gesture.moved || gesture.fingers > 1 || cancelled ? "touch" : "tap";
      holdGesture(kind, gesture.target, { to: "touch", touch: { t: gesture.t, target: describe(gesture.target, gesture.hit), at: gesture.at, samples: gesture.samples, cancelled } });
    },
    { capture: true, passive: true },
  );
}

/**
 * DevTools device emulation sizes the screen to the device, and the available screen with it.
 * `innerWidth` then follows the page's layout width, not the device, so the size comes from the
 * screen. Responsive mode keeps the window's outer size; a device keeps the page's inner size.
 */
function reportViewport(): void {
  if (!active || window !== window.top) return;
  const { width, height } = screen;
  const fills = (w: number, h: number) => w === width && h === height;
  const emulated = fills(screen.availWidth, screen.availHeight) && (fills(innerWidth, innerHeight) || fills(outerWidth, outerHeight));
  post({
    to: "viewport",
    viewport: {
      t: Date.now(),
      width: emulated ? width : innerWidth,
      height: emulated ? height : innerHeight,
      screen_width: width,
      screen_height: height,
      dpr: devicePixelRatio,
      touch: navigator.maxTouchPoints,
      mobile: (navigator as Navigator & { userAgentData?: { mobile: boolean } }).userAgentData?.mobile ?? null,
      user_agent: navigator.userAgent,
    },
  });
}

window.addEventListener("resize", () => {
  if (!active) return;
  if (viewportTimer) clearTimeout(viewportTimer);
  viewportTimer = setTimeout(reportViewport, VIEWPORT_DEBOUNCE_MS);
});
window.addEventListener("pagehide", () => {
  flushWheel();
  releaseGesture();
});

// Stopping asks every frame for the input it still holds, and closes input once each has answered.
chrome.runtime.onMessage.addListener((message: { to?: string }, _sender, respond) => {
  if (message?.to !== "flush") return false;
  flushInput();
  flushWheel();
  releaseGesture();
  void Promise.all([...inflight]).then(() => respond(true));
  return true;
});
