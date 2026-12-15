import { div, image, PathBuilder } from "gpui-kit";
import { Button, h_flex, v_flex, TextView } from "gpui-base";
import { bandColumns, compareRows, faceStatsStart, numbered, picturePath, PROSE_MAX, traceGeometry, traceRows } from "./view-model.js";
import { renderFormBlock, renderRichTable } from "./rich-blocks.js";

// Author `:mark[...]` uses cool accent (`hl`) while user passive highlights use warm amber (`t.ansi3`).
export const tone = (t, mark) => ({ "!": t.ansi1, hi: t.ansi1, warn: t.ansi1, "+": t.ansi2, gd: t.ansi2, ok: t.ansi2,
  "?": t.ansi3, wn: t.ansi3, 추정: t.ansi3, est: t.ansi3, hl: t.accent, 예시: t.muted })[mark];
export const label = (s, color, size = 13) => div().min_w(0).whitespace_normal().text_size(size)
  .line_height(`${size + 5}px`).text_color(color).child(s ?? "");
export const chip = (s, t, color = t.muted) => label(s, color, 11).px(5).rounded(4).bg(t.raised);
const fraction = (value) => Math.max(0, Math.min(1, value));
export const highlightFill = (color, fallback, alpha = "38") => (/^#[\da-f]{6}$/i.test(color ?? "") ? `${color}${alpha}` : fallback);

export function markdown(src, marks, id, t, { size = 14, color = t.foreground, weight = 400, selectable = false, onOpenLink = null } = {}) {
  const view = TextView.markdown(id, src).selectable(selectable).scrollable(false).raw_html(false)
    .text_size(size).line_height(`${size + 5}px`).font_weight(weight).text_color(color)
    .when(Boolean(onOpenLink), (e) => e.on_link_click((url, cx) => onOpenLink(url, cx)));
  for (const [a, b, mark] of marks ?? []) {
    const color = tone(t, mark) ?? t.accent;
    view.highlight_range(a, b, highlightFill(color, t.selected, mark === "hl" ? "26" : "38"));
  }
  return view;
}

export function typed(value, id, t, { size = 13, color = t.foreground, weight = 400, plain = false, onOpenLink = null } = {}) {
  if (!value) return div();
  const base = tone(t, value.m) ?? color;
  if (plain) return label(value.t, base, size).font_weight(weight);
  if (value.md) {
    const text = markdown(value.t, value.marks, id, t, { size, color: base, weight, onOpenLink });
    return value.tag ? v_flex().child(text).child(chip(value.tag, t, tone(t, value.tag))) : text;
  }
  if (!value.marks?.length && !value.tag) return label(value.t, base, size).font_weight(weight);
  // Omit flex gap so Korean particles directly following marked phrases stay attached naturally.
  const row = h_flex().flex_wrap().min_w(0).items_center();
  const append = (s, mark) => {
    if (!s) return;
    if (!mark) { row.child(label(s, base, size).font_weight(weight)); return; }
    const c = tone(t, mark) ?? t.accent;
    const node = label(s, mark === "hl" ? t.foreground : c, size).font_weight(mark === "hl" ? 600 : weight);
    row.child(div().px(3).rounded(3).bg(highlightFill(c, t.raised, mark === "hl" ? "26" : "32")).child(node));
  };
  let from = 0;
  for (const [a, b, mark] of value.marks ?? []) {
    append(value.t.slice(from, a));
    append(value.t.slice(a, b), mark);
    from = b;
  }
  append(value.t.slice(from));
  if (value.tag) row.child(chip(value.tag, t, tone(t, value.tag)).ml(4));
  return row;
}

// Row IDs use wire indices, not screen or Markdown source order. Overview
// IDs have a different prefix; only full depth participates in feedback (A4).
const identify = (node, ctx, id) => ctx.face ? node : node.id(id);
const rowId = (ctx, index) => `${ctx.id}-row-${index}`;
const rowPanel = (ctx, index) => identify(h_flex(), ctx, rowId(ctx, index)).items_start().min_w(0);
const ruler = (ctx, node) => node.when((ctx.ruler || ctx.decorateBlock) && !ctx.overview && !ctx.face,
  (e) => e.hover((s) => s.bg(ctx.ruler ? ctx.t.raised : highlightFill(ctx.t.foreground, ctx.t.hover, "0b"))));
const pinRow = (ctx, index, node) => ctx.decorateRow && !ctx.overview && !ctx.face
  ? ctx.decorateRow(ctx.blockId, index, ruler(ctx, node)) : ruler(ctx, node);
const text = (ctx, value, part, style) => typed(value, `${ctx.id}-${part}`, ctx.t,
  ctx.face ? { ...style, plain: true } : { ...style, onOpenLink: ctx.onOpenLink ?? null });
const NARROW = 300;
const panel = (t) => v_flex().min_w(0).rounded(6).bg(t.surface).border_1().border_color(t.border);
const grow = (el) => div().flex_1().min_w(0).child(el);
const inset = (el) => div().w_full().min_w(0).child(el);

function tiles(items, count, render) {
  const grid = v_flex().gap(8);
  for (let p = 0; p < items.length; p += count) {
    const row = h_flex().gap(8).items_start();
    for (let i = p; i < p + count; i++) row.child(i < items.length ? grow(render(items[i], i)) : grow(div()));
    grid.child(row);
  }
  return grid;
}

const statsValue = (value, color, size, face) => label(value, color, size).font_semibold()
  .when(face, (e) => e.whitespace_nowrap().truncate());

function stats(b, ctx) {
  const { t, mode, width, face } = ctx;
  const columns = width < NARROW ? 1 : bandColumns(width, b.rows.length);
  const padding = 8, gap = 4, size = 13;
  // tiles uses an 8 px inter-card gap; each value row is inside the tile's border and padding.
  const valueWidth = (width - 8 * (columns - 1)) / columns - 2 * (padding + 1);
  return tiles(b.rows, columns, (r, i) => {
    const card = identify(panel(t), ctx, rowId(ctx, i)).p(padding).gap(3)
      .child(text(ctx, r.label, `${i}-label`, { color: t.muted, size: 12, weight: 600 }));
    if (r.series.length === 1) {
      const sample = r.series[0];
      card.child(statsValue(sample.v, tone(t, sample.m) ?? t.foreground, 22, face));
    } else {
      const scale = mode === "full" && ctx.overview ? 16 : 28;
      const valueRow = h_flex().gap(gap).items_end();
      const slots = Math.max(r.series.length, b.axis?.length ?? 0);
      const first = face ? faceStatsStart(r.series, valueWidth, { size, gap, slots }) : 0;
      for (let j = first; j < slots; j++) {
        const sample = r.series[j];
        const color = tone(t, sample?.m) ?? (sample ? t.foreground : t.dim);
        valueRow.child(grow(v_flex().gap(2).child(statsValue(sample?.v ?? "값 없음", color, size, face))
          .when(Boolean(r.bars), (e) => e.child(v_flex().h(scale).justify_end()
            .when(Boolean(sample), (slot) => slot.child(div().h(Math.max(2, scale * fraction(r.bars[j]))).rounded(2)
              .bg(tone(t, sample.m) ?? t.accent)))))
          .when(Boolean(b.axis), (e) => e.child(label(b.axis[j] ?? "", t.muted, 11)))));
      }
      card.child(valueRow);
    }
    if (r.note) card.child(text(ctx, r.note, `${i}-note`, { color: t.muted, size: 11 }));
    return pinRow(ctx, i, card);
  });
}

function tracePath(path, ctx) {
  const { t, width, id } = ctx;
  const inside = Math.max(1, width - 16);
  const { height, boxes } = traceGeometry(path.nodes, inside);
  const diagram = identify(div(), ctx, `${id}-path`).relative().w(inside).h(height);
  const draw = (builder, color) => window.paint_path(builder.build(), color).absolute().inset_0();
  path.edges.forEach(([from, to, unused]) => {
    const a = boxes[from], b = boxes[to];
    if (!a || !b) return;
    const ay = a.y + 13, by = b.y + 13;
    const color = unused ? t.dim : t.muted;
    const line = PathBuilder.stroke(1.3);
    if (unused) {
      const start = a.x + a.w / 2, end = b.x + b.w / 2, below = Math.max(a.y, b.y) + 56;
      line.dash_array([4, 4]).add_polygon([[start, a.y + 26], [start, below], [end, below], [end, b.y + 26]], false);
    } else if (ay === by && a.x + a.w < b.x) {
      line.add_polygon([[a.x + a.w, ay], [b.x - 1, by]], false);
    } else {
      line.add_polygon([[a.x + a.w, ay], [inside - 1, ay], [inside - 1, by - 32],
        [1, by - 32], [1, by], [b.x - 1, by]], false);
    }
    diagram.child(draw(line, color));
    if (!unused) diagram.child(draw(PathBuilder.fill().add_polygon([[b.x, by], [b.x - 6, by - 4], [b.x - 6, by + 4]], true), color));
  });
  path.nodes.forEach((node, i) => {
    const { x, y, w } = boxes[i];
    const color = node.bad ? tone(t, "!") : node.muted ? t.dim : t.foreground;
    diagram.child(div().absolute().left(x).top(y).w(w).h(26).rounded(5).bg(t.raised).border_1()
      .border_color(node.bad ? color : t.border).px(4).flex().items_center().justify_center()
      .child(label(node.name, color, 12).truncate().font_semibold()));
    if (node.bad) diagram.child(label("병목", color, 11).absolute().top(y - 16).left(x));
    if (node.muted) diagram.child(label("쓰지 않음", t.dim, 11).absolute().top(y + 28).left(x));
    else if (node.times.length) diagram.child(h_flex().absolute().left(x).top(y + 28).gap(3).max_w(w).overflow_hidden()
      .when(!ctx.face, (e) => e.tooltip(node.times.map(([time]) => time).join(" · ")))
      .children(node.times.map(([time, bad]) => label(time, bad ? tone(t, "!") : t.dim, 11).flex_none())));
  });
  return div().bg(t.surface).rounded(6).px(8).overflow_hidden().child(diagram);
}

function phases(b, ctx) {
  const { t, width } = ctx;
  const widthBar = Math.max(1, width - 72);
  const bar = h_flex().w(widthBar).h(8).overflow_hidden().rounded(4).bg(t.raised);
  const caption = h_flex().gap(8).flex_wrap().min_w(0);
  for (const p of b.phases) {
    const color = p.longest ? t.accent : t.muted;
    bar.child(div().w(widthBar * fraction(p.share)).h_full().flex_none().bg(color).border_r_1().border_color(t.surface)
      .when(!ctx.face, (e) => e.tooltip(`${p.name} · ${p.dur} · ${p.from}–${p.to}`)));
    caption.child(label(`${p.name} ${p.dur} · ${p.from}–${p.to}`, color, 11).font_weight(p.longest ? 600 : 400));
  }
  return h_flex().px(8).py(4).gap(8).items_start()
    .child(label(b.total, t.muted, 11).w(48).flex_none().font_semibold())
    .child(v_flex().gap(4).min_w(0).child(bar).child(caption));
}

function trace(b, ctx) {
  const { t, mode, width } = ctx;
  const list = v_flex().gap(4);
  if (width >= NARROW && b.path) list.child(tracePath(b.path, ctx));
  if (width >= NARROW && b.phases.length) list.child(phases(b, ctx));
  const hasTime = b.rows.some((r) => r.time);
  const starts = new Set(b.phases.map((p) => p.rows[0]).filter((i) => i > 0));
  const anomaly = tone(t, "!");
  // The face wire already selects the rows, including any non-anomalous fallback.
  const rows = ctx.face ? numbered(b.rows) : traceRows(b, mode);
  for (const { item: r, index: i } of rows) {
    const node = b.path?.nodes[r.node];
    const nodeText = () => label(node?.name, r.bad ? anomaly : t.muted, 11);
    list.child(pinRow(ctx, i, rowPanel(ctx, i).gap(8).px(8).py(4).rounded(4).bg(r.bad ? t.raised : t.surface)
      .when(r.bad, (e) => e.border_l_2().border_color(anomaly))
      .when(mode !== "bad" && starts.has(i), (e) => e.border_t_1().border_color(t.border))
      .child(label(hasTime ? r.time : String(i + 1), r.bad ? anomaly : t.dim, 11).w(hasTime ? 52 : 24).flex_none())
      .when(Boolean(b.path && width >= 580), (e) => e.child(nodeText().w(100).flex_none()))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .when(Boolean(node && width < 580), (e) => e.child(nodeText()))
        .child(text(ctx, r.text, `${i}-text`, { weight: r.bad ? 600 : 400 })))
      .when(Boolean(r.datum), (e) => e.child(div().w(Math.min(144, width * 0.24)).flex_none()
        .child(text(ctx, r.datum, `${i}-datum`, { size: 12, color: r.bad ? anomaly : t.muted }))))));
  }
  return list;
}

function table(ctx, count, headers, rows, minima) {
  const { t, width, id } = ctx;
  const minimum = minima.reduce((a, b) => a + b, 0);
  const gutter = ctx.rowGutter ?? 0;
  const inner = ctx.face ? width : Math.max(width, minimum + gutter);
  const extra = (inner - minimum - gutter) / count;
  const cell = (i, child) => v_flex().w(minima[i] + extra).flex_none().min_w(0).px(8).py(4).gap(2).child(child);
  const head = h_flex().w(inner).bg(t.raised).when(gutter > 0, (e) => e.child(div().w(gutter).flex_none()))
    .children(headers.map((h, i) => cell(i,
    text(ctx, h, `col-${i}`, { size: 11, weight: 600, color: t.muted }))));
  const outer = identify(div(), ctx, `${id}-table-scroll`).w_full();
  return (ctx.face ? outer.overflow_hidden() : outer.overflow_x_scrollbar())
    .child(v_flex().flex_none().w(inner).child(head).children(rows(cell)));
}

function compare(b, ctx) {
  const { t, mode, width } = ctx;
  const rows = compareRows(b, mode);
  if (width < NARROW) {
    return v_flex().gap(4).children(rows.map(({ item, index }) => pinRow(ctx, index, identify(panel(t), ctx, rowId(ctx, index)).p(6).gap(3)
      .child(h_flex().gap(4).items_start()
        .when(item.pick, (e) => e.child(chip("권고", t, t.accent).flex_none()))
        .child(grow(text(ctx, item.name, `${index}-name`, { weight: 600 }))))
      .children(item.cells.map((cell, j) => h_flex().gap(5).items_start()
        .child(grow(text(ctx, b.cols[j].head, `col-${j}`, { color: t.muted, size: 11 })))
        .child(grow(text(ctx, cell, `${index}-${j}`, { size: 12, weight: 600 }))))))));
  }
  return table(ctx, b.cols.length + 1, [b.corner, ...b.cols.map((c) => c.head)], (cell) => rows.map(({ item: r, index: i }) =>
    pinRow(ctx, i, rowPanel(ctx, i).bg(r.pick ? t.selected : t.surface).border_b_1().border_color(t.border)
      .child(cell(0, h_flex().gap(4).items_start()
        .when(r.pick, (e) => e.child(chip("권고", t, t.accent).flex_none()))
        .child(grow(text(ctx, r.name, `${i}-name`, { weight: 600 })))))
      .children(r.cells.map((c, j) => {
        const chipTone = { now: tone(t, "+"), later: tone(t, "?"), no: t.muted }[c.chip] ?? t.foreground;
        const value = text(ctx, c, `${i}-${j}`, { size: 12, color: chipTone });
        const bar = c.bar == null ? value : v_flex().items_end().gap(2).child(value)
          .child(div().w_full().h(3).rounded(2).bg(t.raised)
            .child(div().w(`${fraction(c.bar) * 100}%`).h_full().rounded(2).bg(r.pick ? t.accent : t.muted)));
        return cell(j + 1, c.chip ? h_flex().child(div().px(5).rounded(4).bg(t.raised).child(value)) : bar);
      })))), [120, ...b.cols.map((c) => c.num ? 76 : 100)]);
}

function decision(b, ctx) {
  const { t } = ctx;
  const canChoose = Boolean(ctx.decisionAction && !ctx.face);
  const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.surface;
  const surfaceBg = t.background ?? t.surface, hoverBg = t.hover ?? t.raised;
  const okColor = tone(t, "+") ?? t.accent;
  const warnColor = tone(t, "?") ?? t.muted;
  const stop = (_e, cx) => cx.stop_propagation();
  const actions = canChoose ? b.opts.map((_, i) => ctx.decisionAction(b.id, i)) : [];
  const current = actions[0]?.decision;
  const interactive = Boolean(current);
  const dismissed = current?.state === "dismissed";
  const anyArmed = actions.some((a) => a?.armed);
  const sentIndex = actions.findIndex((a) => a?.sent);
  const decided = interactive && !current.pending;
  const idPrefix = ctx.overview ? `overview-decision` : `decision`;
  const headerBadge = interactive
    ? decided
      ? label(dismissed ? "제외됨" : "✓ 선택 완료", solidFg, 11).font_semibold().px(6).py(1).rounded(4)
        .bg(dismissed ? t.muted : okColor).flex_none()
      : label("직접 선택", solidFg, 11).font_semibold().px(6).py(1).rounded(4).bg(solidBg).flex_none()
    : null;
  const statusNote = interactive
    ? decided
      ? label(dismissed ? "다시 선택 가능" : sentIndex < 0 ? "직접 답변" : `선택됨 · ${b.opts[sentIndex].name.t}`,
        dismissed ? t.muted : okColor, 11).font_semibold().max_w(220).truncate().flex_none()
      : label("안을 눌러 영향 확인 후 확정", t.accent, 11).font_semibold().flex_none()
    : null;
  const list = v_flex().gap(8)
    .when(interactive, (e) => e.p(ctx.overview ? 8 : 10).rounded(8)
      .bg(decided && !anyArmed ? t.surface : t.raised)
      .border_1().border_color(decided && !anyArmed ? okColor : t.accent))
    .child(h_flex().items_center().gap(6).flex_wrap().min_w(0)
      .when(Boolean(headerBadge), (e) => e.child(headerBadge))
      .child(grow(text(ctx, b.q, "question", { size: 14, weight: 600 })))
      .when(Boolean(statusNote), (e) => e.child(statusNote)))
    .when(Boolean(current?.answerText), (e) => e.child(label(current.answerText, t.foreground, 13)))
    .when(canChoose && !interactive, (e) => e.child(label("답변하려면 ade를 업데이트하세요", t.muted, 11)));
  const impactLine = (tag, value, part, tagColor) => h_flex().gap(8).items_start().min_w(0)
    .child(label(tag, tagColor, 11).font_semibold().w(58).px(5).py(1).rounded(4).bg(t.raised).flex_none())
    .child(grow(text(ctx, value, part, { color: t.foreground, size: 12 })));
  for (const [i, r] of b.opts.entries()) {
    const action = actions[i] ?? null;
    const armed = Boolean(action?.armed), sent = Boolean(action?.sent);
    // Keep recommendation distinct from user selection, and step back a prior sent option while staging a new pick.
    const activeSent = sent && !anyArmed;
    const userSelected = armed || activeSent;
    const badge = sent
      ? label("내가 선택한 안", activeSent ? solidFg : t.muted, 11).font_semibold().px(6).rounded(4)
        .bg(activeSent ? okColor : t.raised).flex_none()
      : r.pick ? chip("에이전트 권고", t, t.accent).font_semibold().flex_none() : null;
    const radio = div().size(16).mt(1).rounded_full().flex_none().flex().items_center().justify_center()
      .border_1().border_color(activeSent ? okColor : userSelected ? t.accent : t.muted)
      .when(activeSent, (e) => e.bg(okColor).text_color(solidFg).text_size(10).font_semibold().child("✓"))
      .when(armed, (e) => e.child(div().size(8).rounded_full().bg(t.accent)));
    const hasDetails = Boolean(r.gain || r.cost || r.next || r.revert);
    const rowBg = userSelected ? t.selected : surfaceBg;
    const rowBorder = activeSent ? okColor : userSelected ? t.accent : t.border;
    const confirmBtn = action
      ? div().id(`${idPrefix}-confirm-${b.id}:${i}`).h(26).px(10).flex_none().flex().items_center().justify_center()
        .rounded(5).text_size(11).when(armed, (e) => e.font_semibold().bg(solidBg).text_color(solidFg))
        .when(!armed && !sent, (e) => e.font_medium().border_1().border_color(t.accent).bg(surfaceBg).text_color(action.busy ? t.dim : t.accent))
        .when(!armed && sent, (e) => e.font_semibold().text_color(okColor))
        .when(!action.busy && (!sent || armed), (e) => e.cursor_pointer().when(!armed, (n) => n.hover((s) => s.bg(hoverBg)))
          .on_mouse_down("left", stop).on_click((_e, cx) => action.choose(cx)))
        .child(armed ? "선택 확정 · 보내기" : sent ? "✓ 선택됨" : "이 안 선택")
      : null;
    const headerRow = h_flex().gap(8).items_center().min_w(0)
      .child(h_flex().gap(6).items_center().flex_1().min_w(0)
        .when(interactive, (e) => e.child(radio))
        .when(Boolean(badge), (e) => e.child(badge))
        .child(grow(text(ctx, r.name, `${i}-name`, { size: 13.5, weight: 600 }))))
      .when(Boolean(armed), (e) => e.child(label("미리보기 중", t.accent, 11).font_semibold().flex_none()))
      .when(Boolean(confirmBtn && !armed), (e) => e.child(confirmBtn));
    const detailList = v_flex().gap(4).min_w(0).when(interactive, (e) => e.pl(22));
    if (hasDetails) {
      if (r.gain) detailList.child(impactLine("좋아짐", r.gain, `${i}-gain`, okColor));
      if (r.cost) detailList.child(impactLine("비용·위험", r.cost, `${i}-cost`, warnColor));
      if (r.next) detailList.child(impactLine("선택 후", r.next, `${i}-next`, t.accent));
      if (r.revert) detailList.child(impactLine("되돌림", r.revert, `${i}-revert`, t.muted));
    } else {
      detailList.child(text(ctx, r.cons, `${i}-cons`, { color: t.muted, size: 12 }));
    }
    const row = identify(v_flex(), ctx, rowId(ctx, i)).w_full().min_w(0).gap(6).px(10).py(9).rounded(6)
      .border_1().border_color(rowBorder).bg(rowBg)
      .when(Boolean(action && !armed && !sent && !action.busy), (e) => e.cursor_pointer().hover((s) => s.bg(hoverBg))
        .on_mouse_down("left", stop).on_click((_e, cx) => action.choose(cx)))
      .when(Boolean(action && armed), (e) => e.on_mouse_down_out((_e, cx) => action.cancel(cx)))
      .child(headerRow)
      .child(detailList);
    if (action && armed) {
      const preview = v_flex().id(`${idPrefix}-preview-${b.id}:${i}`).mt(2).p(8).gap(4).rounded(6)
        .bg(surfaceBg).border_1().border_color(t.accent)
        .child(label("확정 전 확인 · 이 안을 선택하면 이렇게 진행됩니다", t.accent, 11).font_semibold())
        .child(label(r.next?.t ? `진행 내용: ${r.next.t}` : `요약: ${r.cons.t}`, t.foreground, 12))
        .when(Boolean(r.cost?.t), (e) => e.child(label(`감수할 점: ${r.cost.t}`, warnColor, 11.5)))
        .when(Boolean(r.revert?.t), (e) => e.child(label(`되돌림: ${r.revert.t}`, t.muted, 11.5)))
        .child(h_flex().pt(4).gap(6).items_center().justify_end().min_w(0)
          .child(div().id(`${idPrefix}-cancel-${b.id}:${i}`).h(26).px(8).flex().items_center().justify_center()
            .rounded(5).text_size(11).text_color(t.muted).cursor_pointer().hover((s) => s.bg(hoverBg))
            .on_mouse_down("left", stop).on_click((_e, cx) => action.cancel(cx)).child("취소"))
          .child(confirmBtn));
      row.child(preview);
    }
    list.child(pinRow(ctx, i, row));
  }
  if (interactive) list.child(h_flex().justify_end()
    .child(div().id(`${idPrefix}-direct-${b.id}`).h(26).px(8).flex().items_center().rounded(5).text_size(12)
      .text_color(actions[0].busy ? t.dim : t.accent).role("button")
      .when(!actions[0].busy, (e) => e.cursor_pointer().hover((s) => s.bg(hoverBg))
        .on_mouse_down("left", stop).on_click((_e, cx) => actions[0].reply(cx))).child("직접 답변")));
  if (b.defer) list.child(h_flex().gap(8).items_start().px(10).py(6).bg(t.surface).rounded(5).border_l_2().border_color(warnColor)
    .child(chip("미루면", t, warnColor).flex_none())
    .child(label(b.defer.when, t.muted, 12).flex_none())
    .child(grow(text(ctx, b.defer.what, "defer", { size: 12 }))));
  return list;
}

function stateBand(b, ctx) {
  const { t, width } = ctx;
  const { groups, note } = b.band;
  const interactive = Boolean(ctx.onToggleStateFilter && ctx.mode !== "band" && !ctx.overview && !ctx.face && b.rows?.length > 0);
  const activeGroup = interactive && Number.isInteger(ctx.stateFilter) && ctx.stateFilter >= 0 && ctx.stateFilter < groups.length
    ? ctx.stateFilter : null;
  const hoverBg = t.hover ?? t.raised;
  const groupPanel = (group, i) => {
    const color = tone(t, group.tone) ?? t.muted;
    const isActive = activeGroup === i;
    const card = panel(t).p(8).gap(4)
      .when(interactive, (e) => e.id(`${ctx.id}-group-${i}`).role("button").cursor_pointer()
        .tooltip(isActive ? "클릭해 필터 해제" : `클릭해 '${group.label}' 항목만 보기`)
        .when(isActive, (n) => n.border_color(color || t.accent).bg(t.selected))
        .when(!isActive, (n) => n.hover((s) => s.bg(hoverBg)))
        .on_mouse_down("left", (_ev, cx) => cx.stop_propagation())
        .on_click((_ev, cx) => ctx.onToggleStateFilter(ctx.blockId, isActive ? null : i, cx)))
      .when(Boolean(group.tone), (e) => e.child(div().h(2).w_full().rounded(2).bg(color)))
      .child(h_flex().gap(6).items_center().child(label(group.label, color, 12).font_semibold())
        .child(label(String(group.count), color, 18).font_semibold())
        .when(typeof group.unknown === "number", (e) => e.child(label(`남은 확인 ${group.unknown}`, t.muted, 11)))
        .when(isActive, (e) => e.child(div().flex_1()).child(label("선택됨", t.accent, 11).font_semibold())));
    if (!group.items.length) return card;
    const simple = group.items.every((item) => !item.what.length);
    const items = simple ? h_flex().gap(8).flex_wrap().items_start() : v_flex().gap(2);
    return card.child(items.children(group.items.map((item, j) => h_flex().gap(5).flex_wrap().items_start().min_w(0)
      .child(h_flex().gap(2).items_start()
        .child(text(ctx, item.name, `band-${i}-${j}`, { size: 12, weight: item.odd ? 600 : 400 }))
        .when(item.odd, (e) => e.child(label("!", tone(t, "!"), 12).font_semibold().flex_none())))
      .children(item.what.map((value, k) => text(ctx, value, `band-${i}-${j}-${k}`, { size: 11, color: t.muted }))))));
  };
  const band = width < NARROW ? h_flex().gap(4).flex_wrap().items_start().min_w(0)
    .children(groups.map((group, i) => groupPanel(group, i).max_w(width)))
    : tiles(groups, bandColumns(width, groups.length), groupPanel);
  return v_flex().gap(4).child(band).when(Boolean(note), (e) => e.child(label(note, t.muted, 11)));
}

function states(b, ctx) {
  const { t, mode } = ctx;
  const out = stateBand(b, ctx);
  if (mode === "band" || !b.head.length) return out;
  const activeGroup = ctx.onToggleStateFilter && !ctx.overview && !ctx.face &&
    Number.isInteger(ctx.stateFilter) && ctx.stateFilter >= 0 && ctx.stateFilter < b.band.groups.length
    ? ctx.stateFilter : null;
  const rows = numbered(b.rows).filter(({ item }) => activeGroup == null || item.group === activeGroup);
  if (activeGroup != null) {
    const group = b.band.groups[activeGroup];
    out.child(h_flex().items_center().gap(6).px(8).py(4).rounded(5).bg(t.raised)
      .child(label(`필터: ${group.label} (${rows.length}건)`, t.foreground, 11).font_semibold())
      .child(div().flex_1())
      .child(div().id(`${ctx.id}-filter-clear`).px(6).py(2).rounded(4).text_size(11).text_color(t.accent)
        .cursor_pointer().hover((s) => s.bg(t.hover ?? t.selected))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => ctx.onToggleStateFilter(ctx.blockId, null, cx))
        .child("전체 보기 ×")));
  }
  return out.child(table(ctx, b.head.length, b.head, (cell) => rows.map(({ item: r, index: i }) =>
    pinRow(ctx, i, rowPanel(ctx, i).border_b_1().border_color(t.border).bg(t.surface).children(r.cells.map((c, j) => {
      const color = tone(t, c.tone) ?? t.foreground;
      const value = text(ctx, c, `${i}-${j}`, { color, size: 12, weight: b.state_cols[j] ? 600 : 400 });
      return cell(j, c.tone && b.state_cols[j] ? h_flex().child(div().px(5).rounded(4).bg(t.raised).child(value)) : value);
    })))), b.head.map((_, j) => b.state_cols[j] ? 82 : 120)));
}

function todo(b, ctx) {
  const { t, mode } = ctx;
  const compact = mode === "compact";
  return v_flex().gap(4).px(8).py(4).border_l_2().border_color(t.border)
    .child(h_flex().flex_wrap().gap(8).items_center()
      .child(label(`${b.title ?? "남은 일"} ${b.rows.length}건`, t.muted, 12).font_semibold())
      .when(b.open > 0, (e) => e.child(chip(`담당·기한 미정 ${b.open}`, t, tone(t, "?")))))
    .children(b.rows.map((r, i) => {
      const owner = Boolean(r.owner?.t?.trim()), due = Boolean(r.due?.t?.trim());
      const detail = h_flex().flex_wrap().gap(4).items_center()
        .when(owner, (e) => e.child(text(ctx, r.owner, `${i}-owner`, { size: 11, color: t.muted })))
        .when(due, (e) => e.child(text(ctx, r.due, `${i}-due`, { size: 11, color: t.muted })))
        .when(!owner || !due, (e) => e.child(chip("미정", t, tone(t, "?"))));
      return pinRow(ctx, i, rowPanel(ctx, i).gap(4).child(label(`${i + 1}.`, t.dim, 11).w(22).flex_none())
        .child(v_flex().flex_1().min_w(0).child(text(ctx, r.what, `${i}-what`, { size: compact ? 12 : 13 })).child(detail)));
    }));
}

function videoPicture(b, ctx, asset, w, h) {
  const { t } = ctx;
  const { file, duration_ms } = b.video;
  const caption = (graphic) => v_flex().gap(4).child(graphic)
    .when(Boolean(b.alt), (e) => e.child(label(b.alt, t.muted, 11)));
  if (ctx.overview) return asset ? caption(asset) : label(b.alt || "동영상", t.muted, 12);

  const seconds = duration_ms == null ? null : Math.floor(duration_ms / 1000);
  const duration = seconds == null ? null : `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  const active = Boolean(file && ctx.onOpenVideo);
  const title = `동영상 열기 · ${b.alt || file}`;
  const frame = active
    ? Button.new(`${ctx.id}-video-open`).p(0).cursor_pointer().tooltip(title).accessibility_label(title)
      .on_click((_e, cx) => { cx.stop_propagation(); ctx.onOpenVideo(file, cx); })
    : div();
  const surface = frame.relative().w(w).h(asset ? h : 68).flex_none().overflow_hidden().rounded(6).bg(t.surface)
    .child(asset ?? v_flex().w_full().min_w(0).px(8).py(4).gap(2).justify_end().h_full()
      .child(label(file ? "미리보기 없음" : "동영상 파일 없음", t.foreground, 12))
      .when(Boolean(file), (e) => e.child(label(file, t.muted, 11).whitespace_nowrap().truncate())));
  if (active || duration) surface.child(h_flex().absolute().top(4).right(4).gap(4).px(4).rounded(4)
    .bg(t.raised).border_1().border_color(t.border)
    .when(active, (e) => e.child(label("▶", t.foreground, 10)))
    .when(Boolean(duration), (e) => e.child(label(duration, t.foreground, 11))));
  return caption(surface);
}

function picture(b, ctx) {
  const { t, width } = ctx;
  if (ctx.face) return label(b.alt, t.muted, 12);
  const path = picturePath(b, ctx.overview);
  const w = Math.min(width, b.w || width);
  const h = b.w > 0 && b.h > 0 ? w * b.h / b.w : w * 0.56;
  const asset = path ? image(path).w(w).h(h).flex_none() : null;
  if (b.kind === "image" && b.video) return videoPicture(b, ctx, asset, w, h);
  if (asset) {
    // pelers paints dark connectors over transparency, so keep the diagram's
    // own light paper even when the Herdr surface around it is dark.
    const graphic = b.kind === "figure" && b.lang === "mermaid"
      ? div().w(w).h(h).bg("#fafafa").rounded(4).overflow_hidden().child(asset) : asset;
    return v_flex().gap(4).child(graphic)
      .when(Boolean(b.alt), (e) => e.child(label(b.alt, t.muted, 11)));
  }
  if (b.kind === "figure" && b.code != null) return v_flex().gap(4)
    .child(label([b.lang, b.alt].filter(Boolean).join(" · "), t.muted, 12))
    .child(div().w_full().overflow_x_scrollbar().rounded(6).bg(t.surface).p(8)
      .child(div().font_family("monospace").text_size(12).text_color(t.foreground).whitespace_nowrap().child(b.code)))
    .when(Boolean(b.note || b.src), (e) => e.child(label(b.note || "이미지 파일 없음", tone(t, "?"), 11)));
  return div().w_full().p(12).rounded(6).bg(t.surface)
    .child(label(b.alt ? `이미지 없음 · ${b.alt}` : "이미지 없음", t.muted, 12));
}

const renderers = { stats, trace, compare, decision, states, todo, image: picture, figure: picture,
  table: (b, ctx) => renderRichTable(b, ctx, { div, h_flex, v_flex, label, chip, tone, text, identify, rowPanel, pinRow }),
  form: (b, ctx) => renderFormBlock(b, ctx, { div, h_flex, v_flex, label, chip, tone, text, identify }),
  prose(b, ctx) {
    const { id, t, face, overview, onSelection, pinHighlights, onOpenLink, proseSize, proseColor } = ctx;
    if (face) return label(b.md, t.foreground, 12);
    const view = markdown(b.md, b.marks, `${id}-md`, t, {
      size: proseSize ?? 14, color: proseColor ?? t.foreground, selectable: !overview,
      onOpenLink: face ? null : onOpenLink,
    });
    if (!overview) {
      if (onSelection) view.on_selection_change((selection, cx) => onSelection(b, selection, cx));
      for (const item of pinHighlights?.(b.id) ?? []) {
        const fill = item.kind === "highlight" ? highlightFill(t.ansi3, t.selected) : t.selected;
        view.highlight_range(item.start, item.end, fill);
      }
    }
    return ruler(ctx, identify(inset(view).max_w(PROSE_MAX), ctx, `${id}-prose`));
  } };

// A four-line verdict still leaves space for one complete data row. Use the
// first already-selected wire row and omit chart chrome and secondary lines.
export function renderFaceRow(block, t, width) {
  const clip = (value, color = t.foreground) => label(value, color, 11).line_height("14px").truncate();
  const data = block.rows?.[0];
  const single = (value, color = t.foreground) => clip(value, color).w_full().flex_none();
  const pair = (name, detail, color = t.foreground) => h_flex().gap(4).min_w(0).items_center().w_full()
    .child(clip(name, color).flex_1()).when(Boolean(detail), (e) => e.child(clip(detail, t.muted).max_w("54%").flex_none()));
  switch (block.kind) {
    case "stats": {
      if (!data) return div();
      const size = 11, gap = 5, padding = 4;
      const first = faceStatsStart(data.series, width - 2 * padding, { size, gap, packed: true });
      return v_flex().w_full().px(padding).py(1).rounded(4).bg(t.raised)
        .child(single(data.label.t, t.muted)).child(h_flex().gap(gap).min_w(0).overflow_hidden()
          .children(data.series.slice(first).map(({ v, m }) => statsValue(v, tone(t, m) ?? t.foreground, size, true).line_height("14px"))));
    }
    case "states": {
      const { groups } = block.band;
      return groups.length ? h_flex().gap(8).w_full().overflow_hidden().children(groups.map(({ label, count, tone: mark }) =>
        clip(`${label} ${count}`, tone(t, mark) ?? t.foreground).flex_none())) : single(data?.cells[0]?.t);
    }
    case "trace": return pair(data?.text.t, data?.datum?.t, data?.bad ? tone(t, "!") : t.foreground);
    case "compare": return pair(data?.name.t, data?.cells[0]?.t, data?.pick ? t.accent : t.foreground);
    case "decision": {
      const option = block.opts[0];
      return pair(option?.name.t, option?.pick ? "권고" : null, option?.pick ? t.accent : t.foreground);
    }
    case "todo": return pair(data?.what.t, data?.owner?.t || "담당 미정");
    case "form": return pair(block.fields?.[0]?.label?.t || "투표·응답", `항목 ${block.fields?.length ?? 0}개`, t.accent);
    case "table": return single(block.title || `표 · ${block.rows?.length ?? 0}행`, t.muted);
    case "figure": case "image": return single(block.alt, t.muted);
    default: return single(block.md, t.muted);
  }
}

export function renderBlock(block, options) {
  const ctx = { ...options, blockId: block.id, id: options.face ? null : `${options.prefix}-block-${block.id}` };
  const render = renderers[block.kind];
  if (!render) throw new Error(`Unsupported ADE block: ${block.kind}`);
  const view = identify(v_flex(), ctx, ctx.id).w_full().min_w(0).flex_none().gap(4)
    .when(Boolean(block.title && block.kind !== "todo"), (e) => e.child(label(block.title, ctx.t.muted, 12).font_semibold()))
    .child(render(block, ctx));
  return options.decorateBlock && !options.face && !options.overview ? options.decorateBlock(block, view) : view;
}
