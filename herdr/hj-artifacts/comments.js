import { div } from "gpui-kit";
import { h_flex, Popup, Textarea, TextareaState, v_flex } from "gpui-base";
import { unzoom } from "./scroller.js";
import { exec, terminals } from "herdr";
import { deliveryActionState } from "./agent-delivery.js";
import { label, markdown, tone } from "./blocks.js";
import { hasOpenAsk, hasOpenSwitch, historyBlock, historyModel, historyRows, pendingSwitchIndex } from "./history-model.js";
import { canRetryDelivery, deliveryRecoveryAt, needsDeliveryStatus } from "./comment-delivery.js";
import { anchorSlot, commentArgs, draftId, Drafts, draftStorageKey, entryTarget, feedbackTarget, isDecisionPin, isHeadAnchor, pinModel, pinTarget,
  PROMPTS, recipientChoice, recipientStorageKey, replyTarget, selectedAnchor } from "./comments-model.js";

const stop = (_e, cx) => cx.stop_propagation();
const textareaOptions = { rows: 2 };
const detail = (a) => [a?.program?.name || a?.app, a?.space_name, a?.tab_name, a?.address].filter(Boolean).join(" · ");
const firstLine = (error) => String(error?.message ?? error).trim().split(/\r?\n/, 1)[0];
const sendLabel = "보내기 ⌘↵";
const filters = { All: "전체", Feedback: "의견", Pins: "핀", Choices: "선택", Questions: "질문" };
const historyPrompt = { choice: "왜", qa: "더 쉽게" };
const menuLabels = { "더 깊게": "더 깊게 설명", "예시": "예시 보여줘", "근거": "근거 확인" };
const lineClamp = (node, size, lines) => node.max_h((size + 5) * lines).overflow_hidden();
const clock = (ms) => {
  const date = new Date(ms), two = (n) => String(n).padStart(2, "0");
  return `${date.getMonth() + 1}/${date.getDate()} ${two(date.getHours())}:${two(date.getMinutes())}`;
};
const statusLabel = (status) => ({ idle: "대기 중", working: "작업 중", done: "완료", blocked: "막힘" })[status] ?? "상태 알 수 없음";
const deliveryReason = (item) => item.reason === "Claim token missing from ADE" ? "ade가 전송 예약 토큰을 반환하지 않았습니다"
  : ({ "recipient-ended": "수신자가 종료됐습니다", "already-sent": "이미 보낸 의견입니다", "already-claimed": "다른 창에서 전송을 예약했습니다",
    prepare: "의견을 준비하지 못했습니다", claim: "전송을 예약하지 못했습니다", release: "전송 예약을 해제하지 못했습니다",
    transport: "수신자에게 보내지 못했습니다", receipt: "전달 여부를 기록하지 못했습니다" })[item.code] ?? "전달 여부를 확인하지 못했습니다";
export const GUTTER = 28;
export const SIDEBAR = 340;
export const SHEET_BREAK = 760;

export function commentControl(t, id, text, act, { tooltip, active = false, color = t.muted, size = 24, outside, onMouseDown } = {}) {
  return div().id(id).h(size).min_w(24).px(4).flex_none().flex().items_center().justify_center().rounded(4)
    .text_size(11).text_color(act ? color : t.dim).when(active, (e) => e.bg(t.selected))
    .when(Boolean(tooltip), (e) => e.tooltip(tooltip))
    .when(Boolean(outside), (e) => e.on_mouse_down_out((_event, cx) => outside(cx)))
    .when(Boolean(act), (e) => e.cursor_pointer().hover((s) => s.bg(t.hover))
      .on_mouse_down("left", (ev, cx) => { cx.stop_propagation(); onMouseDown?.(ev, cx); })
      .on_click((_e, cx) => act(cx))).child(text);
}

// One instance per retained Viewer. The CLI owns threads and their placement;
// this object only owns the active composer, picker and view preferences.
export class Comments {
  constructor({ id, location, delivery, decisionDelivery, inbox, focus, reload, jump, go, qa, redraw, timelineScroll, onOpenLink }) {
    Object.assign(this, { id, location, delivery, decisionDelivery, inbox, focus, reload, jump, go, qa, redraw, timelineScroll, onOpenLink });
    this.renderRevision = 0;
    this.drafts = new Drafts(localStorage, draftStorageKey(location.store, id));
    this.recipientKey = recipientStorageKey(location.store, id);
    this.chosen = localStorage.getItem(this.recipientKey);
    this.filter = "All";
    this.openOnly = true;
    this.expanded = new Set();
    this.collapsedDecisions = new Set();
    this.historyBlockFilter = null;
    this.sentAsks = new Map();
    this.askWriteEpoch = 0;
    this.feedback = this.createComposer(feedbackTarget);
    this.lastOptions = [];
  }
  notify(cx) {
    this.renderRevision++;
    if (this.redraw) this.redraw(cx);
    else cx.notify();
  }
  createComposer(target) {
    const placeholder = { pin: "이 핀에 달 의견", reply: "이 의견에 답글 달기", feedback: "보고서 전체에 대한 의견",
      entry: "이 항목에 대한 질문" }[target.kind];
    const text = this.drafts.get(target);
    const input = TextareaState.new({ ...textareaOptions, placeholder, value: text });
    input.set_auto_grow(2, 5);
    const box = { target, input, text };
    input.on("change", (_e, cx) => this.change(box, cx));
    input.on("submit", (e, cx) => { if (e.secondary && !e.shift) this.submit(box, cx); });
    input.on("focus", () => { this.focused = box; });
    input.on("blur", () => { if (this.focused === box) this.focused = null; });
    return box;
  }
  change(box, cx) {
    this.focused = box;
    box.text = box.input.value();
    this.drafts.change(box.target, box.text, (ms, fn) => cx.timer.after(ms, fn), (cx) => this.notify(cx));
    this.notify(cx);
  }
  release() {
    this.closed = true;
    this.closePicker();
    this.drafts.flush();
    this.editor?.input.release();
    this.feedback.input.release();
    this.direct?.input.release();
  }
  begin(box, cx) {
    cx.timer.after(0, () => {
      if (!this.closed && (this.editor === box || (this.feedback === box && this.open))) box.input.focus();
    });
    this.notify(cx);
  }
  endEdit(cx) {
    if (this.editor) {
      this.drafts.flush();
      this.editor.input.release();
      this.editor = null;
      this.focused = null;
    }
    this.focus();
    this.notify(cx);
  }
  closeSidebar(cx) {
    this.drafts.flush();
    this.closePicker();
    this.historyArmed = null;
    if (this.editorSide) this.endEdit(cx);
    this.feedback.input.blur();
    this.open = false;
    this.sideKeys = false;
    this.focus();
    this.notify(cx);
  }
  openHistory(cx) {
    this.open = true;
    this.sideKeys = true;
    this.focus();
    this.notify(cx);
  }
  toggle(cx) {
    if (this.open) this.closeSidebar(cx);
    else this.openHistory(cx);
  }
  compose(target, cx, { side = false } = {}) {
    if (this.editor && draftId(this.editor.target) !== draftId(target)) this.endEdit(cx);
    if (!this.editor) this.editor = this.createComposer(target);
    this.editorSide = side;
    if (side) this.open = true;
    this.begin(this.editor, cx);
  }
  feedbackFocus(cx) { this.open = true; this.sideKeys = true; this.begin(this.feedback, cx); }
  beginReportRead() {
    const writesBeforeRead = this.askWriteEpoch;
    return (model) => {
      this.syncModel(model);
      // This snapshot covers completed writes even if an ask was deleted before it could be seen.
      for (const [entry, write] of this.sentAsks) if (write <= writesBeforeRead) this.sentAsks.delete(entry);
    };
  }
  syncModel(model) {
    if (this.model === model) return;
    if (this.model?.version !== model.version) this.pinMenu = null;
    this.model = model;
    this.projection = pinModel(model);
    this.history = historyModel(model, this.projection);
    this.cardByDeliveryId = this.projection.cardByDeliveryId;
    if (this.selection && this.selection.version !== model.version) this.selection = null;
    this.blocks = model.sections.flatMap((section) => section.blocks);
    if (!this.blocks.some((b) => b.id === this.cursor)) this.cursor = null;
    if (!this.blocks.some((b) => b.id === this.historyBlockFilter)) this.historyBlockFilter = null;
  }
  historyTitle(model) { this.syncModel(model); return this.history.title; }
  update(model, narrow) {
    this.syncModel(model);
    this.draftEntries = this.drafts.entries();
    this.deliveryItems = this.delivery.read(this.location.store);
    this.decisionItems = this.decisionDelivery?.read(this.location.store);
    if (this.open == null) this.open = !narrow && Boolean(this.projection.pins.length || this.projection.feedback.length ||
      this.draftEntries.size || this.history.decisions.some(row => row.state === "answered"));
  }
  syncRecipient(live, space, cx) {
    const before = this.choice;
    this.choice = recipientChoice(this.model?.author, live, space, this.chosen);
    if (this.chosen && !live.has(this.chosen)) {
      this.chosen = null;
      localStorage.removeItem(this.recipientKey);
    }
    if (before?.isAuthor && !this.choice.isAuthor) this.ended = before.recipient?.name || before.recipient?.address;
    if (this.choice.isAuthor) this.closePicker();
    this.lastOptions = this.choice.options;
    if (this.picker && this.pickerIndex >= this.lastOptions.length) this.pickerIndex = Math.max(0, this.lastOptions.length - 1);
  }
  closePicker() {
    this.picker = false;
    this.pendingPrompt = null;
  }
  openPicker(cx) {
    if (this.choice?.isAuthor) return;
    if (this.picker) { this.closePicker(); this.notify(cx); return; }
    this.open = true;
    this.picker = true;
    this.pickerIndex = 0;
    this.feedback.input.blur();
    this.editor?.input.blur();
    this.focus();
    this.notify(cx);
  }
  choose(option, cx) {
    if (!option || option.disabled) return;
    this.chosen = option.key;
    this.choice = { ...this.choice, recipient: option.agent, chosen: option.key };
    localStorage.setItem(this.recipientKey, this.chosen);
    const pending = this.picker ? this.pendingPrompt : null;
    this.closePicker();
    this.ended = null;
    if (pending) this.send(pending.target, "", pending.prompt, cx);
    this.notify(cx);
  }
  async ade(args) {
    const result = await exec(this.location.cli, ["--store", this.location.store, ...args], { timeout: 10000 });
    if (result.code !== 0) throw new Error(result.stderr.trim() || `ade exited ${result.code}`);
    return result.stdout.trim();
  }
  submit(box, cx) {
    const body = box.input.value().trim();
    if (body) this.send(box.target, body, null, cx, box);
  }
  canSendTarget(target, prompt) {
    if (target.kind !== "entry") return true;
    const entry = this.history?.byId.get(target.id);
    if (!entry) return false;
    if (prompt) return historyPrompt[entry.kind] === prompt && !this.waitingForAnswer(entry.id);
    return target.switchIndex == null || (entry.kind === "choice" && Boolean(entry.over[target.switchIndex]));
  }
  send(target, body, prompt, cx, box = null) {
    if (this.closed || this.busy || !this.canSendTarget(target, prompt)) return;
    if (target.kind === "entry" && prompt) this.expanded.add(target.id);
    const { recipient, isAuthor } = this.choice ?? {};
    if (!recipient) {
      if (prompt || target.switchIndex != null) this.pendingPrompt = { target, prompt };
      if (!this.picker) this.openPicker(cx);
      return;
    }
    if (target.kind === "pin" && target.version !== this.model.version) {
      this.error = `v${target.version} 초안입니다. v${this.model.version}에서 새 핀을 만드세요.`;
      this.notify(cx);
      return;
    }
    const current = box && this.drafts.prepareSend(target);
    const draft = current && current.text === box.text ? current : null;
    this.error = null;
    this.busy = draftId(target);
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        // A picker or a scheduled task may have waited while the report changed.
        if (target.kind === "entry" && (this.closed || !this.canSendTarget(target, prompt))) return;
        const id = await this.ade(commentArgs(this.id, target, body, prompt));
        if (!id) throw new Error("ade did not return a comment ID");
        this.delivery.send(this.location, id, recipient, isAuthor, cx);
        const sentDraft = draft && this.drafts.sent(target, draft);
        if (!this.closed) {
          if (sentDraft && box.text === draft.text) {
            if (box === this.feedback) {
              box.input.set_value(""); box.text = ""; box.input.blur(); this.focus();
            } else if (box === this.editor) this.endEdit(cx);
          }
          this.expanded.add(target.kind === "reply" || target.kind === "entry" ? target.id : id);
          if (target.kind === "entry" && prompt) this.sentAsks.set(target.id, ++this.askWriteEpoch);
          this.reload(cx);
        }
      } catch (error) {
        this.error = "의견을 저장하지 못했습니다. 초안은 남아 있습니다.";
        this.errorDetail = firstLine(error);
      } finally { this.busy = null; if (!this.closed) this.notify(cx); }
    });
  }
  mutate(action, thread, cx) {
    if (this.busy || isDecisionPin(thread, this.cardByDeliveryId)) return;
    this.busy = thread.id;
    this.error = null;
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        await this.ade(["comment", action, "--", thread.id]);
        if (action === "delete" || action === "resolve") {
          const ids = [thread.id, ...(thread.replies ?? []).map((r) => r.id)];
          this.delivery.cancel(this.location, ids, cx);
          this.decisionDelivery?.cancel(this.location, ids, cx);
        }
        if (action === "delete") {
          this.drafts.discard(replyTarget(thread.id));
          if (!this.closed && this.editor?.target.id === thread.id) this.endEdit(cx);
        }
        if (!this.closed) this.reload(cx);
      } catch (error) {
        this.error = "의견 상태를 바꾸지 못했습니다.";
        this.errorDetail = firstLine(error);
      } finally { this.busy = null; if (!this.closed) this.notify(cx); }
    });
  }
  onSelection(block, event, cx) {
    const anchor = selectedAnchor(block, event);
    if (event && this.qa) this.selectionEvent = { block: block.id, text: event.text, range: event.range ?? null, mapped: Boolean(anchor) };
    if (anchor) {
      this.holdSelection = null;
      this.selection = { anchor, version: this.model.version };
      this.cursor = block.id;
    } else if (this.selection?.anchor.block === block.id) {
      // Clicking a button on the selection bar blurs TextView before mouse-up; keep selection until click settles.
      if (this.holdSelection?.block === block.id) return;
      this.selection = null;
    }
    this.notify(cx);
  }
  preserveSelection(target, cx) {
    this.holdSelection = target;
    cx?.timer?.after?.(250, () => {
      if (this.holdSelection === target) this.holdSelection = null;
    });
  }
  anchor(block, row) {
    return row != null ? { block, row } : this.selection?.anchor.block === block ? this.selection.anchor : { block };
  }
  addPin(block, row, cx, anchor = this.anchor(block, row)) {
    this.holdSelection = null;
    this.cursor = block;
    this.sideKeys = false;
    this.compose(pinTarget(this.model.version, anchor), cx);
  }
  pinPrompt(block, prompt, cx, anchor = this.anchor(block)) {
    this.holdSelection = null;
    this.cursor = block;
    this.send(pinTarget(this.model.version, anchor), "", prompt, cx);
  }
  hasHeaderUi() {
    if (isHeadAnchor(this.selection?.anchor?.block)) return true;
    if (this.editor && !this.editorSide && this.editor.target.kind === "pin" && isHeadAnchor(this.editor.target.anchor.block)) return true;
    return (this.projection?.placed ?? []).some((pin) => isHeadAnchor(pin.location?.block) && this.expanded.has(pin.id));
  }
  inspect(pin, cx) {
    if (!pin.location || pin.outdated) return;
    this.currentPin = pin.id;
    this.cursor = pin.location.block;
    this.expanded.add(pin.id);
    if (this.narrow && this.open) this.closeSidebar(cx);
    this.jump(pin.location.block, cx);
    this.notify(cx);
  }
  escape(cx) {
    if (this.pinMenu) { this.pinMenu = null; this.notify(cx); return true; }
    if (this.direct) { this.closeDirect(cx); return true; }
    if (this.historyArmed) { this.clearHistoryArm(cx); return true; }
    if (this.editor) { this.endEdit(cx); return true; }
    if (this.picker) { this.closePicker(); this.notify(cx); return true; }
    if (this.focused === this.feedback) { this.drafts.flush(); this.feedback.input.blur(); this.focus(); this.notify(cx); return true; }
    if (this.open && this.narrow) { this.closeSidebar(cx); return true; }
    return false;
  }
  limitCursor(blocks) {
    this.pinMenu = null;
    if (!blocks.some((block) => block.id === this.cursor)) this.cursor = null;
    if (this.selection && !blocks.some((block) => block.id === this.selection.anchor.block)) this.selection = null;
  }
  key(key, cx, blocks = this.blocks) {
    if (!this.model) return false;
    if (key === "escape") return this.escape(cx);
    if (this.picker) {
      if (key === "enter") this.choose(this.lastOptions[this.pickerIndex], cx);
      else if (key === "up" || key === "down") {
        this.pickerIndex = Math.max(0, Math.min(this.lastOptions.length - 1, this.pickerIndex + (key === "up" ? -1 : 1)));
        this.notify(cx);
      } else return false;
      return true;
    }
    if (key === "tab" || key === "shift-tab") {
      if (key === "shift-tab" && this.focused) { this.focused.input.blur(); this.focus(); this.sideKeys = true; this.notify(cx); }
      else if (this.focused) { this.focused.input.blur(); this.focus(); this.sideKeys = false; this.notify(cx); }
      else if (key === "shift-tab" && this.sideKeys) { this.sideKeys = false; this.notify(cx); }
      else if (this.sideKeys || key === "shift-tab") this.feedbackFocus(cx);
      else { this.open = true; this.sideKeys = true; this.notify(cx); }
      return true;
    }
    if (this.focused) return false;
    if (key === "h") { this.toggle(cx); return true; }
    if (this.open && this.sideKeys && this.historyKey(key, cx)) return true;
    if (key === "c") {
      const selectedBlock = this.selection?.anchor?.block;
      const block = (selectedBlock && (isHeadAnchor(selectedBlock) || blocks.some(({ id }) => id === selectedBlock))
        ? selectedBlock : null) ?? blocks.find(({ id }) => id === this.cursor)?.id ?? blocks[0]?.id;
      if (!block) return false;
      this.jump(block, cx);
      this.addPin(block, null, cx);
    } else if (key === "f") this.feedbackFocus(cx);
    else if (key === "r") this.openPicker(cx);
    else if (key === "g") { if (this.choice?.recipient) this.go(this.choice.recipient); }
    else if (key === "up" || key === "down") {
      const index = blocks.findIndex((b) => b.id === this.cursor);
      const next = blocks[Math.max(0, Math.min(blocks.length - 1, index + (key === "up" ? -1 : 1)))];
      if (next) { this.cursor = next.id; this.jump(next.id, cx); this.notify(cx); }
    } else if (key === "n" || key === "p") {
      const list = this.projection.placed;
      const i = list.findIndex((p) => p.id === this.currentPin);
      const pin = list[i === -1 ? (key === "n" ? 0 : list.length - 1) : (i + (key === "n" ? 1 : -1) + list.length) % list.length];
      if (!pin) return false;
      this.inspect(pin, cx);
    } else if (key === "enter" || key === "e") {
      const pin = this.projection.placed.find((p) => p.id === this.currentPin);
      if (!pin) return false;
      if (key === "e") this.mutate(pin.resolved ? "reopen" : "resolve", pin, cx);
      else this.expand(pin.id, cx);
    } else return false;
    return true;
  }
  expand(id, cx) {
    if (this.expanded.has(id)) this.expanded.delete(id);
    else this.expanded.add(id);
    this.currentPin = id;
    this.notify(cx);
  }
  highlights(block) {
    return (this.projection?.at.get(anchorSlot({ block })) ?? []).flatMap((pin) =>
      !pin.resolved && pin.location.range ? [{ ...pin.location.range, kind: pin.kind ?? "pin" }] : []);
  }
  highlightSelection(block, cx, anchor = this.anchor(block, null)) {
    this.holdSelection = null;
    if (this.busy || !this.model) return;
    if (!anchor.range || !anchor.quote) return;
    const capturedSelection = this.selection;
    const target = { kind: "highlight", version: this.model.version, anchor };
    this.busy = `highlight:${block}`;
    this.error = null;
    this.errorDetail = null;
    cx.spawn(async (cx) => {
      try {
        await this.ade(commentArgs(this.id, target, "", null));
        if (this.selection === capturedSelection) this.selection = null;
        if (!this.closed) this.reload(cx);
      } catch (error) {
        this.error = "형광펜 표시를 저장하지 못했습니다.";
        this.errorDetail = firstLine(error);
      } finally { this.busy = null; if (!this.closed) this.notify(cx); }
    });
    this.notify(cx);
  }
  visibleHistory() { return historyRows(this.history, this.filter, this.openOnly, this.historyBlockFilter); }
  filterHistoryBlock(block, cx) {
    this.historyBlockFilter = block;
    if (block != null) this.filter = "All";
    this.historyCursor = null;
    this.openHistory(cx);
  }
  toggleHistoryRow(row, cx) {
    this.historyCursor = row.id;
    this.sideKeys = true;
    this.focus();
    if (row.kind === "version" && !this.history.nested.has(row.id)) { this.jumpHistory(row, cx); return; }
    if (row.kind === "decision" && row.pending) {
      if (this.collapsedDecisions.has(row.id)) this.collapsedDecisions.delete(row.id);
      else this.collapsedDecisions.add(row.id);
      this.notify(cx);
      return;
    }
    if (this.expanded.has(row.id)) this.expanded.delete(row.id);
    else this.expanded.add(row.id);
    if (row.kind === "pin") this.currentPin = row.id;
    this.notify(cx);
  }
  jumpHistory(row, cx) {
    let block = historyBlock(row);
    if (row?.kind === "version" && block) {
      const index = this.historyJump?.id === row.id ? this.historyJump.next % row.changed.length : 0;
      block = row.changed[index];
      this.historyJump = { id: row.id, next: index + 1 };
    }
    if (!block) return;
    if (this.narrow && this.open) this.closeSidebar(cx);
    this.cursor = block;
    this.jump(block, cx);
    this.notify(cx);
  }
  historyKey(key, cx) {
    if (!["up", "down", "enter", "b"].includes(key)) return false;
    this.clearHistoryArm(cx);
    const rows = this.visibleHistory();
    const index = rows.findIndex(({ id }) => id === this.historyCursor);
    if (key === "up" || key === "down") {
      const next = index < 0 ? (key === "up" ? rows.length - 1 : 0) :
        Math.max(0, Math.min(rows.length - 1, index + (key === "up" ? -1 : 1)));
      this.historyCursor = rows[next]?.id ?? null;
      if (rows[next]) this.timelineScroll?.scroll_to_item(next);
      this.notify(cx);
    } else {
      const row = rows[index] ?? rows[0];
      if (row) {
        if (key === "enter") this.toggleHistoryRow(row, cx);
        else this.jumpHistory(row, cx);
      }
    }
    return true;
  }
  waitingForAnswer(id) { return this.sentAsks.has(id) || hasOpenAsk(this.history, id); }
  askHistory(entry, cx) {
    const prompt = historyPrompt[entry.kind];
    if (prompt) this.send(entryTarget(entry.id), "", prompt, cx);
  }
  clearHistoryArm(cx) {
    if (!this.historyArmed) return;
    this.historyArmed = null;
    this.notify(cx);
  }
  confirmHistory(entry, action, cx) {
    if (this.busy || !this.history.byId.has(entry.id)) return;
    const key = `${entry.id}:${action}`;
    if (this.historyArmed !== key) { this.historyArmed = key; this.notify(cx); return; }
    this.clearHistoryArm(cx);
    if (action !== "hide") {
      this.send(entryTarget(entry.id, action), "", null, cx);
      return;
    }
    this.busy = draftId(entryTarget(entry.id));
    this.error = null;
    cx.spawn(async (cx) => {
      try {
        await this.ade(["log", "hide", "--", entry.id]);
        if (!this.closed) this.reload(cx);
      } catch (error) {
        this.error = "히스토리 항목을 숨기지 못했습니다.";
        this.errorDetail = firstLine(error);
      } finally { this.busy = null; if (!this.closed) this.notify(cx); }
    });
  }
  confirmDecision(card, input, cx) {
    if (this.closed || this.busy || !card) return;
    const replace = card.answer?.delivery_id;
    if (replace) input = { ...input, replace };
    if (this.choice?.recipient && !this.choice.isAuthor) input = { ...input, recipient: this.choice.recipient };
    this.busy = card.key;
    this.error = null;
    this.historyArmed = null;
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        const result = await this.inbox.answer(card, input, cx);
        if (this.closed) return;
        if (input.text && !result.already && this.direct?.input.value().trim() === input.text) this.closeDirect(cx);
        if (result.already) this.error = "다른 화면에서 먼저 답했습니다. 저장된 답을 확인하세요.";
        this.reload(cx);
      } catch (error) {
        this.errorDetail = firstLine(error);
        this.error = `결정을 저장하지 못했습니다 · ${this.errorDetail}`;
        if (!this.closed && /stale|replace/i.test(this.errorDetail)) this.reload(cx);
      } finally {
        this.busy = null;
        if (!this.closed) this.notify(cx);
      }
    });
  }
  decisionAction(block, row) {
    const decision = this.history?.decisionByBlock.get(block);
    const card = decision?.card, option = card?.options[row];
    if (!option) return null;
    // Confirmation never follows an external edit or silently replaces a newer answer.
    const key = JSON.stringify([card.key, card.rev, card.answer?.delivery_id, option.id]);
    const armed = this.historyArmed === key;
    return {
      key, armed, sent: decision.pickedIndex === row, busy: Boolean(this.busy || this.direct), decision,
      choose: (cx) => {
        if (this.busy || this.direct) return;
        if (!armed) { this.historyArmed = key; this.notify(cx); }
        else if (this.historyArmed === key) this.confirmDecision(card, { choice: option.id }, cx);
      },
      reply: (cx) => this.openDirect(card, cx),
      cancel: (cx) => { if (this.historyArmed === key) this.clearHistoryArm(cx); },
    };
  }
  openDirect(card, cx) {
    if (this.busy || this.direct) return;
    if (this.narrow && this.open) this.closeSidebar(cx);
    this.historyArmed = null;
    const input = TextareaState.new({ ...textareaOptions, placeholder: "직접 답변" });
    input.set_auto_grow(2, 5);
    const direct = this.direct = { card, input };
    input.on("focus", () => { this.focused = direct; });
    input.on("blur", () => { if (this.focused === direct) this.focused = null; });
    input.on("submit", (e, cx) => { if (e.secondary && !e.shift) this.submitDirect(cx); });
    cx.timer.after(0, () => { if (!this.closed && this.direct === direct) input.focus(); });
    this.notify(cx);
  }
  closeDirect(cx) {
    if (!this.direct) return;
    if (this.focused === this.direct) this.focused = null;
    this.direct.input.release();
    this.direct = null;
    this.focus();
    this.notify(cx);
  }
  submitDirect(cx) {
    const text = this.direct?.input.value().trim();
    if (text) this.confirmDecision(this.direct.card, { text }, cx);
  }
  directView(t) {
    const { card, input } = this.direct;
    return v_flex().p(8).gap(4).bg(t.raised).border_b_1().border_color(t.border)
      .child(label(card.question, t.foreground, 12).font_semibold())
      .child(Textarea.new(input).w_full().min_w(0).text_size(12).px(6).py(4).rounded(4)
        .border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
      .child(h_flex().gap(6).justify_end()
        .child(commentControl(t, "decision-direct-cancel", "취소", (cx) => this.closeDirect(cx)))
        .child(commentControl(t, "decision-direct-save", card.answer ? "답변 변경 ⌘↵" : "답변 저장 ⌘↵",
          this.busy ? null : (cx) => this.submitDirect(cx), { color: t.accent })));
  }
  qaHistory(command, cx) {
    const rows = this.visibleHistory();
    const find = (predicate) => rows.find((row) => row.id === this.historyCursor && predicate(row)) ?? rows.find(predicate);
    if (command === "qa-history-open") this.openHistory(cx);
    else if (command === "qa-history-expand") {
      const row = find(({ kind }) => kind === "choice" || kind === "qa");
      if (row) this.toggleHistoryRow(row, cx);
    } else if (command === "qa-history-why" || command === "qa-history-switch") {
      const entry = find(({ kind }) => kind === "choice");
      if (!entry) return;
      if (command === "qa-history-why") this.askHistory(entry, cx);
      else if (entry.over.length) this.confirmHistory(entry, 0, cx);
    } else if (command === "qa-history-block") {
      const row = find(({ kind, block }) => (kind === "choice" || kind === "qa") && block != null);
      if (row) this.filterHistoryBlock(row.block, cx);
    }
  }
  dump() {
    const threads = [...(this.projection?.pins ?? []), ...(this.projection?.feedback ?? [])];
    const delivery = threads.flatMap((thread) => [thread, ...(thread.replies ?? [])]).flatMap(({ id }) => {
      const item = this.deliveryItem(id);
      return item ? [{ id, state: item.state, transitions: item.transitions ?? [], retry: canRetryDelivery(item),
        code: item.code ?? null, reason: item.reason ?? null }] : [];
    });
    return {
      pins: { placed: this.projection?.placed.map(({ id, location, resolved }) => ({ id, location, resolved })) ?? [],
        outdated: this.projection?.outdated.map(({ id }) => id) ?? [] },
      drafts: [...this.drafts.entries().values()], delivery, comment_error: this.error ? this.errorDetail ?? this.error : null,
      sidebar_open: this.open ?? false, sidebar_sheet: Boolean(this.open && this.narrow),
      history: (this.history?.entries ?? []).map(({ id, kind, block }) => ({ id, kind, block: block ?? null, expanded: this.expanded.has(id) })),
      history_filter: { kind: this.filter, open_only: this.openOnly, block: this.historyBlockFilter },
      history_frame: this.historyFrame ?? null,
      prose_selection_event: this.selectionEvent ?? null,
    };
  }
  deliveryItem(id) {
    return this.decisionItems?.[id] ?? this.deliveryItems?.[id];
  }
  answerAction(card) {
    const item = this.decisionItems?.[card?.answer?.delivery_id];
    return deliveryActionState(card, terminals(), item);
  }
  retry(record, cx) {
    const item = this.deliveryItem(record.id);
    const card = this.cardByDeliveryId?.get(record.id);
    if (this.busy || !(card ? this.answerAction(card).retry : canRetryDelivery(item))) return;
    const { recipient, isAuthor } = this.choice ?? {};
    if (!recipient) { if (!this.picker) this.openPicker(cx); return; }
    if (!card) {
      const owner = this.decisionItems?.[record.id] ? this.decisionDelivery : this.delivery;
      owner.retry(this.location, item, recipient, isAuthor, cx);
      return;
    }
    this.busy = record.id;
    this.error = null;
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        await this.inbox.retry(card, recipient, cx);
        if (!this.closed) this.reload(cx);
      } catch (error) {
        this.error = `답변을 전달하지 못했습니다 · ${firstLine(error)}`;
      } finally { this.busy = null; if (!this.closed) this.notify(cx); }
    });
  }
  status(record, t, scope) {
    const item = this.deliveryItem(record.id);
    const card = this.cardByDeliveryId?.get(record.id);
    const status = { unclaimed: "전달 대기", claimed: "보내는 중…", sent: "전달 확인 중", delivered: "전달됨" }[card?.answer.delivery?.state];
    const [text, color] = !item || card?.answer.delivery?.state === "delivered"
      ? [status ?? "저장됨 · 이 창에는 전송 기록 없음", t.dim] : {
      queued: [`대기 중 · ${item.label || "수신자"}`, t.working],
      claimed: [item.claimedAt && Date.now() - item.claimedAt >= 3000
        ? `${item.label || "수신자"} 입력 대기 중 · 작성 중인 내용이 있을 수 있습니다` : "보내는 중…", t.muted],
      sent: [item.route === "hc-send" ? `전송됨 · ${item.label}` : `전달 확인 중 · ${item.label || "수신자"}`, t.muted],
      delivered: [`전달됨 · ${item.label}`, t.muted],
      failed: needsDeliveryStatus(item) ? ["전송 기록 확인 중", t.working]
        : deliveryRecoveryAt(item) != null ? ["전송 확인 중 · 예약 만료 후 다시 확인합니다", t.working]
        : [`전송 실패 · ${deliveryReason(item)}`, t.blocked],
    }[item.state] ?? ["저장됨", t.dim];
    const action = card && this.answerAction(card);
    const retry = !this.busy && (card ? action.retry : canRetryDelivery(item));
    return h_flex().gap(4).items_center().child(div().flex_1().min_w(0)
      .child(label(action?.reason ?? text, action?.reason ? t.working : color, 11)))
      .when(retry, (e) => e.child(commentControl(t, `retry-${scope}-${record.id}`, retry === "resend" ? "다시 보내기" : "다시 시도",
        (cx) => this.retry(record, cx), { color: t.accent })));
  }
  boxView(box, t, suffix, close = null) {
    const id = draftId(box.target), blocking = !this.choice?.recipient || Boolean(this.busy);
    const stale = box.target.kind === "pin" && box.target.version !== this.model.version;
    const hidden = box.target.kind === "entry" && !this.history.byId.has(box.target.id);
    const hasText = Boolean(box.input.value().trim());
    const saved = this.draftEntries?.has(id) && !this.drafts.pending.has(id);
    const title = box.target.kind === "pin" ? box.target.anchor.quote ||
      (box.target.anchor.row == null ? "이 블록의 핀" : `${box.target.anchor.row + 1}행의 핀`) : null;
    return v_flex().id(`comments-compose-${suffix}`).min_w(0).gap(4)
      .when(Boolean(title), (e) => e.child(label(title, t.muted, 11).max_h(52).overflow_hidden()))
      .child(div().w_full().min_w(0).on_mouse_down("left", () => { this.focused = box; })
        .child(Textarea.new(box.input).w_full().min_w(0).text_size(12).px(6).py(4).rounded(4)
          .border_1().border_color(t.input).bg(t.background).text_color(t.foreground)))
      .child(h_flex().items_center().gap(4)
        .child(div().flex_1().min_w(0).child(label(hidden ? "숨겨진 항목의 초안" : stale ? `v${box.target.version} 초안` : saved ? "초안 저장됨" : "", t.dim, 11)))
        .when((stale || hidden) && hasText && Boolean(close), (e) => e.child(commentControl(t, `discard-${suffix}`, "버리기", (cx) => {
          this.drafts.discard(box.target);
          close(cx);
        }, { tooltip: "이전 버전의 초안 버리기" })))
        .when(Boolean(close), (e) => e.child(commentControl(t, `cancel-${suffix}`, "Esc", close, { tooltip: "초안을 남기고 닫기" })))
        .child(commentControl(t, `send-${suffix}`, this.busy === id ? "저장 중…" : sendLabel,
          !stale && !hidden && !blocking && hasText ? (cx) => this.submit(box, cx) : null,
          { tooltip: !this.choice?.recipient ? "먼저 수신자를 선택하세요" : sendLabel, active: !stale && !hidden && !blocking && hasText, color: t.accent })));
  }
  threadView(thread, t, scope, { sidebar = false, outdated = false, header = true } = {}) {
    const isHighlight = thread.kind === "highlight";
    const summary = thread.location?.quote ?? thread.anchor?.quote;
    const group = isHighlight ? `형광펜 ${thread.number ?? ""}`.trim() : sidebar ? thread.number ? `핀 ${thread.number}` : "의견" : `핀 ${thread.number}`;
    const caption = [group, outdated ? `이전 버전 · v${thread.version}` : thread.resolved ? "해결됨" : null].filter(Boolean).join(" · ");
    const edge = outdated || thread.resolved ? t.border : isHighlight ? t.ansi3 : t.accent;
    // Inside the report a thread is a card as wide as a paragraph; in the sidebar it is a list entry.
    const entry = v_flex().id(`comment-${scope}-${thread.id}`).min_w(0).gap(3);
    if (sidebar) {
      if (header) entry.p(6).rounded(4).bg(t.background).border_l_2().border_color(edge);
      else entry.px(8).pb(8).pt(6).bg(t.background).border_t_1().border_color(t.border);
    } else entry.px(10).py(8).max_w(640).rounded(6).bg(t.surface).border_1().border_color(isHighlight ? t.ansi3 : t.border);
    const canJump = sidebar && thread.number && !outdated;
    if (header) entry.child(canJump ? commentControl(t, `locate-${thread.id}`, `${caption} ↗`, (cx) => this.inspect(thread, cx),
      { tooltip: "이 표시로 이동", color: isHighlight ? t.ansi3 : t.accent }).self_start() : label(caption, thread.resolved ? t.dim : isHighlight ? t.ansi3 : t.muted, 11));
    if (summary) entry.child(div().pl(6).border_l_2().border_color(isHighlight ? t.ansi3 : t.border)
      .child(isHighlight ? lineClamp(label(summary, t.foreground, 11), 11, 3) : label(summary, t.muted, 11).truncate()));
    if (thread.body) entry.child(label(thread.body, thread.resolved ? t.muted : t.foreground, 12));
    entry.child(isHighlight && !thread.body ? label("형광펜 표시 · 에이전트에 전송되지 않음", t.dim, 11) : this.status(thread, t, scope));
    for (const reply of thread.replies ?? []) entry.child(v_flex().pl(8).py(2).gap(2).border_l_1().border_color(t.border)
      .child(label(reply.body, t.foreground, 12))
      .child(this.deliveryItem(reply.id) ? this.status(reply, t, scope)
        : label(reply.created_ms ? `답글 · ${clock(reply.created_ms)}` : "답글", t.dim, 11)));
    const act = (kind, text, cb) => commentControl(t, `${kind}-${scope}-${thread.id}`, text, this.busy ? null : cb);
    const actions = h_flex().gap(4).items_center();
    if (sidebar) actions.justify_end();
    else actions.justify_start().flex_wrap();
    entry.child(actions
      .when(!outdated && !thread.resolved, (e) => e.child(act("reply", "답글", (cx) => this.compose(replyTarget(thread.id, thread.location), cx, { side: sidebar }))))
      .when(!outdated, (e) => e.child(act(thread.resolved ? "reopen" : "resolve", thread.resolved ? "다시 열기" : "해결",
        (cx) => this.mutate(thread.resolved ? "reopen" : "resolve", thread, cx))))
      .child(act("delete", this.deleteArmed === thread.id ? "삭제 확인" : "삭제", (cx) => {
        if (this.deleteArmed === thread.id) { this.deleteArmed = null; this.mutate("delete", thread, cx); }
        else { this.deleteArmed = thread.id; this.notify(cx); }
      })));
    if (this.editor?.target.id === thread.id && this.editorSide === sidebar) entry.child(this.boxView(this.editor, t, `${scope}-${thread.id}`, (cx) => this.endEdit(cx)));
    return entry;
  }
  pinMenuView(t, menu) {
    const { target, x, y } = menu;
    const dismiss = (cx) => {
      if (this.pinMenu !== menu) return;
      this.pinMenu = null;
      this.notify(cx);
    };
    const item = (id, text, act) => h_flex().id(`pin-menu-${id}`).w_full().h(29).px(9).items_center()
      .role("button").accessibility_label(text).rounded(5).cursor_pointer().hover(s => s.bg(t.hover))
      .on_click((_ev, cx) => {
        cx.stop_propagation();
        if (this.pinMenu !== menu) return;
        dismiss(cx);
        if (!this.busy) act(cx);
      }).child(text);
    const list = v_flex().id("pin-menu").w(166).p(5).gap(2).rounded(8).bg(t.popover)
      .border_1().border_color(t.border).shadow_lg().text_size(12).text_color(t.foreground)
      .on_mouse_down("left", stop).on_mouse_down("right", stop)
      .on_mouse_down_out((_ev, cx) => dismiss(cx))
      .child(item("compose", "질문·의견 남기기", cx => this.addPin(target.block, target.row, cx, target)))
      .child(div().h(1).mx(6).my(2).bg(t.border))
      .children(PROMPTS.map((prompt, i) => item(i, menuLabels[prompt] ?? prompt,
        cx => this.pinPrompt(target.block, prompt, cx, target))));
    return Popup.new("pin-menu-popup", div().size(1)).absolute().left(x).top(y).anchor("top_left").content(list);
  }
  decorate(t, block, row, content, { hidePrompts = false } = {}) {
    const anchor = { block, row }, slot = anchorSlot(anchor), target = this.anchor(block, row);
    const locationId = `${block}${row == null ? "" : `-row-${row}`}`;
    const here = this.projection?.at.get(slot) ?? [];
    const expanded = here.filter(({ id }) => this.expanded.has(id));
    const editor = this.editor && !this.editorSide && this.editor.target.kind === "pin" && anchorSlot(this.editor.target.anchor) === slot;
    const draft = Boolean(this.model && this.draftEntries?.has(draftId(pinTarget(this.model.version, target))));
    const logCount = row == null ? this.history?.byBlock.get(block)?.length ?? 0 : 0;
    const selected = row == null && target.range;
    const cursor = row == null && this.cursor === block;
    const onDownHold = selected ? (_ev, cx) => this.preserveSelection(target, cx) : undefined;
    // The open pin is marked in the margin, so the block itself keeps its width and position.
    const rail = v_flex().w(GUTTER).flex_none().items_center().gap(2).border_l_2().border_color(expanded.length ? t.accent : "#00000000")
      .child(commentControl(t, `pin-add-${locationId}`, draft ? "✎" : selected ? "핀" : "+", (cx) => this.addPin(block, row, cx, target),
        { tooltip: draft ? "핀 초안 이어 쓰기" : selected ? "선택한 구절에 질문·의견 달기 (c)" : row == null ? "블록에 핀 추가 (c)" : `${row + 1}행에 핀 추가`,
          color: draft || selected || cursor ? t.accent : t.dim, active: Boolean(selected || (cursor && !this.sideKeys)), onMouseDown: onDownHold }))
      .children(here.map((pin) => commentControl(t, `pin-marker-${pin.id}`, pin.kind === "highlight" ? "¶" : String(pin.number),
        (cx) => this.expand(pin.id, cx),
        { active: this.currentPin === pin.id, color: pin.resolved ? t.dim : pin.kind === "highlight" ? t.ansi3 : t.accent,
          tooltip: pin.kind === "highlight" ? "형광펜 표시 열기·닫기" : pin.resolved ? "해결된 핀" : "핀 열기·닫기" })))
      .when(logCount > 0, (e) => e.child(commentControl(t, `history-block-${block}`, logCount === 1 ? "◆" : `◆${logCount}`,
        (cx) => this.filterHistoryBlock(block, cx), { active: this.historyBlockFilter === block, color: t.accent, tooltip: "이 블록의 히스토리" })));
    if (!hidePrompts) {
      // Stop at the innermost row. Its parent block must not replace the wire row with a block pin.
      content.on_mouse_down("right", (ev, cx) => {
        cx.stop_propagation();
        if (this.busy) return;
        const point = ev.local_position;
        this.pinMenu = { slot, target, x: unzoom(point?.x ?? 0), y: unzoom(point?.y ?? 0) };
        this.notify(cx);
      });
      if (this.pinMenu?.slot === slot) content.relative().child(this.pinMenuView(t, this.pinMenu));
    }
    const body = v_flex().flex_1().min_w(0).gap(4).child(content)
      .when(Boolean(selected), (e) => {
        const preview = target.quote.length > 36 ? `${target.quote.slice(0, 36)}…` : target.quote;
        return e.child(h_flex().id(`selection-bar-${locationId}`).flex_wrap().items_center().gap(4)
          .px(8).py(4).rounded(6).bg(t.raised).border_1().border_color(t.accent)
          .child(label(`“${preview}”`, t.muted, 11).max_w(220).truncate())
          .child(commentControl(t, `selection-comment-${block}`, "질문·의견 달기",
            !this.busy ? (cx) => this.addPin(block, null, cx, target) : null,
            { tooltip: "선택한 구절에 질문이나 의견 남기기 (c)", color: t.accent, active: true, size: 22, onMouseDown: onDownHold }))
          .child(commentControl(t, `pin-highlight-${block}`, "형광펜",
            !this.busy ? (cx) => this.highlightSelection(block, cx, target) : null,
            { tooltip: "선택한 구절을 형광펜으로 표시 (에이전트 전송 없음)", color: t.ansi3, active: true, size: 22, onMouseDown: onDownHold }))
          .children(PROMPTS.map((prompt, i) =>
            commentControl(t, `pin-prompt-${block}-${i}`, prompt,
              !this.busy ? (cx) => this.pinPrompt(block, prompt, cx, target) : null,
              { tooltip: "선택한 구절에 대해 바로 묻기", color: t.muted, size: 20, onMouseDown: onDownHold }))));
      })
      .children(expanded.map((pin) => this.threadView(pin, t, "inline")))
      .when(Boolean(editor), (e) => e.child(this.boxView(this.editor, t, locationId, (cx) => this.endEdit(cx))));
    return h_flex().id(`comment-anchor-${locationId}`).w_full().min_w(0).flex_none().items_stretch().child(rail).child(body);
  }
  recipientView(t) {
    const { recipient, isAuthor, options } = this.choice ?? {};
    const choose = options?.some((a) => !a.disabled);
    const picker = v_flex().gap(3).min_w(0);
    let last;
    if (this.picker) for (const [i, option] of (options ?? []).entries()) {
      const { key, agent, disabled, group } = option;
      if (group !== last) picker.child(label(group, t.dim, 11).px(4));
      last = group;
      picker.child(v_flex().id(`recipient-${key}`).min_w(0).p(4).gap(2).rounded(4)
        .when(this.pickerIndex === i, (e) => e.bg(t.selected))
        .when(!disabled, (e) => e.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.choose(option, cx)))
        .when(disabled, (e) => e.tooltip("막힌 에이전트는 메시지를 받을 수 없습니다"))
        .child(h_flex().gap(4).items_center().child(div().flex_1().min_w(0).child(label(agent.name, disabled ? t.dim : t.foreground, 12).truncate()))
          .child(label(statusLabel(agent.status), t[agent.status] ?? t.dim, 11)))
        .child(label(detail(agent), t.muted, 11).truncate()));
    }
    return v_flex().id("artifact-recipient").p(8).gap(2).min_w(0).border_b_1().border_color(t.border)
      .child(h_flex().items_center().gap(4).child(label("받는 사람", t.dim, 11))
        .child(div().flex_1().min_w(0).child(isAuthor ? label(recipient?.name || recipient?.address, t.foreground, 12).truncate() :
          commentControl(t, "recipient-picker", recipient ? `${recipient.name || recipient.address} ▾` : "수신자 선택… ▾",
            (cx) => this.openPicker(cx), { active: this.picker, color: t.accent }).self_start()))
        .when(Boolean(recipient), (e) => e.child(label(statusLabel(recipient.status), t[recipient.status] ?? t.muted, 11))
          .child(commentControl(t, "recipient-go", "↗", () => this.go(recipient), { tooltip: "에이전트로 이동 (g)" }))))
      .when(Boolean(recipient), (e) => e.child(label(detail(recipient), t.muted, 11).truncate()))
      .when(isAuthor && recipient?.status === "blocked", (e) => e.child(label("작성자가 막혀 있어 의견을 대기열에 넣습니다", t.working, 11)))
      .when(Boolean(this.ended && !recipient), (e) => e.child(label(`${this.ended} 종료됨 · 계속 보내려면 수신자를 선택하세요`, t.working, 11)))
      .when(!recipient && !choose, (e) => e.child(label("이 공간에 수신 가능한 에이전트가 없습니다 · 초안은 저장됩니다", t.dim, 11)))
      .when(this.picker, (e) => e.child(div().id("artifact-recipient-options").max_h(164).overflow_y_scrollbar().child(picker)));
  }
  confirmControl(entry, action, t, text, confirmation, { color = t.muted } = {}) {
    const key = `${entry.id}:${action}`, armed = this.historyArmed === key;
    return commentControl(t, `history-confirm-${key}`, armed ? confirmation : text,
      this.busy ? null : (cx) => this.confirmHistory(entry, action, cx), {
        active: armed, color: armed && action === "hide" ? t.blocked : color,
        outside: armed ? (cx) => { if (this.historyArmed === key) this.clearHistoryArm(cx); } : null,
      });
  }
  choiceOptionView(row, option, index, t, { pendingSwitch = null } = {}) {
    const key = `${row.id}:${index}`, armed = this.historyArmed === key;
    const isPendingThis = pendingSwitch?.index === index;
    const locked = Boolean(this.busy || pendingSwitch);
    const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.background;
    const radio = div().size(16).mt(1).rounded_full().flex_none().flex().items_center().justify_center()
      .border_1().border_color(isPendingThis ? t.working : armed ? t.accent : t.muted)
      .when(isPendingThis, (e) => e.child(div().size(8).rounded_full().bg(t.working)))
      .when(!isPendingThis && armed, (e) => e.child(div().size(8).rounded_full().bg(t.accent)));
    const confirmBtn = isPendingThis
      ? label("변경 요청 중", t.working, 11).font_semibold().px(6).rounded(4).bg(t.raised).flex_none()
      : div().id(`history-confirm-${key}`).h(26).px(8).flex_none().flex().items_center().justify_center()
        .rounded(5).text_size(11)
        .when(armed, (e) => e.font_semibold().bg(solidBg).text_color(solidFg))
        .when(!armed, (e) => e.border_1().border_color(t.border).bg(t.background).text_color(locked ? t.dim : t.foreground))
        .when(!locked, (e) => e.cursor_pointer().when(!armed, (n) => n.hover((s) => s.bg(t.hover)))
          .on_mouse_down("left", stop).on_click((_e, cx) => this.confirmHistory(row, index, cx)))
        .when(armed, (e) => e.on_mouse_down_out((_e, cx) => { if (this.historyArmed === key) this.clearHistoryArm(cx); }))
        .child(armed ? "변경 요청 보내기" : "이 대안으로 변경");
    return v_flex().id(`history-option-${key}`).min_w(0).p(8).gap(4).rounded(6)
      .border_1().border_color(isPendingThis ? t.working : armed ? t.accent : t.border)
      .bg(armed ? t.selected : isPendingThis ? t.raised : t.surface)
      .when(!armed && !locked, (e) => e.cursor_pointer().hover((s) => s.bg(t.hover))
        .on_mouse_down("left", stop).on_click((_e, cx) => this.confirmHistory(row, index, cx)))
      .child(h_flex().gap(6).items_start().min_w(0).child(radio)
        .child(label(option.name, t.foreground, 12).font_semibold().flex_1())
        .when(armed, (e) => e.child(label("선택 중", t.accent, 11).font_semibold().flex_none())))
      .child(v_flex().pl(22).gap(1).min_w(0)
        .child(label("비추천 이유", t.dim, 11))
        .child(label(option.why_not, t.muted, 12)))
      .child(h_flex().pl(22).pt(2).gap(6).items_center().min_w(0)
        .when(armed, (e) => e.child(div().flex_1())
          .child(commentControl(t, `history-cancel-${key}`, "취소", (cx) => this.clearHistoryArm(cx), { color: t.muted })))
        .when(!armed && !isPendingThis && Boolean(pendingSwitch), (e) => e.child(label("진행 중인 변경 요청이 있습니다", t.dim, 11).flex_1()))
        .child(confirmBtn));
  }
  decisionHistoryRow(row, t, selected, go) {
    const { id, block, title, question, opts, defer, pickedIndex } = row;
    const { pending, answerText, replies } = row;
    const dismissed = row.state === "dismissed";
    const expanded = pending ? !this.collapsedDecisions.has(id) : this.expanded.has(id);
    const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.background;
    const okColor = tone(t, "+") ?? t.accent;
    const actions = opts.map((opt) => this.decisionAction(block, opt.index));
    const anyArmed = actions.some((a) => a?.armed);
    const badge = pending
      ? label("직접 선택", solidFg, 11).font_semibold().px(5).rounded(4).bg(solidBg).flex_none()
      : label(dismissed ? "제외됨" : "✓ 선택 완료", solidFg, 11).font_semibold().px(5).rounded(4).bg(dismissed ? t.muted : okColor).flex_none();
    const metaRow = h_flex().gap(6).items_center().min_w(0)
      .child(label(expanded ? "▾" : "▸", t.muted, 11).flex_none())
      .child(badge)
      .child(label(pending ? "선택 대기" : opts[pickedIndex]?.name ?? (dismissed ? "다시 선택 가능" : "직접 답변"), pending ? t.accent : okColor, 11)
        .font_semibold().flex_1().truncate())
      .when(replies.length > 0, (e) => e.child(label(`처리 결과 ${replies.length}`, t.muted, 11).flex_none()));
    const top = v_flex().id(`history-toggle-${id}`).flex_1().min_w(0).gap(3).px(8).py(7)
      .role("button").cursor_pointer().hover((s) => s.bg(t.hover))
      .on_mouse_down("left", stop).on_click((_ev, cx) => this.toggleHistoryRow(row, cx))
      .child(metaRow)
      .when(Boolean(answerText), (e) => e.child(label(answerText, t.foreground, 12)))
      .when(Boolean(title), (e) => e.child(label(title, t.dim, 11).truncate()))
      .child(label(question || "결정이 필요합니다", t.foreground, 12).font_semibold());
    const card = v_flex().id(`history-row-${id}`).min_w(0).rounded(8).overflow_hidden()
      .border_1().border_color(selected || pending ? t.accent : okColor).bg(t.background)
      .child(h_flex().items_start().min_w(0).when(selected, (e) => e.bg(t.selected))
        .child(top).when(Boolean(go), (e) => e.child(div().pt(4).pr(4).flex_none().child(go))));
    const deliveryId = row.card?.answer?.delivery_id;
    if (row.state === "answered" && deliveryId && row.card.answer.delivery) {
      card.child(div().px(8).pb(6).child(this.status({ id: deliveryId }, t, "side")));
    }
    if (!expanded) return card;
    const body = v_flex().px(8).pb(8).pt(6).gap(6).min_w(0).border_t_1().border_color(t.border);
    for (const reply of replies) body.child(v_flex().gap(2).min_w(0).pl(7).border_l_2().border_color(t.border)
      .child(label(`처리 결과 · ${clock(reply.created_ms)}`, t.muted, 11))
      .child(label(reply.body, t.foreground, 12)));
    const warnColor = tone(t, "?") ?? t.working;
    const micro = (tag, text, color) => h_flex().gap(5).items_start().min_w(0)
      .child(label(tag, color, 10).font_semibold().w(46).flex_none())
      .child(label(text, t.foreground, 11).flex_1());
    for (const [i, opt] of opts.entries()) {
      const action = actions[i];
      const armed = Boolean(action?.armed), sent = Boolean(action?.sent);
      const activeSent = sent && !anyArmed;
      const userSelected = armed || activeSent;
      const hasDetails = Boolean(opt.gain || opt.cost || opt.next || opt.revert);
      const radio = div().size(15).mt(1).rounded_full().flex_none().flex().items_center().justify_center()
        .border_1().border_color(activeSent ? okColor : userSelected ? t.accent : t.muted)
        .when(activeSent, (e) => e.bg(okColor).text_color(solidFg).text_size(10).font_semibold().child("✓"))
        .when(armed, (e) => e.child(div().size(7).rounded_full().bg(t.accent)));
      const btn = div().id(`history-decision-confirm-${block}:${i}`).h(24).px(8).flex_none().flex().items_center().justify_center()
        .rounded(5).text_size(11)
        .when(armed, (e) => e.font_semibold().bg(solidBg).text_color(solidFg))
        .when(!armed && !sent, (e) => e.font_medium().border_1().border_color(t.accent).bg(t.background).text_color(action?.busy ? t.dim : t.accent))
        .when(!armed && sent, (e) => e.font_semibold().text_color(okColor))
        .when(Boolean(action && !action.busy && (!sent || armed)), (e) => e.cursor_pointer()
          .when(!armed, (n) => n.hover((s) => s.bg(t.hover)))
          .on_mouse_down("left", stop).on_click((_ev, cx) => action.choose(cx)))
        .child(armed ? "선택 확정 · 보내기" : sent ? "✓ 선택됨" : "이 안 선택");
      const details = v_flex().pl(21).gap(3).min_w(0);
      if (hasDetails) {
        if (opt.gain) details.child(micro("좋아짐", opt.gain, okColor));
        if (opt.cost) details.child(micro("비용·위험", opt.cost, warnColor));
        if (opt.next) details.child(micro("선택 후", opt.next, t.accent));
        if (opt.revert) details.child(micro("되돌림", opt.revert, t.muted));
      } else if (opt.cons) {
        details.child(label(opt.cons, t.muted, 11));
      }
      body.child(v_flex().id(`history-decision-option-${block}:${i}`).min_w(0).p(7).gap(4).rounded(6)
        .border_1().border_color(activeSent ? okColor : userSelected ? t.accent : t.border)
        .bg(userSelected ? t.selected : t.surface)
        .when(Boolean(action && !armed && !sent && !action.busy), (e) => e.cursor_pointer().hover((s) => s.bg(t.hover))
          .on_mouse_down("left", stop).on_click((_ev, cx) => action.choose(cx)))
        .when(Boolean(action && armed), (e) => e.on_mouse_down_out((_ev, cx) => action.cancel(cx)))
        .child(h_flex().gap(6).items_start().min_w(0).child(radio)
          .child(label(opt.name, t.foreground, 12).font_semibold().flex_1())
          .when(sent, (e) => e.child(label("내 선택", activeSent ? solidFg : t.muted, 10).font_semibold().px(5).rounded(4)
            .bg(activeSent ? okColor : t.raised).flex_none()))
          .when(!sent && opt.pick, (e) => e.child(label("에이전트 권고", t.accent, 10).font_semibold().px(5).rounded(4)
            .bg(t.raised).flex_none())))
        .child(details)
        .child(h_flex().pl(21).pt(2).gap(4).items_center().justify_end()
          .when(armed, (e) => e.child(commentControl(t, `history-decision-cancel-${block}:${i}`, "취소",
            (cx) => action.cancel(cx), { color: t.muted, size: 22 })))
          .child(btn)));
    }
    if (actions[0]) body.child(commentControl(t, `history-decision-direct-${block}`, "직접 답변",
      actions[0].busy ? null : actions[0].reply, { color: t.accent }));
    if (defer) body.child(h_flex().gap(6).items_start().px(7).py(5).rounded(5).bg(t.raised).border_l_2().border_color(tone(t, "?") ?? t.working)
      .child(label("미루면", tone(t, "?") ?? t.working, 11).font_semibold().flex_none())
      .child(label(`${defer.when} · ${defer.what}`, t.muted, 11).flex_1()));
    return card.child(body);
  }
  historyRow(row, t) {
    const { id, kind, thread, outdated } = row;
    const selected = this.sideKeys && this.historyCursor === id;
    const expanded = this.expanded.has(id);
    const go = historyBlock(row) ? commentControl(t, `history-jump-${id}`, "↗", (cx) => this.jumpHistory(row, cx),
      { color: t.accent, tooltip: "본문 블록으로 이동" }) : null;
    if (kind === "decision") return this.decisionHistoryRow(row, t, selected, go);
    const linked = this.history.nested.get(id) ?? [];
    const linkedViews = () => linked.map(({ thread, outdated }) => this.threadView(thread, t, "side", { sidebar: true, outdated }));
    if (kind === "version") {
      const change = row.version === 1 ? "발행" : `블록 ${row.changed_n}개 바뀜`;
      const caption = `v${row.version} · ${clock(row.created_ms)} · ${change}`;
      const header = h_flex().min_w(0).gap(4).items_center()
        .border_t_1().border_color(t.border).when(selected, (e) => e.bg(t.selected));
      const title = label(linked.length ? `${expanded ? "▾" : "▸"} ${caption} · 의견 ${linked.length}` : caption, t.muted, 11)
        .flex_1().min_w(0).truncate();
      if (linked.length) title.id(`history-toggle-${id}`).role("button").cursor_pointer()
        .on_mouse_down("left", stop).on_click((_e, cx) => this.toggleHistoryRow(row, cx));
      return v_flex().id(`history-row-${id}`).min_w(0)
        .child(header.child(title).when(Boolean(go), (e) => e.child(go)))
        .when(expanded && linked.length > 0, (e) => e.children(linkedViews()));
    }
    const caption = thread ? thread.kind === "highlight" ? `형광펜 ${thread.number ?? ""}`.trim() : kind === "pin" ? `핀 ${thread.number}` : "의견"
      : kind === "choice" ? "선택" : "질문";
    const metaDetail = thread ? outdated ? `이전 버전 · v${thread.version}` : thread.resolved ? "해결됨" : null
      : [`v${row.version}`, row.by].filter(Boolean).join(" · ");
    const switchPending = kind === "choice" && hasOpenSwitch(this.history, id);
    const metaRow = h_flex().gap(6).items_center().min_w(0)
      .child(label(`${expanded ? "▾" : "▸"} ${caption}`, t.muted, 11).font_semibold().flex_none())
      .when(kind === "choice", (e) => e.child(label(switchPending ? "변경 요청 중" : "적용됨",
        switchPending ? t.working : t.dim, 11).font_semibold().px(5).rounded(4).bg(t.raised).flex_none()))
      .when(Boolean(metaDetail), (e) => e.child(label(metaDetail, t.dim, 11).flex_1().truncate()));
    const top = v_flex().id(`history-toggle-${id}`).flex_1().min_w(0).gap(4).px(8).py(7)
      .role("button").cursor_pointer().hover((s) => s.bg(t.hover))
      .on_mouse_down("left", stop).on_click((_event, cx) => this.toggleHistoryRow(row, cx))
      .child(metaRow);
    const card = () => v_flex().id(`history-row-${id}`).min_w(0).rounded(8).overflow_hidden()
      .border_1().border_color(selected ? t.accent : t.border).bg(t.background)
      .child(h_flex().items_start().min_w(0).when(selected, (e) => e.bg(t.selected))
        .child(top).when(Boolean(go), (e) => e.child(div().pt(4).pr(4).flex_none().child(go))));
    if (thread) {
      if (!expanded) {
        const preview = thread.body || thread.location?.quote || thread.anchor?.quote || "";
        top.child(lineClamp(label(preview, thread.kind === "highlight" && !thread.body ? t.muted : t.foreground, 12), 12, 2));
      }
      return card().when(expanded, (e) => e.child(this.threadView(thread, t, "side", { sidebar: true, outdated, header: false })));
    }
    const answerCount = linked.reduce((n, { thread }) => n + thread.replies.length, 0);
    const waiting = this.waitingForAnswer(id);
    if (kind === "choice") {
      top.child(expanded ? label(row.what, t.foreground, 13).font_semibold()
        : lineClamp(label(row.what, t.foreground, 13).font_semibold(), 13, 2));
      if (!expanded) {
        top.child(h_flex().gap(6).items_start().min_w(0)
          .child(label("현재", t.accent, 11).font_semibold().px(5).rounded(4).bg(t.raised).flex_none())
          .child(lineClamp(label(row.pick, t.foreground, 12).font_medium(), 12, 2).flex_1()));
        if (row.over.length > 0) {
          top.child(h_flex().gap(6).items_start().min_w(0)
            .child(label(`대안 ${row.over.length}개`, t.muted, 11).font_semibold().flex_none())
            .child(lineClamp(label(row.over.map(({ name }) => name).join(" · "), t.dim, 11), 11, 2).flex_1()));
        }
      }
    } else {
      top.child(lineClamp(label(`Q ${row.q}`, t.foreground, 12).font_semibold(), 12, 2));
      if (!expanded) top.child(label(`A ${row.a.trimStart().split(/\r?\n/, 1)[0]}`, t.muted, 11).truncate());
    }
    if (waiting || answerCount || linked.some(({ thread }) => !thread.resolved)) {
      top.child(label(waiting || !answerCount ? "답 기다리는 중" : `답 ${answerCount}`, waiting ? t.working : t.muted, 11));
    }
    if (!expanded) return card();
    const body = v_flex().px(8).pb(8).pt(8).gap(6).min_w(0).border_t_1().border_color(t.border);
    if (kind === "choice") {
      const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.background;
      const pendingSwitch = pendingSwitchIndex(this.history, row);
      const anyArmed = row.over.some((_, i) => this.historyArmed === `${id}:${i}`);
      const currentDimmed = anyArmed || Boolean(pendingSwitch);
      if (row.over.length > 0 && !pendingSwitch) {
        body.child(label("다른 대안을 눌러 작성 에이전트에게 변경을 요청할 수 있습니다", t.dim, 11));
      }
      // Keep current applied choice visually calm once an alternative is staged or pending switch,
      // so two options never look simultaneously selected.
      body.child(v_flex().min_w(0).p(7).gap(4).rounded(6).border_1()
        .border_color(currentDimmed ? t.border : t.accent)
        .bg(currentDimmed ? t.surface : t.raised)
        .child(h_flex().gap(6).items_start().min_w(0)
          .child(div().size(16).mt(1).rounded_full().flex_none().flex().items_center().justify_center()
            .bg(currentDimmed ? t.raised : solidBg).text_color(currentDimmed ? t.muted : solidFg)
            .text_size(11).font_semibold().child("✓"))
          .child(label(row.pick, currentDimmed ? t.muted : t.foreground, 12).font_semibold().flex_1())
          .child(label("현재 적용", currentDimmed ? t.dim : t.accent, 11).font_semibold().px(5).rounded(4)
            .bg(t.background).border_1().border_color(t.border).flex_none()))
        .child(v_flex().pl(22).gap(1).min_w(0)
          .child(label("선택 이유", t.dim, 11))
          .child(label(row.why, currentDimmed ? t.muted : t.foreground, 12))))
        .children(row.over.map((option, index) => this.choiceOptionView(row, option, index, t, { pendingSwitch })));
    } else {
      body.child(markdown(row.a, null, `history-answer-${id}`, t, { size: 12, onOpenLink: this.onOpenLink }));
    }
    return card().child(body.child(h_flex().pt(6).gap(4).items_center().border_t_1().border_color(t.border)
      .child(commentControl(t, `history-ask-${id}`, kind === "choice" ? "왜?" : "더 쉽게",
        !waiting && !this.busy ? (cx) => this.askHistory(row, cx) : null, { color: t.accent }))
      .child(commentControl(t, `history-question-${id}`, "질문", (cx) => this.compose(entryTarget(id), cx, { side: true })))
      .child(div().flex_1())
      .child(this.confirmControl(row, "hide", t, "숨기기", "숨기기 확인", { color: t.dim })))
      .children(linkedViews())
      .when(this.editorSide && this.editor?.target.kind === "entry" && this.editor.target.id === id,
        (e) => e.child(this.boxView(this.editor, t, `entry-${id}`, (cx) => this.endEdit(cx)))));
  }
  sidebar(t, width, narrow) {
    const start = this.qa ? Date.now() : null;
    const rows = this.visibleHistory();
    const editor = this.editorSide && this.editor?.target;
    const editorInFlow = editor && rows.some((row) => this.expanded.has(row.id) && (editor.kind === "entry" ? row.id === editor.id
      : editor.kind === "reply" && (row.id === editor.id || this.history.nested.get(row.id)?.some(({ id }) => id === editor.id))));
    const offscreenDrafts = [...this.draftEntries].filter(([, { target }]) => target.kind !== "feedback");
    const textColor = this.sideKeys ? t.accent : t.muted;
    const sidebar = v_flex().id("artifact-feedback").w(width).h_full().min_h(0).min_w(0).flex_none()
      .bg(narrow ? t.popover : t.surface).border_l_1().border_color(t.border)
      .when(narrow, (e) => e.absolute().top(0).right(0).shadow_lg())
      .on_mouse_down("left", stop)
      .child(h_flex().px(8).min_h(28).items_center().border_b_1().border_color(t.border)
        .child(div().flex_1().min_w(0).child(label("히스토리", textColor, 12).font_semibold()))
        .child(commentControl(t, "artifact-feedback-close", "×", (cx) => this.closeSidebar(cx), { tooltip: "히스토리 닫기" })))
      .child(this.recipientView(t))
      .child(h_flex().px(6).gap(1).items_center().flex_wrap().border_b_1().border_color(t.border)
        .children(Object.entries(filters).map(([filter, text]) => commentControl(t, `comments-filter-${filter}`, text,
          (cx) => { this.filter = filter; this.historyCursor = null; this.openHistory(cx); }, { active: this.filter === filter })))
        .child(div().flex_1()).child(commentControl(t, "comments-filter-open", this.openOnly ? "미해결 ▾" : "모든 상태 ▾",
          (cx) => { this.openOnly = !this.openOnly; this.openHistory(cx); }, { tooltip: "해결된 의견 표시 전환" }))
        .when(this.historyBlockFilter != null, (e) => e.child(commentControl(t, "history-clear-block", "이 블록 ×",
          (cx) => this.filterHistoryBlock(null, cx), { active: true }))))
      .child(v_flex().id("artifact-feedback-timeline").flex_1().min_h(0).min_w(0).w_full().p(8).gap(8).overflow_y_scrollbar()
        .when(Boolean(this.timelineScroll), (e) => e.track_scroll(this.timelineScroll))
        .children(rows.map((row) => this.historyRow(row, t)))
        .when(!rows.length && !offscreenDrafts.length, (e) => e.child(label("표시할 히스토리가 없습니다.", t.dim, 12)))
        .when(offscreenDrafts.length > 0, (e) => e.child(label("저장된 초안", t.muted, 11).font_semibold())
          .children(offscreenDrafts.map(([id, { target, text }]) => commentControl(t, `draft-${id}`, `✎ ${text.trim().slice(0, 24)}`,
            (cx) => this.compose(target, cx, { side: true }), { tooltip: "초안 이어 쓰기" })))))
      .child(v_flex().p(8).gap(4).border_t_1().border_color(t.border)
        .when(Boolean(editor && !editorInFlow), (e) => e.child(this.boxView(this.editor, t, "side-draft", (cx) => this.endEdit(cx))))
        .child(this.boxView(this.feedback, t, "feedback")));
    if (start !== null) this.historyFrame = { sample: (this.historyFrame?.sample ?? 0) + 1,
      entries: rows.length, build_ms: Date.now() - start };
    return sidebar;
  }
}
