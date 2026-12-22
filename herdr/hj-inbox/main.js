import { View, div, svg } from "gpui-kit";
import { Button, h_flex, v_flex, ScrollHandle } from "gpui-base";
import { checking, closeOverlay, layout, nextCommand, openOverlay, props, run, terminals, theme } from "herdr";
import { deliveryActionState } from "./agent-delivery.js";
import { answerSummary, isUnread } from "./decision-card.js";
import { InboxView } from "./view.js";
import { inboxRows, scopeChoices, scopedGroups, selection, sourceLabel, stateLabel } from "./model.js";

const stop = (_e, cx) => cx.stop_propagation();
const WINDOW_OVERLAY = { mod: "hj-inbox", kind: "window", key: "hj-inbox", width: 0.74, height: 0.72 };

// null: a layout without the optional side panel keeps the standalone window.
function inboxPanel(node, visible = true) {
  if (!node) return null;
  const shown = visible && !node.hidden;
  if (node.id === "panel-body" && node.children?.some(c => c.id === "inbox" && c.content?.mod === "hj-inbox")) {
    return shown && node.active === "inbox";
  }
  for (const child of node.children ?? []) {
    const found = inboxPanel(child, shown);
    if (found !== null) return found;
  }
  return null;
}

function showPanel() {
  run("layout.select", { stack: "panel-body", child: "inbox" });
  run("layout.show", { id: "panel" });
}

export default class Inbox extends View {
  init(_props, cx) {
    const p = props() ?? {};
    this.role = p.role ?? (p.overlay ? "launcher" : "inbox");
    this.panel = this.role === "panel";
    if (this.role === "launcher" || (p.overlay && !p.popup && inboxPanel(layout()) !== null)) {
      if (!checking()) {
        closeOverlay(p.overlay);
        if (inboxPanel(layout()) !== null) showPanel();
        else openOverlay({ ...WINDOW_OVERLAY, props: { role: "inbox" } });
      }
      return;
    }
    this.tab = ["open", "outbox", "answered"].includes(p.tab) ? p.tab : "open";
    this.cursor = p.cursor || undefined;
    this.pendingScroll = Boolean(this.cursor);
    this.project = p.project || null;
    this.run = p.run || null;
    this.expanded = Boolean(p.expanded);
    this.view = new InboxView({
      onChange: (snapshot, cx) => {
        const draft = this.view.draft;
        if (!draft || this.view.busy || draft.card.state === "open") return;
        const current = snapshot.cards.find(card => card.key === draft.card.key);
        // Delivery can remove an edited row from the active list. Follow the
        // same answer into history before deciding whether it disappeared.
        if (this.tab === "outbox" && (!current || !this.pending(current))) {
          if (draft.type === "retry") { this.view.clear(); return; }
          this.setTab("answered", cx);
        } else if (!current && snapshot.historyLoaded) this.view.clear();
      },
      focus: () => this.handle?.focus(),
      onChat: () => this.focusTimer?.cancel(),
      onDone: (card, cx) => {
        this.detail = false;
        if (card.state !== "open") {
          const current = this.view.snapshot.cards.find(row => row.key === card.key);
          if (current) {
            this.setTab(this.pending(current) ? "outbox" : "answered", cx);
            this.select(current.key, cx);
          }
          return;
        }
        const rows = this.rows();
        const { cards, index } = selection(rows, card.key, this.index);
        const next = cards[index]?.key === card.key ? cards[index + 1] ?? cards[index - 1] : cards[index];
        this.select(next?.key, cx);
      },
    });
    if (this.role !== "button") {
      this.scroll = ScrollHandle.new();
      this.handle = cx.focus_handle();
      if (this.panel && !checking()) cx.spawn(async cx => {
        for (;;) {
          const command = await nextCommand();
          if (!this.shown || !inboxPanel(layout())) continue;
          if (command === "focus") this.handle.focus();
          else if (command === "leave") {
            if (this.detail || this.filter || this.view.contactPicker || this.view.draft) this.back(cx);
            else run("agent.prev");
          }
        }
      });
      if (!this.panel && !checking()) {
        this.handle.focus();
        this.focusTimer = cx.timer.after(60, () => { if (!this.view.draft) this.handle.focus(); });
      }
    }
    if (!this.panel) this.view.sync(cx, this.tab === "answered");
  }

  close() {
    this.focusTimer?.cancel();
    this.view?.stop();
  }

  pending(card, live = terminals()) {
    return deliveryActionState(card, live, this.view.client.deliveryItem(card)).pending;
  }

  groups() {
    const live = terminals();
    return scopedGroups(this.view.snapshot?.groups, this.project, this.run, card =>
      card.state === "answered" && card.answer?.delivery && this.pending(card, live));
  }

  rows(groups = this.groups()) { return inboxRows(groups, this.tab, this.expanded); }

  setTab(tab, cx) {
    this.tab = tab;
    this.filter = null;
    this.view.client.setHistory(tab === "answered", cx);
  }

  changeScope(field, value, cx) {
    if (this.view.busy) return;
    if (field !== "run") this.project = value;
    this.run = field === "run" ? value : null;
    this.filter = null;
    this.select(null, cx);
  }

  filters(t, cards) {
    const field = this.filter;
    const choices = scopeChoices(cards, field, this.project);
    const option = (value, label) => Button.new(`${field}-${value ?? "all"}`).flex().flex_none().px(12).py(6)
      .bg(this[field] === value ? t.selected : t.chrome).cursor_pointer().hover(s => s.bg(t.hover))
      .on_mouse_down("left", stop).on_click((_e, cx) => this.changeScope(field, value, cx))
      .child(div().flex_1().min_w(0).truncate().child(label));
    return v_flex().id("scope-options").w(264).max_h(264).overflow_y_scrollbar().bg(t.popover)
      .p(5).rounded(8).border_1().border_color(t.border).shadow_lg().text_size(12).text_color(t.foreground)
      .on_mouse_down_out((e, cx) => { if (e.button !== "back" && this.filter === field) { this.filter = null; cx.notify(); } })
      .child(option(null, field === "project" ? "모든 프로젝트" : "모든 런"))
      .children(choices.map(value => option(value, value)));
  }

  select(key, cx) {
    const { card, row, index } = selection(this.rows(), key);
    this.cursor = card?.key;
    this.pendingScroll = false;
    this.index = index;
    this.view.clear();
    if (card) {
      if (card.state === "open") this.view.client.markSeen(card, cx);
      this.scroll.scroll_to_item(row);
    }
    this.handle.focus();
    cx.notify();
  }

  openPopup(cx) {
    if (checking() || this.view.busy) return;
    if (this.filter) { this.filter = null; cx.notify(); }
    openOverlay({
      ...WINDOW_OVERLAY,
      props: {
        role: "inbox",
        popup: true,
        tab: this.tab,
        cursor: this.cursor ?? null,
        project: this.project ?? null,
        run: this.run ?? null,
        expanded: Boolean(this.expanded),
      },
    });
  }

  key(e, cx) {
    const key = e.keystroke ?? e.key;
    if (key === "escape") {
      if (this.filter) { this.filter = null; cx.notify(); }
      else if (!e.is_held && !this.view.cancel(cx)) {
        if (this.panel && this.detail) this.back(cx);
        else if (this.panel) run("layout.hide", { id: "panel" });
        else if (props()?.overlay) closeOverlay(props().overlay);
      }
    } else if (this.filter || this.view.busy || this.view.draft?.input || this.view.contactPicker) return;
    else {
      const { card, cards, index } = selection(this.rows(), this.cursor, this.index);
      const delta = ({ j: 1, down: 1, k: -1, up: -1 })[key];
      if (delta) {
        const next = cards[index + delta];
        if (next) this.select(next.key, cx);
      } else if (!e.is_held && this.panel && !this.detail && key === "enter" && card) {
        this.detail = true;
        this.select(card.key, cx);
      } else if (e.is_held || !this.view.key(card, key, cx)) return;
      else if (this.panel && (this.view.draft || this.view.contactPicker)) this.detail = true;
    }
    cx.stop_propagation();
  }

  back(cx) {
    if (this.view.busy) return;
    if (this.filter) { this.filter = null; cx.notify(); return; }
    if ((this.view.contactPicker || this.view.draft?.type !== "choice") && this.view.cancel(cx)) return;
    this.view.clear();
    this.detail = false;
    this.handle.focus();
    cx.notify();
  }

  section(t, row) {
    const toggle = row.id === "snoozed";
    return h_flex().id(`section-${row.id}`).flex_none().h(32).px(12).gap(6).items_center()
      .text_size(11).font_semibold().text_color(row.id === "hold" ? t.ansi3 : t.muted)
      .when(toggle, el => el.cursor_pointer().hover(s => s.bg(t.hover)).on_click((_e, cx) => {
        if (this.view.busy) return;
        this.expanded = !this.expanded;
        if (!this.expanded && !this.rows().some(r => r.card?.key === this.cursor)) this.select(null, cx);
        cx.notify();
      }).child(row.folded ? "▸" : "▾"))
      .child(row.label).child(String(row.count));
  }

  row(t, { card, section }, active, triage) {
    const unread = isUnread(card, triage);
    const chosen = answerSummary(card);
    return v_flex().id(`item-${card.key}`).flex_none().min_w(0).gap(5).px(11).py(9)
      .border_l(3).border_color(active ? t.working : t.chrome).bg(active ? t.selected : t.chrome)
      .cursor_pointer().hover(s => s.bg(active ? t.selected : t.hover))
      .on_click((_e, cx) => {
        if (this.view.busy) return;
        this.detail = this.panel;
        this.select(card.key, cx);
      })
      .child(h_flex().min_w(0).items_center().gap(6).text_size(11).text_color(t.muted)
        .when(unread, el => el.child(div().text_color(t.working).child("●")))
        .child(div().flex_1().min_w(0).truncate().child(sourceLabel(card)))
        .child(div().flex_none().child(stateLabel(card, section))))
      .child(div().min_w(0).text_size(13).when(this.panel, el => el.whitespace_normal())
        .when(!this.panel, el => el.truncate()).when(unread || active, el => el.font_semibold()).child(card.question))
      .when(Boolean(chosen?.text), el => el.child(div().id(`item-answer-${card.key}`).min_w(0).truncate()
        .text_size(11).text_color(chosen.dismissed ? t.muted : t.ansi2)
        .child(chosen.dismissed ? chosen.text : `✓ ${chosen.text}`)));
  }

  render(cx) {
    if (!this.view) return div();
    const showing = this.panel || this.role === "button" ? inboxPanel(layout()) : null;
    if (this.panel) {
      if (!showing) { this.shown = false; return div(); }
      if (!this.shown && !checking()) {
        this.shown = true;
        this.focusTimer?.cancel();
        this.focusTimer = cx.timer.after(0, () => { if (this.shown && !this.view.draft?.input) this.handle.focus(); });
      }
    }
    this.view.sync(cx, this.tab === "answered");
    const t = theme(), snapshot = this.view.snapshot;
    const count = snapshot?.counts.open ?? 0;
    if (this.role === "button") {
      return h_flex().size_full().items_center().bg(t.chrome).border_b(1).border_color(t.border)
        .child(Button.new("hj-inbox-open").flex().w(30).h(26).relative().items_center().justify_center().rounded(6)
          .bg(showing ? t.selected : t.chrome).text_color(showing ? t.foreground : t.muted)
          .accessibility_label("요청함").tooltip(this.view.error ? `요청함 · ${this.view.error}` : (count ? `요청함 · 답변 대기 ${count}건` : "요청함"))
          .cursor_pointer().hover(s => s.bg(t.hover)).on_mouse_down("left", stop)
          .on_click(() => {
            if (showing === null) run("mod.open", { name: "hj-inbox" });
            else if (showing) run("layout.hide", { id: "panel" });
            else showPanel();
          }).child(svg("mods/hj-inbox/inbox.svg").size(14))
          .when(Boolean(snapshot?.counts.unread), el => el.child(div().absolute().top(4).right(4).size(5).rounded(3).bg(t.accent))));
    }
    const groups = this.groups(), rows = this.rows(groups);
    const editing = this.view.draft?.card;
    const { card, row, index } = selection(rows, this.cursor, this.index);
    const waiting = !snapshot || (this.tab === "answered" && !snapshot.historyLoaded && Boolean(this.cursor) && card?.key !== this.cursor);
    this.index = index;
    if (!waiting) {
      if (this.pendingScroll) {
        if (row >= 0) this.scroll.scroll_to_item(row);
        this.pendingScroll = false;
      }
      if (!editing || editing.key === card?.key) this.cursor = card?.key;
    }
    const chip = (id, label, selected, click) => Button.new(id).flex().min_w(0).h(26).px(this.panel ? 6 : 9).rounded(5).items_center()
      .bg(selected ? t.selected : t.chrome).cursor_pointer().hover(s => s.bg(t.hover))
      .on_mouse_down("left", (e, cx) => this.view.press(id, e, cx))
      .on_click((_e, cx) => { if (!this.view.busy && this.view.client) click(cx); })
      .child(label);
    const tab = (id, label) => chip(id, label, this.tab === id, cx => {
      if (this.tab === id) return;
      this.setTab(id, cx);
      this.select(null, cx);
    });
    const filter = (id, label) => {
      const name = `filter-${id}`;
      const trigger = chip(name, div().min_w(0).max_w(140).truncate().child(this[id] || label), Boolean(this[id] || this.filter === id), cx => {
        this.filter = this.filter === id ? null : id;
        cx.notify();
      }).tooltip(this[id] || label);
      return this.filter === id ? this.view.popup(name, trigger, this.filters(t, snapshot?.cards ?? [])) : trigger;
    };
    const error = this.view.error;
    const empty = !snapshot ? "불러오는 중…" : this.tab === "answered" ? "처리한 항목이 없습니다."
      : this.tab === "outbox" ? "전달을 기다리는 답변이 없습니다." : "지금 답할 항목이 없습니다.";
    const detail = !this.panel || (this.detail && card);
    const root = v_flex().id("inbox").size_full().min_h(0).min_w(0).track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .when(this.panel && Boolean(detail || this.filter), el => el.on_mouse_down("back", (e, cx) => {
        stop(e, cx);
        this.back(cx);
      }))
      .bg(t.background).text_color(t.foreground).text_size(12);
    const tabs = h_flex().flex_none().items_center().gap(3)
      .child(tab("open", `답변 대기 ${groups?.open ?? 0}`))
      .child(tab("outbox", `전달 대기 ${groups?.outbox.length ?? 0}`).when(Boolean(groups?.outbox.length), el => el.text_color(t.ansi3)))
      .child(tab("answered", this.tab === "answered" ? `처리됨 ${groups?.answered.length ?? 0}` : "처리됨"));
    const filters = h_flex().min_w(0).items_center().gap(3)
      .child(filter("project", "프로젝트 ▾")).child(filter("run", "런 ▾"))
      .when(Boolean(this.project || this.run), el => el.child(chip("filter-reset", "초기화", false, cx => this.changeScope(null, null, cx))));
    if (this.panel) {
      const expand = Button.new("inbox-popup").flex().flex_none().size(22).items_center().justify_center().rounded(5)
        .bg(t.chrome).text_color(t.muted).accessibility_label("팝업으로 크게 보기").tooltip("팝업으로 크게 보기")
        .cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)).on_mouse_down("left", stop)
        .on_click((_e, cx) => this.openPopup(cx))
        .child(svg("mods/hj-inbox/expand.svg").size(12));
      root.child(h_flex().id("inbox-panel-header").h(36).px(10).gap(2).flex_none().items_center().bg(t.chrome)
        .child(detail ? chip("inbox-back", "‹ 목록", false, cx => this.back(cx)) : tabs)
        .child(div().flex_1()).child(expand).child(chip("close", "×", false, () => run("layout.hide", { id: "panel" })).tooltip("요청함 닫기")));
      if (!detail) root.child(filters.h(32).px(10).flex_none().bg(t.chrome).border_b(1).border_color(t.border));
    } else {
      root.child(h_flex().flex_none().h(44).px(14).gap(8).items_center().bg(t.chrome).border_b(1).border_color(t.border)
        .child(div().font_semibold().text_size(15).child("요청함")).child(tabs).child(div().flex_1()).child(filters)
        .when(Boolean(props()?.overlay), el => el.child(chip("close", "닫기", false, () => closeOverlay(props().overlay)))));
    }
    if (error || this.view.notice) root.child(div().flex_none().px(14).py(6).text_color(error ? t.ansi1 : t.muted)
      .whitespace_normal().child(error || this.view.notice));
    const body = h_flex().flex_1().min_h(0).min_w(0).on_mouse_down("left", stop);
    if (!this.panel || !detail) body.child(v_flex().id("inbox-rows").min_w(0).min_h(0).bg(t.chrome)
      .when(this.panel, el => el.flex_1()).when(!this.panel, el => el.w(240).flex_none().border_r(1).border_color(t.border))
      .overflow_y_scrollbar().track_scroll(this.scroll)
      .children(rows.map(row => row.card ? this.row(t, row, row.card === card, snapshot.triage) : this.section(t, row)))
      .when(this.panel && !card, el => el.child(div().p(14).text_color(t.muted).child(empty))));
    if (detail) body.child(v_flex().id(`detail-${card?.key ?? "empty"}`).flex_1().min_w(0).min_h(0)
      .when(this.panel, el => el.overflow_y_scrollbar().p(10))
      .when(!this.panel, el => el.h_full())
      .child(card ? this.view.render(card, "full", { split: !this.panel })
        : div().when(!this.panel, el => el.p(24)).text_color(t.muted).child(empty)));
    const hint = this.panel ? (detail ? "A 추천안   1–9 선택   R 답변   Esc 목록" : "↑↓ 이동   Enter 열기   Esc 닫기")
      : "↑↓ 이동    A 추천안    1–9 미리보기    Enter 확정·폼 열기    R 직접 답변    S 미루기    X 제외    O 보고서    T 질문 보내고 대화    Esc 취소·닫기";
    return root.child(body).child(div().flex_none().px(12).py(7).text_size(11).text_color(t.muted)
      .border_t(1).border_color(t.border).child(hint));
  }
}
