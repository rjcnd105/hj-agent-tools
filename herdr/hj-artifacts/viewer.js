import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { exec, readTextFile } from "herdr";
import { Scroller, unzoom } from "./scroller.js";
import { CACHE } from "./model.js";
import { chip, label, renderBlock, tone, typed } from "./blocks.js";
import { BODY_MAX, fitOverview, overviewOrder, OVERVIEW_MAX, picturePath, sectionTarget, SIDE_BY_SIDE, stepTarget, viewArgs } from "./view-model.js";
import { Comments, GUTTER, SHEET_BREAK, SIDEBAR } from "./comments.js";
import { validReport } from "./report-schema.js";

const OVERVIEW = "artifact-overview";
const BODY_DIVIDER_HEIGHT = 24;
const stop = (_e, cx) => cx.stop_propagation();
const statusColor = (t, status) => ({ done: tone(t, "+"), blocked: tone(t, "?"), "needs-decision": t.accent })[status] ?? t.muted;
const titleNumber = (n) => String(n).padStart(2, "0");

async function readReport(location, id, home) {
  const out = await exec(location.cli, viewArgs(location.store, `${home}/${CACHE}`, id), { timeout: 10000 });
  if (out.code !== 0) throw new Error(out.stderr.trim() || `ade exited ${out.code}`);
  const model = JSON.parse(out.stdout);
  if (typeof model?.schema === "number" && model.schema !== 1) return { update: true, version: model.version };
  if (!validReport(model, id)) throw new Error("ade 보고서 응답 형식이 올바르지 않습니다");
  const media = model.sections.flatMap((s) => s.blocks.filter((b) => b.kind === "image" || b.kind === "figure"));
  // CLI names only materialized cache files. Decode and paint are separate;
  // a code fallback isn't an image.
  const missing = media.filter((b) => (b.kind === "image" || b.src != null) && !picturePath(b)).length;
  return { model, missing };
}

export class Viewer {
  constructor(row, size, { qa = false, location, delivery, focus, reload, go, onSeen, timelineScroll }) {
    this.row = row;
    this.qa = qa;
    this.scroll = new Scroller("artifact-report-scroll");
    this.scroll.width = size.width;
    this.scroll.height = size.height;
    this.heights = new Map();
    this.blockHeights = new Map();
    this.headingHeights = new Map();
    this.paneWidth = size.width || 960;
    this.step = 0;
    this.onSeen = onSeen;
    this.comments = new Comments({ id: row.id, location, delivery, focus, reload, go, qa, timelineScroll,
      redraw: (cx) => this.notify(cx),
      jump: (block, cx) => this.jumpBlock(block, cx) });
  }

  attach(cx, content) {
    this.content = content;
    cx.notify(content); // Drop any description left from the previous report.
    // Events owned by the retained document can change parent chrome (sidebar,
    // scroll position). Wake the parent task without keeping any callback cx.
    cx.spawn(async (cx) => {
      while (this.content) {
        await new Promise((resume) => { this.wake = resume; });
        if (this.content) cx.notify();
      }
    });
  }

  notify(cx) {
    if (this.wake) this.wake();
    else cx.notify();
  }

  release() {
    this.content = null; // The shell owns the entity for the lifetime of the tab.
    const wake = this.wake;
    this.wake = null;
    wake?.();
    this.comments.release();
    this.request = null;
    this.versionCheck = null;
  }

  syncVersion(location, home, cx, { includeComments = false } = {}) {
    const { store } = location;
    const { id } = this.row;
    if (!store || !/^[a-zA-Z0-9_-]{1,120}$/.test(id)) return;

    // The list may not include this report. Comments and history do not bump its version.
    const defer = (request, comments) => {
      request.includeComments ||= comments;
      request.recheck = (cx) => this.syncVersion(location, home, cx, { includeComments: request.includeComments });
    };
    if (this.request) { defer(this.request, includeComments); return; }
    const check = this.versionCheck = { location, includeComments: includeComments ||
      (this.versionCheck?.location === location && this.versionCheck.includeComments) };
    cx.spawn(async (cx) => {
      let version;
      try {
        const raw = await readTextFile(`${store}/a/${id}/meta.json`);
        version = JSON.parse(raw)?.version;
      } catch { /* Keep the current report if the store is unavailable. */ }
      if (this.versionCheck !== check) return;
      this.versionCheck = null;
      if (!Number.isSafeInteger(version) || version < 1) return;
      const newer = location !== this.dataLocation || version > this.loadedVersion;
      if (!newer && !check.includeComments) return;
      if (newer && this.deferVersion(version)) this.notify(cx);
      else if (this.request) defer(this.request, check.includeComments);
      else this.load(location, home, cx, { expectedVersion: version, preservePin: true });
    });
  }

  deferVersion(version) {
    if (this.comments.editor?.target.kind !== "pin" || !(version > this.loadedVersion)) return false;
    this.pendingVersion = version;
    return true;
  }

  load(location, home, cx, { expectedVersion = 0, preservePin = false } = {}) {
    const request = this.request = {};
    this.error = null;
    this.pendingVersion = null;
    cx.spawn(async (cx) => {
      try {
        const acceptRead = this.comments.beginReportRead();
        const next = await readReport(location, this.row.id, home);
        if (this.request !== request) return;
        const version = next.model?.version ?? next.version ?? expectedVersion;
        // A publish may win the race between reading meta and the CLI view.
        if (!preservePin || !this.deferVersion(version)) {
          const changed = location !== this.dataLocation || next.model?.version !== this.model?.version;
          if (next.model) acceptRead(next.model);
          this.data = next;
          this.dataLocation = location;
          this.loadedVersion = version;
          if (changed) {
            this.plan = null;
            // Retained element IDs can report the same size across versions.
            // Keep their measurements until the host reports a different size.
            this.frame = null;
            this.videoError = false;
            this.step = 0;
            this.stepBlock = null;
            if (this.flow === "step") this.comments.limitCursor([]);
            this.scroll.setTop(0);
          }
          if (next.model) this.markSeen(location, next.model.version, cx);
        }
      } catch (error) {
        if (this.request !== request) return;
        this.error = String(error?.message ?? error).trim().split(/\r?\n/, 1)[0];
      }
      this.request = null;
      request.recheck?.(cx);
      this.notify(cx);
    });
    this.notify(cx);
  }

  markSeen(location, version, cx) {
    if (location === this.seen?.location && version <= this.seen.version) return;
    const seen = this.seen = { location, version };
    cx.spawn(async (cx) => {
      try {
        const result = await exec(location.cli, ["--store", location.store, "seen", "--version", String(version), "--", this.row.id],
          { timeout: 5000 });
        if (result.code !== 0) throw new Error("ade seen failed");
        this.onSeen?.(location, cx);
      } catch {
        if (this.seen === seen) this.seen = null;
      }
    });
  }

  get model() { return this.data?.model; }
  get title() { return this.model?.head.title.t ?? this.row.title; }
  get stepSection() { return this.model?.sections[this.step - 1]; }

  geometry() {
    // Keep offsets in continuous reading coordinates, even while a step is shown.
    let y = (this.heights.get(OVERVIEW) ?? 0) + BODY_DIVIDER_HEIGHT;
    return (this.model?.sections ?? []).map((s) => {
      const start = y;
      y += this.heights.get(s.id) ?? 0;
      return { id: s.id, level: s.level, y: start };
    });
  }

  setReading(flow, overview, ruler) {
    if (this.flow !== flow) {
      const geometry = this.geometry();
      const step = this.flow === "scroll" && flow === "step"
        ? geometry.findLastIndex(({ y }) => y <= this.scroll.top + 1) + 1 : this.step;
      this.scrollRestore = flow === "scroll" && this.flow === "step" ? geometry[step - 1]?.y ?? 0 : 0;
      this.step = step;
      this.stepBlock = null;
      if (flow === "step") this.comments.limitCursor(this.stepSection?.blocks ?? []);
    }
    this.flow = flow;
    this.overviewVariant = overview;
    this.ruler = ruler;
  }

  setStep(step, cx) {
    if (step === this.step) return;
    this.step = step;
    this.stepBlock = null;
    this.comments.limitCursor(this.stepSection?.blocks ?? []);
    this.scroll.setTop(0);
    this.notify(cx);
  }

  jump(id, cx) {
    const geometry = this.geometry();
    const i = geometry.findIndex((s) => s.id === id);
    if (i < 0) return;
    if (this.flow === "step") this.setStep(i + 1, cx);
    else if (this.scroll.setTop(geometry[i].y)) this.notify(cx);
  }

  jumpBlock(id, cx) {
    const section = this.model?.sections.find((s) => s.blocks.some((b) => b.id === id));
    const sectionY = section && this.geometry().find((s) => s.id === section.id)?.y;
    if (sectionY == null) return;
    const step = this.flow === "step";
    if (step) {
      const target = this.model.sections.indexOf(section) + 1;
      if (target !== this.step) {
        this.setStep(target, cx);
        const h = this.heights.get(section.id);
        if (h) this.scroll.measure([Math.max(h, this.scroll.height, 1)]);
        else { this.stepBlock = id; return; }
      }
    }
    let y = (step ? 0 : sectionY) + 17 + (section.title ? (this.headingHeights.get(section.id) ?? 22) + 12 : 0);
    for (const block of section.blocks) {
      if (block.id === id) break;
      y += (this.blockHeights.get(block.id) ?? 32) + 12;
    }
    if (this.scroll.setTop(y)) this.notify(cx);
  }

  move(key, cx) {
    const blocks = this.flow === "step" ? this.stepSection?.blocks ?? [] : undefined;
    if (this.comments.key(key, cx, blocks)) return true;
    if (this.comments.focused) return false;
    if (this.flow === "step" && this.model) {
      const target = stepTarget(this.model.sections, this.step, key);
      if (target != null) { this.setStep(target, cx); return true; }
    }
    if (key === "cmd-up" || key === "cmd-down" || key === "pageup" || key === "pagedown") {
      const y = key === "cmd-up" ? 0 : key === "cmd-down" ? this.scroll.max() :
        this.scroll.top + (key === "pageup" ? -1 : 1) * this.scroll.height;
      if (this.scroll.setTop(y)) this.notify(cx);
      return true;
    }
    if (!/^(?:[0-5]|alt-up|alt-down)$/.test(key)) return false;
    if (!this.model) return true;
    const y = sectionTarget(this.geometry(), this.scroll.top, key);
    if (y != null && this.scroll.setTop(y)) this.notify(cx);
    return true;
  }

  qaComments(command, cx) {
    if (!this.qa || !this.model || !this.comments.projection) return;
    const c = this.comments;
    const block = c.blocks.find((b) => (b.rows?.length || b.opts?.length) && b.kind !== "prose");
    if (command === "qa-comments-choose") c.choose(c.lastOptions.find((option) => !option.disabled), cx);
    else if (command === "qa-comments-row" && block) {
      this.jumpBlock(block.id, cx);
      c.addPin(block.id, 0, cx);
      c.editor.input.set_value("QA: 다시 발행한 뒤에도 이 행에 핀이 남는지 확인합니다.");
      c.change(c.editor, cx);
      c.submit(c.editor, cx);
    } else if (command === "qa-comments-prompt" && block) {
      this.jumpBlock(block.id, cx);
      c.pinPrompt(block.id, "근거", cx);
    } else if (command === "qa-comments-draft") {
      c.feedbackFocus(cx);
      c.feedback.input.set_value("QA: Herdr를 다시 시작한 뒤에도 초안이 남는지 확인합니다.");
      c.change(c.feedback, cx);
    } else if (command === "qa-comments-open") c.feedbackFocus(cx);
    else if (command === "qa-comments-close") c.closeSidebar(cx);
    else if (command === "qa-comments-next-pin") c.key("n", cx);
    else if (command === "qa-comments-retry") {
      const failed = c.dump().delivery.find(({ retry }) => retry);
      if (failed) c.retry(failed, cx);
    }
  }

  qaHistory(command, cx) {
    if (this.qa && this.model && this.comments.history) this.comments.qaHistory(command, cx);
  }

  dump() {
    return {
      schema: this.model?.schema ?? null, version: this.model?.version ?? null, viewer_error: this.error ?? null,
      scroll_y: this.scroll.top, sections: this.geometry(), pane_height: this.scroll.height,
      pane_width: this.paneWidth, reading_flow: this.flow, reading_ruler: this.ruler,
      reading_step: this.flow === "step" ? this.step : null, overview_variant: this.overviewVariant,
      overview_height: this.heights.get(OVERVIEW) ?? null, overview_folded: this.plan?.fit.folded ?? [],
      overview_blocks: this.plan?.fit.groups.flatMap((g) => g.blocks.map(({ block, mode, todo }) =>
        ({ id: block.id, mode, todo: todo?.id ?? null }))) ?? [],
      images: { missing: this.data?.missing ?? null }, blocks_drawn: this.blocksDrawn ?? {},
      frame: this.frame ?? null,
      ...this.comments.dump(),
    };
  }

  syncPlan(width, height) {
    const variant = this.overviewVariant;
    if (width === this.plan?.width && height === this.plan.height && variant === this.plan.variant) return;
    this.plan = { width, height, variant, fit: fitOverview(this.model, width, height, 0, variant) };
  }

  measure(id, height, cx) {
    const h = unzoom(height);
    const previous = this.heights.get(id);
    if (h === previous) return;
    this.heights.set(id, h);
    if (id === OVERVIEW && this.plan.variant !== "leads" && h > this.plan.height + 1 && this.plan.fit.groups.some((g) => g.blocks.length)) {
      this.plan.fit = fitOverview(this.model, this.plan.width, this.plan.height, this.plan.fit.folded.length + 1, this.plan.variant);
    }
    if (this.stepBlock && id === this.stepSection?.id) {
      const block = this.stepBlock;
      this.stepBlock = null;
      this.scroll.measure([Math.max(h, this.scroll.height, 1)]);
      this.jumpBlock(block, cx);
    }
    this.notify(cx);
  }

  overview(t, width) {
    const { head } = this.model;
    const callout = (caption, body, color) => h_flex().gap(8).items_start().min_w(0)
      .child(label(caption, color, 11).font_semibold().flex_none())
      .child(div().flex_1().min_w(0).child(body));
    const view = v_flex().w(width).max_w(width).min_w(0).gap(8)
      .child(h_flex().items_start().gap(8)
        .child(chip(head.status_label, t, statusColor(t, head.status)).flex_none())
        .child(div().min_w(0).flex_1().child(typed(head.title, `${OVERVIEW}-title`, t, { weight: 600 }))));
    const order = overviewOrder(this.plan.variant);
    for (const part of order.slice(0, order.indexOf("sections"))) {
      if (part === "verdict") view.child(typed(head.verdict, `${OVERVIEW}-verdict`, t, { size: 22, weight: 600 }));
      if (part === "ask") view.child(head.ask
        ? callout("할 일", typed(head.ask, `${OVERVIEW}-ask`, t, { weight: 600 }), t.accent)
          .px(8).py(6).rounded(5).border_1().border_color(t.accent).bg(t.surface)
        : label("할 일 없음", t.muted, 12));
      if (part === "risk" && head.risk) view.child(callout("뒤집힐 수 있는 곳", typed(head.risk, `${OVERVIEW}-risk`, t, { size: 12, color: t.muted }), tone(t, "?")));
    }
    view.child(div().h(1).w_full().bg(t.border));
    const options = { prefix: OVERVIEW, t, width, overview: true };
    const leads = this.plan.variant === "leads";
    for (const [i, g] of this.plan.fit.groups.entries()) {
      const group = v_flex().gap(4).min_w(0)
        .child(h_flex().id(`${OVERVIEW}-jump-${g.section}`).gap(8).items_start().rounded(4).cursor_pointer()
          .hover((s) => s.bg(t.hover)).on_mouse_down("left", stop).on_click((_e, cx) => this.jump(g.section, cx))
          .child(label(titleNumber(i + 1), t.accent, 11).w(20).flex_none())
          .child(div().flex_1().min_w(0).when(leads, (e) => e.h(20).overflow_hidden())
            .child(typed(leads ? g.lead ?? g.title : g.title, `${OVERVIEW}-title-${g.section}`, t,
              { size: leads ? 13 : 14, weight: leads ? 400 : 600 })))
          .when(!leads, (e) => e.child(label(g.collapsed ? "본문에서 보기 ›" : g.folded.join(" · "), t.dim, 10)
            .max_w(width < 600 ? 86 : 220).truncate()))
          .when(leads && Boolean(g.lead), (e) => e.tooltip(g.lead.t)));
      if (!leads && !g.blocks.length && g.lead) group.child(typed(g.lead, `${OVERVIEW}-lead-${g.section}`, t, { color: t.muted }));
      for (const { block, mode, todo } of g.blocks) {
        if (!todo) group.child(renderBlock(block, { ...options, mode }));
        else if (width >= SIDE_BY_SIDE) {
          const side = Math.floor((width - 12) * 0.38), primary = width - 12 - side;
          group.child(h_flex().gap(12).items_start()
            .child(div().w(primary).flex_none().child(renderBlock(block, { ...options, width: primary, mode })))
            .child(div().w(side).flex_none().child(renderBlock(todo, { ...options, width: side, mode: "compact" }))));
        } else group.child(renderBlock(block, { ...options, mode }))
          .child(renderBlock(todo, { ...options, mode: "compact" }));
      }
      view.child(group);
    }
    if (order.includes("gaps") && head.gaps.length) {
      const items = (width >= SIDE_BY_SIDE ? h_flex() : v_flex()).gap(8).items_start();
      head.gaps.forEach((g, i) => items.child(h_flex().gap(4).min_w(0)
        .when(width >= SIDE_BY_SIDE, (e) => e.flex_1()).child(label("•", tone(t, "?"), 11))
        .child(div().flex_1().min_w(0).child(typed(g, `${OVERVIEW}-gap-${i}`, t, { size: 12 })))));
      view.child(v_flex().p(8).gap(4).rounded(5).bg(t.surface).border_l_2().border_color(tone(t, "?"))
        .child(label(`자료가 답하지 못한 것  ${head.gaps.length}`, tone(t, "?"), 12).font_semibold()).child(items));
    }
    return v_flex().id(OVERVIEW).w_full().items_center().flex_none().py(12)
      .on_size_change(({ height }, cx) => this.measure(OVERVIEW, height, cx)).child(view);
  }

  openVideo(file, cx) {
    const { data, dataLocation: location } = this;
    if (!location) return;
    cx.spawn(async (cx) => {
      let failed;
      try {
        const out = await exec(location.cli, ["--store", location.store, "open", "--asset", file, "--", this.row.id],
          { timeout: 10000 });
        failed = out.code !== 0;
      } catch { failed = true; }
      if (this.data !== data || this.videoError === failed) return;
      this.videoError = failed;
      this.notify(cx);
    });
  }

  fullSection(section, width, t, index, counts) {
    const id = `artifact-body-${section.id}`;
    const view = v_flex().w(width).min_w(0).gap(12).py(16).border_t_1().border_color(t.border);
    const size = (map, key) => ({ height }, cx) => {
      const h = unzoom(height);
      if (h !== map.get(key)) { map.set(key, h); this.notify(cx); }
    };
    if (section.title) view.child(h_flex().id(`${id}-heading`).gap(8).items_start()
      .on_size_change(size(this.headingHeights, section.id))
      .child(label(section.level === 2 ? titleNumber(index + 1) : "↳", t.accent, 11).w(20).flex_none())
      .child(div().flex_1().min_w(0).child(typed(section.title, `${id}-title`, t, { size: 17, weight: 600 }))));
    const comments = this.comments;
    const options = { prefix: id, t, width: Math.max(1, width - GUTTER), rowGutter: GUTTER, ruler: this.ruler,
      decorateRow: (block, row, node) => comments.decorate(t, block, row, node),
      decorateBlock: (block, node) => comments.decorate(t, block.id, null, node)
        .on_size_change(size(this.blockHeights, block.id)),
      pinHighlights: (block) => comments.highlights(block),
      onSelection: (block, selection, cx) => comments.onSelection(block, selection, cx),
      onOpenVideo: (file, cx) => this.openVideo(file, cx) };
    for (const block of section.blocks) {
      view.child(renderBlock(block, options));
      counts[block.kind] = (counts[block.kind] ?? 0) + 1;
    }
    return v_flex().id(id).w_full().items_center().flex_none()
      .on_size_change(({ height }, cx) => this.measure(section.id, height, cx)).child(view);
  }

  renderContent({ t, width, stepped, selected }) {
    const start = this.qa && !this.frame ? Date.now() : null;
    const counts = {};
    const report = v_flex().relative().w_full().flex_none()
      .when(!stepped || !selected, (e) => e.child(this.overview(t, width)))
      .when(!stepped && this.model.sections.length > 0, (e) => e.child(h_flex().id("artifact-body-divider")
        .w_full().h(BODY_DIVIDER_HEIGHT).flex_none().justify_center()
        .child(h_flex().w(width).px(8).items_center().bg(t.raised)
          .child(label("본문", t.muted, 11).font_semibold()))))
      .children(stepped ? selected ? [this.fullSection(selected, width, t, this.step - 1, counts)] : []
        : this.model.sections.map((s, i) => this.fullSection(s, width, t, i, counts)));
    if (this.qa) this.blocksDrawn = counts;
    if (start !== null) {
      const build = Date.now() - start;
      report.child(div().id(`artifact-report-frame-${this.model.version}`).absolute().top(0).left(0).w(1).h(1)
        .on_size_change(() => { this.frame ??= { build_ms: build, layout_callback_ms: Date.now() - start }; }));
    }
    return report;
  }

  renderDocument() {
    return this.model && this.contentInput ? this.renderContent(this.contentInput) : div();
  }

  document(input, section, cx) {
    if (!this.content) return this.renderContent(input);
    const comments = this.comments;
    const recipient = comments.choice?.recipient;
    const key = [this.model, this.plan.fit, input.width, input.stepped, input.selected, section, this.ruler,
      comments.renderRevision, comments.deliveryItems, recipient?.address, recipient?.created_ms,
      JSON.stringify([input.t, ...(comments.draftEntries ?? [])])];
    const redraw = !this.contentKey || key.some((value, i) => value !== this.contentKey[i]);
    this.contentKey = key;
    this.contentInput = input;
    if (redraw && !this.contentUpdateQueued) {
      this.contentUpdateQueued = true;
      cx.timer.after(0, (cx) => {
        this.contentUpdateQueued = false;
        if (this.content) cx.notify(this.content);
      });
    }
    return this.content;
  }

  view(t, retry, live, space, cx) {
    if (this.data?.update) return label("ade를 업데이트하세요", t.foreground, 13).p(12);
    if (this.error || !this.model) return h_flex().px(12).py(8).gap(8).items_start()
      .child(label(this.error ? "보고서를 열지 못했습니다" : "보고서 불러오는 중…", this.error ? t.blocked : t.muted))
      .when(Boolean(this.error), (e) => e.child(chip("다시 시도", t, t.accent).id("artifact-view-retry").cursor_pointer()
        .on_click((_e, cx) => retry(cx))));
    const narrow = this.comments.narrow = this.paneWidth < SHEET_BREAK;
    this.comments.update(this.model, narrow);
    this.comments.syncRecipient(live, space, cx);
    const remaining = this.paneWidth - (this.comments.open && !narrow ? SIDEBAR : 0);
    const width = Math.min(BODY_MAX, Math.max(1, remaining - 32));
    const height = this.scroll.height || OVERVIEW_MAX;
    this.syncPlan(width, Math.min(height, OVERVIEW_MAX));
    const stepped = this.flow === "step";
    const selected = stepped ? this.stepSection : null;
    const geometry = stepped ? [] : this.geometry();
    const last = geometry.at(-1);
    // One measured item keeps native Markdown in natural flow. Step mode builds
    // only the current screen; a long section can still scroll within that step.
    this.scroll.measure([last ? last.y + Math.max(height, this.heights.get(last.id) ?? 0)
      : Math.max(1, this.heights.get(selected?.id ?? OVERVIEW) ?? 0)]);
    if (this.scrollRestore != null) {
      this.scroll.setTop(this.scrollRestore);
      this.scrollRestore = null;
    }
    const section = geometry.findLast(({ y }) => y <= this.scroll.top + 1)?.id;
    const report = this.document({ t, width, stepped, selected }, section, cx);
    const view = v_flex().min_w(0).min_h(0).flex_1()
      .when(Boolean(this.comments.error), (e) => e.child(label(this.comments.error, t.blocked, 11).px(8)))
      .when(this.videoError === true, (e) => e.child(label("동영상을 열지 못했습니다", t.blocked, 11).px(8)))
      .when(Boolean(this.pendingVersion), (e) => e.child(h_flex().gap(8).px(8)
        .child(label(`v${this.pendingVersion} 발행됨 · 핀 초안을 저장하거나 닫은 뒤 불러오세요`, t.muted, 11))
        .child(chip("다시 불러오기", t, t.accent).id("artifact-reload-version").cursor_pointer().on_click((_e, cx) => retry(cx)))))
      .child(this.scroll.view(t, () => report))
      .when(stepped, (e) => {
        const max = this.model.sections.length;
        const arrow = (text, step, tooltip) => chip(text, t, step === this.step ? t.dim : t.muted)
          .when(step !== this.step, (button) => button.id(`artifact-step-${text}`).cursor_pointer()
            .tooltip(tooltip).on_click((_e, cx) => this.setStep(step, cx)));
        return e.child(h_flex().id("artifact-step-marker").flex_none().h(25).gap(8).items_center().justify_center()
          .border_t_1().border_color(t.border)
          .child(arrow("‹", Math.max(0, this.step - 1), "이전 절 (Alt+↑)"))
          .child(label(`${this.step} / ${max}${this.step === 0 ? " · 개요" : ""}`, t.muted, 11))
          .child(arrow("›", Math.min(max, this.step + 1), "다음 절 (Space 또는 Alt+↓)")));
      });
    return h_flex().id("artifact-viewer").relative().flex_1().items_stretch().min_h(0).w_full().overflow_hidden()
      .on_size_change(({ width }, cx) => {
        const actual = unzoom(width);
        if (actual > 0 && this.paneWidth !== actual) { this.paneWidth = actual; this.notify(cx); }
      })
      .child(view).when(this.comments.open, (e) => e.child(this.comments.sidebar(t, narrow ? Math.min(320, this.paneWidth) : SIDEBAR, narrow)));
  }
}
