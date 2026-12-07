import { div } from "gpui-kit";
import { h_flex, Textarea, TextareaState, v_flex } from "gpui-base";
import { exec } from "herdr";
import { label, markdown } from "./blocks.js";
import { hasOpenAsk, historyBlock, historyModel, historyRows } from "./history-model.js";
import { canRetryDelivery, deliveryRecoveryAt, needsDeliveryStatus } from "./comment-delivery.js";
import { anchorSlot, commentArgs, draftId, Drafts, draftStorageKey, entryTarget, feedbackTarget, pinModel, pinTarget,
  PROMPTS, recipientChoice, recipientStorageKey, replyTarget, selectedAnchor } from "./comments-model.js";

const stop = (_e, cx) => cx.stop_propagation();
const textareaOptions = { rows: 2 };
const detail = (a) => [a?.program?.name || a?.app, a?.space_name, a?.tab_name, a?.address].filter(Boolean).join(" · ");
const firstLine = (error) => String(error?.message ?? error).trim().split(/\r?\n/, 1)[0];
const sendLabel = "보내기 ⌘↵";
const filters = { All: "전체", Feedback: "의견", Pins: "핀", Choices: "선택", Questions: "질문" };
const historyPrompt = { choice: "왜", qa: "더 쉽게" };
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

export function commentControl(t, id, text, act, { tooltip, active = false, color = t.muted, size = 24, outside } = {}) {
  return div().id(id).h(size).min_w(24).px(4).flex_none().flex().items_center().justify_center().rounded(4)
    .text_size(11).text_color(act ? color : t.dim).when(active, (e) => e.bg(t.selected))
    .when(Boolean(tooltip), (e) => e.tooltip(tooltip))
    .when(Boolean(outside), (e) => e.on_mouse_down_out((_event, cx) => outside(cx)))
    .when(Boolean(act), (e) => e.cursor_pointer().hover((s) => s.bg(t.hover)).on_mouse_down("left", stop)
      .on_click((_e, cx) => act(cx))).child(text);
}

// One instance per retained Viewer. The CLI owns threads and their placement;
// this object only owns the active composer, picker and view preferences.
export class Comments {
  constructor({ id, location, delivery, focus, reload, jump, go, qa, redraw, timelineScroll }) {
    Object.assign(this, { id, location, delivery, focus, reload, jump, go, qa, redraw, timelineScroll });
    this.renderRevision = 0;
    this.drafts = new Drafts(localStorage, draftStorageKey(location.store, id));
    this.recipientKey = recipientStorageKey(location.store, id);
    this.chosen = localStorage.getItem(this.recipientKey);
    this.filter = "All";
    this.openOnly = true;
    this.expanded = new Set();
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
    this.model = model;
    this.projection = pinModel(model);
    this.history = historyModel(model, this.projection);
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
    if (this.open == null) this.open = !narrow && Boolean(this.projection.pins.length || this.projection.feedback.length || this.draftEntries.size);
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
    if (this.busy) return;
    this.busy = thread.id;
    this.error = null;
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        await this.ade(["comment", action, "--", thread.id]);
        if (action === "delete" || action === "resolve") {
          this.delivery.cancel(this.location, [thread.id, ...(thread.replies ?? []).map((r) => r.id)], cx);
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
      this.selection = { anchor, version: this.model.version };
      this.cursor = block.id;
    } else if (this.selection?.anchor.block === block.id) this.selection = null;
    this.notify(cx);
  }
  anchor(block, row) {
    return row != null ? { block, row } : this.selection?.anchor.block === block ? this.selection.anchor : { block };
  }
  addPin(block, row, cx, anchor = this.anchor(block, row)) {
    this.cursor = block;
    this.sideKeys = false;
    this.compose(pinTarget(this.model.version, anchor), cx);
  }
  pinPrompt(block, prompt, cx) {
    this.cursor = block;
    this.send(pinTarget(this.model.version, this.anchor(block)), "", prompt, cx);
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
    if (this.historyArmed) { this.clearHistoryArm(cx); return true; }
    if (this.editor) { this.endEdit(cx); return true; }
    if (this.picker) { this.closePicker(); this.notify(cx); return true; }
    if (this.focused === this.feedback) { this.drafts.flush(); this.feedback.input.blur(); this.focus(); this.notify(cx); return true; }
    if (this.open && this.narrow) { this.closeSidebar(cx); return true; }
    return false;
  }
  limitCursor(blocks) {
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
      const block = blocks.find(({ id }) => id === this.cursor)?.id ?? blocks[0]?.id;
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
      if (pin) this.inspect(pin, cx);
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
      !pin.resolved && pin.location.range ? [pin.location.range] : []);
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
      const item = this.deliveryItems?.[id];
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
  retry(record, cx) {
    const item = this.deliveryItems?.[record.id];
    if (!canRetryDelivery(item)) return;
    const { recipient, isAuthor } = this.choice ?? {};
    if (!recipient) { if (!this.picker) this.openPicker(cx); return; }
    this.delivery.retry(this.location, item, recipient, isAuthor, cx);
  }
  status(record, t, scope) {
    const item = this.deliveryItems[record.id];
    if (!item) return label("저장됨 · 이 창에는 전송 기록 없음", t.dim, 11);
    const [text, color] = {
      queued: [`대기 중 · ${item.label || "수신자"}`, t.working],
      claimed: [item.claimedAt && Date.now() - item.claimedAt >= 3000
        ? `${item.label || "수신자"} 입력 대기 중 · 작성 중인 내용이 있을 수 있습니다` : "보내는 중…", t.muted],
      sent: [item.route === "hc-send" ? `전송됨 · ${item.label}` : `전달 확인 중 · ${item.label || "수신자"}`, t.muted],
      delivered: [`전달됨 · ${item.label}`, t.muted],
      failed: needsDeliveryStatus(item) ? ["전송 기록 확인 중", t.working]
        : deliveryRecoveryAt(item) != null ? ["전송 확인 중 · 예약 만료 후 다시 확인합니다", t.working]
        : [`전송 실패 · ${deliveryReason(item)}`, t.blocked],
    }[item.state] ?? ["저장됨", t.dim];
    const retry = canRetryDelivery(item);
    return h_flex().gap(4).items_center().child(div().flex_1().min_w(0).child(label(text, color, 11)))
      .when(retry, (e) => e.child(commentControl(t, `retry-${scope}-${record.id}`, "다시 시도", (cx) => this.retry(record, cx), { color: t.accent })));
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
      .child(Textarea.new(box.input).w_full().min_w(0).text_size(12).px(6).py(4).rounded(4)
        .border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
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
    const summary = thread.location?.quote ?? thread.anchor?.quote;
    const group = sidebar ? thread.number ? `핀 ${thread.number}` : "의견" : `핀 ${thread.number}`;
    const caption = [group, outdated ? `이전 버전 · v${thread.version}` : thread.resolved ? "해결됨" : null].filter(Boolean).join(" · ");
    const edge = outdated || thread.resolved ? t.border : t.accent;
    // Inside the report a thread is a card as wide as a paragraph; in the sidebar it is a list entry.
    const entry = v_flex().id(`comment-${scope}-${thread.id}`).min_w(0).gap(3);
    if (sidebar) entry.p(6).rounded(4).bg(t.background).border_l_2().border_color(edge);
    else entry.px(10).py(8).max_w(640).rounded(6).bg(t.surface).border_1().border_color(t.border);
    const canJump = sidebar && thread.number && !outdated;
    if (header) entry.child(canJump ? commentControl(t, `locate-${thread.id}`, `${caption} ↗`, (cx) => this.inspect(thread, cx),
      { tooltip: "이 핀으로 이동", color: t.accent }).self_start() : label(caption, thread.resolved ? t.dim : t.muted, 11));
    if (summary) entry.child(label(summary, t.muted, 11).truncate());
    entry.child(label(thread.body, thread.resolved ? t.muted : t.foreground, 12)).child(this.status(thread, t, scope));
    for (const reply of thread.replies ?? []) entry.child(v_flex().pl(6).border_l_1().border_color(t.border)
      .child(label(reply.body, t.foreground, 12)).child(this.status(reply, t, scope)));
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
  decorate(t, block, row, content) {
    const anchor = { block, row }, slot = anchorSlot(anchor), target = this.anchor(block, row);
    const locationId = `${block}${row == null ? "" : `-row-${row}`}`;
    const here = this.projection.at.get(slot) ?? [];
    const expanded = here.filter(({ id }) => this.expanded.has(id));
    const editor = this.editor && !this.editorSide && this.editor.target.kind === "pin" && anchorSlot(this.editor.target.anchor) === slot;
    const draft = this.draftEntries.has(draftId(pinTarget(this.model.version, target)));
    const logCount = row == null ? this.history?.byBlock.get(block)?.length ?? 0 : 0;
    const selected = row == null && target.range;
    const cursor = row == null && this.cursor === block;
    // The open pin is marked in the margin, so the block itself keeps its width and position.
    const rail = v_flex().w(GUTTER).flex_none().items_center().gap(2).border_l_2().border_color(expanded.length ? t.accent : "#00000000")
      .child(commentControl(t, `pin-add-${locationId}`, draft ? "✎" : selected ? "핀" : "+", (cx) => this.addPin(block, row, cx, target),
        { tooltip: draft ? "핀 초안 이어 쓰기" : row == null ? "블록에 핀 추가 (c)" : `${row + 1}행에 핀 추가`,
          color: draft || selected || cursor ? t.accent : t.dim, active: Boolean(selected || (cursor && !this.sideKeys)) }))
      .children(here.map((pin) => commentControl(t, `pin-marker-${pin.id}`, String(pin.number), (cx) => this.expand(pin.id, cx),
        { active: this.currentPin === pin.id, color: pin.resolved ? t.dim : t.accent, tooltip: pin.resolved ? "해결된 핀" : "핀 열기·닫기" })))
      .when(logCount > 0, (e) => e.child(commentControl(t, `history-block-${block}`, logCount === 1 ? "◆" : `◆${logCount}`,
        (cx) => this.filterHistoryBlock(block, cx), { active: this.historyBlockFilter === block, color: t.accent, tooltip: "이 블록의 히스토리" })));
    const body = v_flex().flex_1().min_w(0).gap(4).child(content)
      .children(expanded.map((pin) => this.threadView(pin, t, "inline")))
      .when(Boolean(editor), (e) => e.child(this.boxView(this.editor, t, locationId, (cx) => this.endEdit(cx))));
    if (row == null) body.child(h_flex().flex_wrap().gap(2).children(PROMPTS.map((prompt, i) =>
      commentControl(t, `pin-prompt-${block}-${i}`, prompt, !this.busy ? (cx) => this.pinPrompt(block, prompt, cx) : null,
        { tooltip: "이 요청을 핀으로 남기기", size: 20 }))));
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
  confirmControl(entry, action, t, text, confirmation) {
    const key = `${entry.id}:${action}`, armed = this.historyArmed === key;
    return commentControl(t, `history-confirm-${key}`, armed ? confirmation : text,
      this.busy ? null : (cx) => this.confirmHistory(entry, action, cx), {
        active: armed, outside: armed ? (cx) => { if (this.historyArmed === key) this.clearHistoryArm(cx); } : null,
      });
  }
  historyRow(row, t) {
    const { id, kind, thread, outdated } = row;
    const selected = this.sideKeys && this.historyCursor === id;
    const expanded = this.expanded.has(id);
    const go = historyBlock(row) ? commentControl(t, `history-jump-${id}`, "↗", (cx) => this.jumpHistory(row, cx),
      { color: t.accent, tooltip: "본문 블록으로 이동" }) : null;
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
    const caption = thread ? kind === "pin" ? `핀 ${thread.number}` : "의견" : kind === "choice" ? "선택" : "질문";
    const detail = thread ? outdated ? `이전 버전 · v${thread.version}` : thread.resolved ? "해결됨" : null
      : [`v${row.version}`, row.by].filter(Boolean).join(" · ");
    const top = v_flex().id(`history-toggle-${id}`).flex_1().min_w(0).gap(2).p(6).rounded(4)
      .role("button").cursor_pointer().when(selected, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover))
      .on_mouse_down("left", stop).on_click((_event, cx) => this.toggleHistoryRow(row, cx))
      .child(label([expanded ? "▾" : "▸", caption, detail].filter(Boolean).join(" · "), t.muted, 11).truncate());
    const card = () => v_flex().id(`history-row-${id}`).min_w(0).rounded(6).border_1().border_color(t.border)
      .child(h_flex().items_start().min_w(0).child(top).when(Boolean(go), (e) => e.child(go)));
    if (thread) {
      if (!expanded) top.child(lineClamp(label(thread.body, t.foreground, 12), 12, 2));
      return card().when(expanded, (e) => e.child(this.threadView(thread, t, "side", { sidebar: true, outdated, header: false })));
    }
    const answerCount = linked.reduce((n, { thread }) => n + thread.replies.length, 0);
    const waiting = this.waitingForAnswer(id);
    if (kind === "choice") top.child(lineClamp(label(row.what, t.foreground, 12), 12, 2))
      .child(h_flex().gap(6).items_center().min_w(0)
        .child(label(`✓ ${row.pick}`, t.foreground, 13).font_semibold().flex_none().max_w("100%").truncate())
        .child(label(`✕ ${row.over.map(({ name }) => name).join(", ")}`, t.muted, 11).flex_1().truncate()));
    else top.child(lineClamp(label(`Q ${row.q}`, t.foreground, 12), 12, 2));
    if (!expanded) {
      if (kind === "choice") top.child(lineClamp(label(row.why, t.muted, 11), 11, 2));
      else top.child(label(`A ${row.a.trimStart().split(/\r?\n/, 1)[0]}`, t.muted, 11).truncate());
    }
    if (waiting || answerCount || linked.some(({ thread }) => !thread.resolved)) {
      top.child(label(waiting || !answerCount ? "답 기다리는 중" : `답 ${answerCount}`, t.muted, 11));
    }
    if (!expanded) return card();
    const body = v_flex().p(6).gap(4).min_w(0);
    if (kind === "choice") body.child(label(row.why, t.foreground, 12))
      .children(row.over.map((option, index) => h_flex().gap(4).min_w(0).items_start()
        .child(v_flex().min_w(0).flex_1().child(label(`✕ ${option.name}`, t.foreground, 12))
          .child(label(option.why_not, t.muted, 11)))
        .child(this.confirmControl(row, index, t, "이걸로", "바꾸기 확인"))));
    else body.child(markdown(row.a, null, `history-answer-${id}`, t, { size: 12 }));
    return card().child(body.child(h_flex().gap(4).flex_wrap()
      .child(commentControl(t, `history-ask-${id}`, kind === "choice" ? "왜?" : "더 쉽게",
        !waiting && !this.busy ? (cx) => this.askHistory(row, cx) : null, { color: t.accent }))
      .child(commentControl(t, `history-question-${id}`, "질문", (cx) => this.compose(entryTarget(id), cx, { side: true })))
      .child(this.confirmControl(row, "hide", t, "숨기기", "숨기기 확인")))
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
