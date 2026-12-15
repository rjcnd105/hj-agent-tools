import { authorKey } from "./model.js";

export const PROMPTS = ["이해 안 됨", "더 깊게", "예시", "근거"];
export const HEAD_FIELDS = ["goal", "verdict", "ask", "risk"];
export const headAnchorId = (field) => `head:${field}`;
export const isHeadAnchor = (block) => typeof block === "string" && block.startsWith("head:");
export const headAnchorBlocks = (model) => {
  const head = model?.head;
  if (!head) return [];
  return HEAD_FIELDS.flatMap((field) => {
    const text = head[field];
    return text?.t ? [{ id: headAnchorId(field), kind: "head", md: text.t }] : [];
  });
};
export const anchorSlot = ({ block, row }) => JSON.stringify([block, row ?? null]);

// ADE stores decision records as pins. Older views only identify the current
// record by its delivery ID; an ordinary question on the same row is still a pin.
export const isDecisionPin = (thread, cards) => thread.decide != null || cards?.get(thread.id)?.kind === "decision";

export function pinModel(model) {
  const at = new Map(), outdated = [], placed = [];
  const allIds = [
    ...headAnchorBlocks(model).map(({ id }) => id),
    ...(model.sections ?? []).flatMap((section) => section.blocks).map(({ id }) => id),
  ];
  const order = new Map(allIds.map((id, i) => [id, i]));
  const cardByDeliveryId = new Map((model.decisions ?? []).filter((card) => card.answer?.delivery_id)
    .map((card) => [card.answer.delivery_id, card]));
  const pins = [], decisionReplies = new Map();
  for (const thread of model.pins ?? []) {
    if (isDecisionPin(thread, cardByDeliveryId)) {
      if (thread.replies?.length) decisionReplies.set(thread.id, thread.replies);
      continue;
    }
    const pin = { ...thread, number: pins.length + 1 };
    pins.push(pin);
    const { location } = pin;
    if (pin.outdated || !order.has(location?.block)) { outdated.push(pin); continue; }
    placed.push(pin);
    const key = anchorSlot(location);
    if (!at.has(key)) at.set(key, []);
    at.get(key).push(pin);
  }
  placed.sort((a, b) => order.get(a.location.block) - order.get(b.location.block) ||
    (a.location.row ?? -1) - (b.location.row ?? -1) || a.number - b.number);
  return { at, outdated, placed, pins, feedback: model.feedback ?? [], cardByDeliveryId, decisionReplies };
}

// TextView's text is trimmed like Copy and omits Markdown syntax. Its range,
// when available, refers to the actual Markdown the CLI verifies.
export function selectedAnchor(block, selection) {
  const { start, end } = selection?.range ?? {};
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end <= start || end > block.md.length) return null;
  const split = (n) => n > 0 && n < block.md.length && /[\uD800-\uDBFF]/.test(block.md[n - 1]) && /[\uDC00-\uDFFF]/.test(block.md[n]);
  const quote = block.md.slice(start, end);
  return quote.trim() && !split(start) && !split(end) ? { block: block.id, quote, range: { start, end } } : null;
}

export const feedbackTarget = { kind: "feedback" };
export const entryTarget = (id, switchIndex) => ({ kind: "entry", id, switchIndex });
export const pinTarget = (version, anchor) => ({ kind: "pin", version, anchor });
export const replyTarget = (id, location = null) => ({ kind: "reply", id, location });
export function draftId(target) {
  if (target.kind === "feedback") return "feedback";
  if (target.kind === "reply" || target.kind === "entry") return `${target.kind}:${target.id}`;
  const { block, row, range } = target.anchor;
  return JSON.stringify([target.version, block, row ?? null, range?.start ?? null, range?.end ?? null]);
}

export function commentArgs(artifact, target, body, prompt) {
  if (target.kind === "reply") return ["comment", "reply", `--body=${body}`, "--", target.id];
  const args = ["comment", "add"];
  if (target.kind === "highlight") {
    const { block, quote, range } = target.anchor;
    args.push(`--version=${target.version}`, `--block=${block}`, `--quote=${quote}`);
    if (range) args.push(`--start=${range.start}`, `--end=${range.end}`);
    args.push("--highlight", "--", artifact);
    return args;
  }
  if (target.kind === "pin") {
    const { block, row, quote, range } = target.anchor;
    args.push(`--version=${target.version}`, `--block=${block}`);
    if (row != null) args.push(`--row=${row}`); // The CLI derives the row's quote.
    if (range) args.push(`--quote=${quote}`, `--start=${range.start}`, `--end=${range.end}`);
  }
  if (target.kind === "entry") args.push(`--entry=${target.id}`);
  args.push(target.kind === "entry" && target.switchIndex != null ? `--switch=${target.switchIndex}`
    : prompt ? `--prompt=${prompt}` : `--body=${body}`, "--", artifact);
  return args;
}

export const draftStorageKey = (store, id) => `hj-artifacts.drafts:${JSON.stringify([store, id])}`;
export const recipientStorageKey = (store, id) => `hj-artifacts.recipient:${JSON.stringify([store, id])}`;
export const DRAFT_DELAY = 400;

function readDrafts(storage, key) {
  try { return new Map(JSON.parse(storage.getItem(key) ?? "[]")); }
  catch { return new Map(); }
}

export const hasDrafts = (storage, store, id) =>
  [...readDrafts(storage, draftStorageKey(store, id)).values()].some((draft) => draft.text.trim());

const draftSession = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
let draftSequence = 0;

export class Drafts {
  constructor(storage, key) { this.storage = storage; this.key = key; this.pending = new Map(); }
  entries() {
    const result = readDrafts(this.storage, this.key);
    for (const [id, draft] of this.pending) {
      if (result.get(id)?.pendingRevision === draft.revision) result.set(id, draft);
    }
    for (const [id, draft] of result) if (!draft.text.trim()) result.delete(id);
    return result;
  }
  snapshot(target) { return this.entries().get(draftId(target)); }
  get(target) { return this.snapshot(target)?.text ?? ""; }
  prepareSend(target) {
    // Store the submitted revision before a second viewer can replace it.
    const id = draftId(target);
    if (this.pending.has(id)) this.flush([id]);
    return this.snapshot(target);
  }
  reserve(target, text) {
    const id = draftId(target), draft = { target, text, revision: `${draftSession}-${++draftSequence}` };
    const values = readDrafts(this.storage, this.key);
    // Record edit order while the input callback still owns pane scope. Only
    // that revision may replace the last saved text when its timer fires.
    values.set(id, { ...(values.get(id) ?? { target, text: "" }), pendingRevision: draft.revision });
    this.write(values);
    this.pending.set(id, draft);
    return draft;
  }
  change(target, text, schedule, done = () => {}) {
    const id = draftId(target), draft = this.reserve(target, text);
    schedule(DRAFT_DELAY, (cx) => {
      if (this.pending.get(id) !== draft) return;
      this.flush([id]);
      done(cx);
    });
  }
  flush(ids = [...this.pending.keys()]) {
    if (!ids.length) return;
    const values = readDrafts(this.storage, this.key);
    for (const id of ids) {
      const draft = this.pending.get(id);
      this.pending.delete(id);
      if (!draft || values.get(id)?.pendingRevision !== draft.revision) continue;
      if (draft.text.trim()) values.set(id, draft);
      else values.delete(id);
    }
    this.write(values);
  }
  write(values) {
    if (values.size) this.storage.setItem(this.key, JSON.stringify([...values]));
    else this.storage.removeItem(this.key);
  }
  sent(target, draft) {
    const id = draftId(target), values = readDrafts(this.storage, this.key), current = values.get(id);
    if (!draft || !current || current.pendingRevision || current.text !== draft.text || current.revision !== draft.revision) return false;
    values.delete(id);
    this.write(values);
    return true;
  }
  discard(target) {
    this.reserve(target, "");
    this.flush([draftId(target)]);
  }
}

export function recipientChoice(author, live, space, chosen) {
  const authorAgent = live.get(authorKey(author));
  if (authorAgent) return { recipient: authorAgent, isAuthor: true, options: [], chosen };
  const options = space == null ? [] : [...live].filter(([, agent]) => agent.space === space)
    .map(([key, agent]) => ({ key, agent, disabled: agent.status === "blocked",
      group: author?.cwd && author.cwd === agent.cwd ? "같은 폴더" : "이 공간" }))
    .sort((a, b) => Number(a.group !== "같은 폴더") - Number(b.group !== "같은 폴더"));
  const match = options.find((option) => option.key === chosen);
  return { recipient: match && !match.disabled ? match.agent : null, isAuthor: false, options, chosen: match?.key ?? null };
}
