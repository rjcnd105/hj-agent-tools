import { recipientKey, validDeliveryStatus } from "./agent-delivery.js";

const validId = (value) => typeof value === "string" && /^[\w-]+\.[\w-]+$/.test(value);
const adeKey = /^ade:[\w-]+:[\w-]+$/;
const hcKey = /^hc:[\w-]+:H\d+$/;
const text = (value) => typeof value === "string" && value.trim().length > 0;
const optionalText = (value) => value == null || typeof value === "string";
const validAnswer = (a) => a && optionalText(a.choice) && optionalText(a.text) &&
  (a.delivery_id === null || validId(a.delivery_id)) &&
  (a.delivery === null || (a.delivery_id !== null && validDeliveryStatus(a.delivery)));

function validCard(card) {
  return card?.v === 1 && (card.owner === "ade" ? adeKey.test(card.key) : card.owner === "hj-team" && hcKey.test(card.key)) &&
    ["decision", "action", "form"].includes(card.kind) && ["open", "answered", "dismissed", "done"].includes(card.state) &&
    ["hold", "proceed"].includes(card.while_pending) && text(card.rev) && text(card.question) &&
    Number.isSafeInteger(card.created_ms) && Number.isSafeInteger(card.updated_ms) &&
    card.source && typeof card.source === "object" && Array.isArray(card.linked) && card.linked.every(validId) &&
    Array.isArray(card.options) && card.options.every(o => text(o?.id) && text(o.label) &&
      [o.summary, o.gain, o.cost, o.next, o.revert].every(optionalText)) &&
    (card.state === "open" ? card.answer === null : validAnswer(card.answer));
}

// Reject an unreadable list as a whole so a transient failure doesn't erase
// the last snapshot. One malformed row shouldn't hide the other questions.
export function parseCards(json) {
  const data = typeof json === "string" ? JSON.parse(json) : json;
  if (data?.v !== 1 || !Array.isArray(data.cards) || !Array.isArray(data.pointers ?? [])) {
    throw new Error("Invalid decision list");
  }
  const cards = data.cards.filter(validCard);
  const pointers = (data.pointers ?? []).filter(p => validId(p?.id) && adeKey.test(p.link) && text(p.state));
  return { cards, pointers, rejected: data.cards.length - cards.length + (data.pointers?.length ?? 0) - pointers.length };
}

export function mergeLinked(adeCards, { cards: human = [], pointers = [] }) {
  const byKey = new Map(adeCards.map(c => [c.key, { ...c, linked: [...c.linked] }]));
  const mirror = [];
  for (const pointer of pointers) {
    const { id, link, state, run, parent, slice } = pointer;
    let card = byKey.get(link);
    if (!card) {
      if (state !== "open") continue;
      card = {
        v: 1, key: link, owner: "ade", kind: "decision", category: "decision", state: "open", missing: true,
        rev: "missing", question: "연결된 보고서 없음", context: link, options: [], recommend: null, while_pending: "hold",
        source: { run, parent, slice }, report: null, recipient: null, created_ms: 0, updated_ms: 0, answer: null, linked: [],
      };
      byKey.set(link, card);
    }
    if (!card.linked.includes(id)) card.linked.push(id);
    // Keep the report author as the ADE recipient. A pointer's PO stamp is
    // for flow membership only; multiple ended runs may link the same report.
    (card.linkedPointers ??= []).push(pointer);
    if (state === "open" && card.answer?.delivery_id) mirror.push(`${id}=${card.answer.delivery_id}`);
  }
  return { cards: [...byKey.values(), ...human], mirror };
}

export const triageKey = (card) => `${card.key}@${card.rev}`;
export const isUnread = (card, triage = {}) => card.state === "open" && !triage[triageKey(card)]?.seen;
const snoozed = (card, triage, now) => triage[triageKey(card)]?.until > now;

export function answerSummary(card) {
  const answer = card?.answer;
  if (!answer) return null;
  const optionIndex = answer.choice != null ? (card.options?.findIndex(o => o.id === answer.choice) ?? -1) : -1;
  const option = optionIndex >= 0 ? card.options[optionIndex] : null;
  const choiceLabel = option?.label ?? (answer.choice != null ? String(answer.choice) : null);
  const dismissed = card.state === "dismissed";
  let note = typeof answer.text === "string" ? answer.text.trim() : "";
  if (dismissed && /^dismissed$/i.test(note)) note = "";
  if (choiceLabel && note) {
    // hj-team records "<choiceId>: <label>" as answer.text when resolved by choice.
    const dupes = [choiceLabel, `${answer.choice}: ${choiceLabel}`, `${answer.choice} · ${choiceLabel}`];
    if (dupes.includes(note)) note = "";
  }
  const parts = [choiceLabel, note].filter(Boolean);
  return {
    choiceId: answer.choice ?? null,
    choiceNumber: optionIndex >= 0 ? optionIndex + 1 : null,
    choiceLabel,
    note: note || null,
    dismissed,
    text: parts.join(" · ") || null,
  };
}

export function groupCards(cards, triage = {}, now = Date.now()) {
  const groups = { hold: [], proceed: [], action: [], snoozed: [], answered: [] };
  for (const card of cards) {
    const group = card.state !== "open" ? "answered" : snoozed(card, triage, now) ? "snoozed" :
      card.kind === "decision" ? card.while_pending : "action";
    groups[group].push(card);
  }
  const newest = (a, b) => b.created_ms - a.created_ms || a.key.localeCompare(b.key);
  for (const group of [groups.hold, groups.proceed, groups.action]) group.sort(newest);
  groups.answered.sort((a, b) => b.updated_ms - a.updated_ms || newest(a, b));
  groups.snoozed.sort((a, b) => triage[triageKey(a)].until - triage[triageKey(b)].until || newest(a, b));
  return groups;
}

export function countCards(cards, triage = {}, now = Date.now()) {
  let open = 0, unread = 0;
  for (const card of cards) {
    if (card.state !== "open" || snoozed(card, triage, now)) continue;
    open++;
    if (isUnread(card, triage)) unread++;
  }
  return { open, unread };
}

export function cardsForParent(cards, { runIds, parent, parentKey, terminalKeys }) {
  const runs = new Set(runIds), keys = new Set(terminalKeys);
  const belongs = (source, recipient) => runs.has(source.run) || Boolean(parent && source.parent === parent &&
    (!parentKey || recipientKey(recipient) === parentKey));
  return cards.filter(card => {
    if (card.linked.some(id => runs.has(id.split(".")[0]))) return true;
    if (card.linkedPointers?.some(pointer => belongs(pointer, pointer.recipient))) return true;
    if (card.source.run) return belongs(card.source, card.recipient);
    const key = recipientKey(card.recipient);
    return Boolean(key && keys.has(key));
  });
}

export function recipientFor(card, liveTerminals) {
  const key = recipientKey(card.recipient);
  const recipient = key && liveTerminals.find(term => term.state === "live" && recipientKey(term) === key);
  return recipient ? { recipient, isOriginal: true } : null;
}

export function answerCommand(card, { choice, text: note, replace, dismiss = false } = {}) {
  const { owner, key, rev } = card;
  if (card.missing || card.kind === "form") throw new Error("보고서에서 확인하세요.");
  const ade = owner === "ade";
  if (!(ade ? adeKey.test(key) : owner === "hj-team" && hcKey.test(key))) throw new Error("Invalid decision key");
  if (choice != null && !card.options.some(o => o.id === choice)) throw new Error("Invalid choice");
  if (!dismiss && card.kind === "decision" && choice == null && !text(note)) throw new Error("답변을 입력하세요.");
  const [, run, id] = key.split(":");
  const args = ade ? ["decision", dismiss ? "dismiss" : "answer", `${run}:${id}`] : ["human", "resolve", id, "--run", run];
  args.push("--rev", rev, "--json");
  if (dismiss) {
    if (!ade) args.push("--dismiss");
  } else {
    if (choice != null) args.push("--choice", choice);
    if (replace) args.push("--replace", replace);
    if (text(note)) args.push(...(ade ? [`--text=${note}`] : ["--", note]));
  }
  return { owner, args };
}
