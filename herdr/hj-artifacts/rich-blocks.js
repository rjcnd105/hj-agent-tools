// Pure renderers for PMD-inspired structured ADE blocks (no direct host imports):
// - `table` (`::table`): merged `<`/`^` spans with per-cell borders, right-aligned
//   monospace digits (`tnum`), header-columns emphasis, subtotal styling, and verified
//   formula indicators that keep right numeric baselines aligned.
// - `form` (`::form`): immutable-body interactive choice, checkbox, and text-field
//   controls with required-choice validation and explicit opt-in agent delivery.

const stop = (_e, cx) => cx.stop_propagation();

function colWidths(cols, width, gutter, face) {
  const minima = cols.map((c, i) => (c.type === "number" || c.align === "right" ? 84 : i === 0 ? 132 : 104));
  const minSum = minima.reduce((a, b) => a + b, 0);
  if (face && minSum > width && minSum > 0) {
    const scale = width / minSum;
    return { inner: width, widths: minima.map((m) => Math.max(24, m * scale)) };
  }
  const inner = face ? width : Math.max(width, minSum + gutter);
  const extra = cols.length > 0 ? Math.max(0, inner - minSum - gutter) / cols.length : 0;
  return { inner, widths: minima.map((m) => m + extra) };
}

function spanWidth(widths, start, colspan) {
  let total = 0;
  for (let k = 0; k < colspan && start + k < widths.length; k++) total += widths[start + k];
  return total;
}

// Compute per-row cell placement plus whether each cell continues vertically into the next row.
function rowLayout(rows) {
  const cols = rows[0]?.cells?.length ?? 0;
  const activeDown = Array(cols).fill(0);
  return rows.map((row) => {
    const plan = [];
    let c = 0;
    while (c < cols) {
      if (activeDown[c] > 0) {
        activeDown[c]--;
        plan.push({ col: c, colspan: 1, verticalFiller: true, continuesDown: activeDown[c] > 0, cell: row.cells[c] });
        c++;
        continue;
      }
      const cell = row.cells[c];
      if (!cell || cell.covered) {
        c++;
        continue;
      }
      const cs = Math.max(1, cell.colspan ?? 1);
      const rs = Math.max(1, cell.rowspan ?? 1);
      if (rs > 1) {
        for (let k = 0; k < cs && c + k < cols; k++) activeDown[c + k] = rs - 1;
      }
      plan.push({ col: c, colspan: cs, verticalFiller: false, continuesDown: rs > 1, cell });
      c += cs;
    }
    return plan;
  });
}

export function renderRichTable(b, ctx, { div, h_flex, v_flex, label, chip, tone, text, identify, rowPanel, pinRow }) {
  const { t, width, id, face } = ctx;
  const cols = b.cols ?? [];
  if (!cols.length) return div();
  const gutter = ctx.rowGutter ?? 0;
  const { inner, widths } = colWidths(cols, width, gutter, face);
  const headPlans = rowLayout(b.head_rows ?? []);
  const bodyPlans = rowLayout(b.rows ?? []);

  const alignBox = (box, align) => {
    if (align === "right") return box.items_end();
    if (align === "center") return box.items_center();
    return box.items_start();
  };

  const renderCells = (row, plan, rowIdx, isHeader, isLastInSection) => {
    const out = [];
    for (const item of plan) {
      const col = cols[item.col] ?? {};
      const cellW = spanWidth(widths, item.col, item.colspan);
      const isNum = !isHeader && (col.type === "number" || col.align === "right");
      const isRowHead = !isHeader && item.col < (b.header_columns ?? 0);
      const colAlign = col.type === "number" && col.align !== "center" ? "right" : (col.align ?? "left");
      const align = isHeader ? (item.colspan > 1 ? "center" : colAlign) : colAlign;
      const drawBottom = !item.continuesDown && !(isHeader && isLastInSection);
      const box = alignBox(
        v_flex().w(cellW).flex_none().min_w(0).px(8).py(isHeader ? 5 : 6).gap(1)
          .when(drawBottom, (e) => e.border_b_1().border_color(t.border)),
        align
      );
      if (item.verticalFiller) {
        out.push(box);
        continue;
      }
      const val = item.cell.text;
      const weight = isHeader || isRowHead || row.sum ? 600 : 400;
      const color = isHeader ? t.muted : t.foreground;
      const size = isHeader ? 11 : 12;
      const baseNode = isNum && !val?.md && !val?.marks?.length && !val?.tag
        ? label(val?.t ?? "", tone(t, val?.m) ?? color, size).font_weight(weight).font_family("monospace")
        : text(ctx, val, `${isHeader ? "h" : "r"}${rowIdx}-${item.col}`, { size, weight, color });
      const node = isNum && val?.md ? div().font_family("monospace").child(baseNode) : baseNode;
      if (item.cell.formula && !face) {
        box.tooltip(`검증된 수식: = ${item.cell.formula}${col.unit ? ` (${col.unit})` : ""}`);
      }
      if (isHeader && col.unit && item.colspan === 1 && rowIdx === (b.head_rows?.length ?? 1) - 1) {
        box.child(h_flex().gap(4).items_center().child(node).child(label(col.unit, t.dim, 10)));
      } else if (item.cell.formula && !face) {
        // Place the check indicator on the LEFT of right-aligned numbers so the right digit edge stays aligned.
        box.child(h_flex().gap(4).items_center()
          .when(align === "right", (e) => e.justify_end().child(label("✓", tone(t, "+"), 10).flex_none()).child(node))
          .when(align !== "right", (e) => e.child(node).child(label("✓", tone(t, "+"), 10).flex_none())));
      } else {
        box.child(node);
      }
      out.push(box);
    }
    return out;
  };

  const headCount = (b.head_rows ?? []).length;
  const headBlock = v_flex().w(inner).bg(t.raised).border_b_1().border_color(t.border)
    .children((b.head_rows ?? []).map((row, r) => h_flex().w(inner).items_stretch()
      .when(gutter > 0, (e) => e.child(div().w(gutter).flex_none()))
      .children(renderCells(row, headPlans[r] ?? [], r, true, r === headCount - 1))));

  const bodyCount = (b.rows ?? []).length;
  const bodyRows = (b.rows ?? []).map((row, r) => {
    const isSum = Boolean(row.sum);
    const el = rowPanel(ctx, r).items_stretch()
      .bg(isSum ? t.raised : t.surface)
      .when(isSum, (e) => e.border_t_1().border_color(t.accent))
      .children(renderCells(row, bodyPlans[r] ?? [], r, false, r === bodyCount - 1));
    return pinRow(ctx, r, el);
  });

  const outer = identify(div(), ctx, `${id}-table-scroll`).w_full().rounded(6).border_1().border_color(t.border)
    .overflow_hidden();
  const scroll = (face ? outer : outer.overflow_x_scrollbar())
    .child(v_flex().flex_none().w(inner).child(headBlock).children(bodyRows));

  const wrap = v_flex().w_full().min_w(0).gap(4);
  if (!face && b.verified_formulas > 0) {
    wrap.child(h_flex().items_center().gap(6)
      .child(chip(`✓ 수식 ${b.verified_formulas}건 검증됨`, t, tone(t, "+")).font_semibold())
      .child(label("수식 셀에 마우스를 올리면 계산식을 볼 수 있습니다", t.dim, 11)));
  }
  wrap.child(scroll);
  if (b.caption) {
    wrap.child(text(ctx, b.caption, "caption", { size: 11, color: t.muted }));
  }
  return wrap;
}

export function renderFormBlock(b, ctx, { div, h_flex, v_flex, label, chip, tone, text, identify }) {
  const { t, id, face, form } = ctx;
  const fields = b.fields ?? [];
  if (face) {
    const first = fields[0];
    return label(first ? `투표·응답 · ${first.label?.t ?? first.name}` : "응답 폼", t.accent, 11).truncate();
  }
  const answers = form?.answers ?? {};
  const busy = Boolean(form?.busy);
  const submitted = Boolean(form?.submitted);
  const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.background ?? t.surface;
  const surfaceBg = t.background ?? t.surface, hoverBg = t.hover ?? t.raised;

  const isAnswered = (f) => {
    const v = answers[f.name];
    return Array.isArray(v) ? v.length > 0 : Boolean(v && String(v).trim());
  };
  const requiredFields = fields.filter((f) => f.kind === "choice");
  const requiredDone = requiredFields.filter(isAnswered).length;
  const answeredCount = fields.filter(isAnswered).length;
  const canSubmit = !busy && (requiredFields.length > 0 ? requiredDone === requiredFields.length : answeredCount > 0);

  const card = identify(v_flex(), ctx, `${id}-form`).w_full().min_w(0).p(12).gap(12)
    .rounded(8).bg(t.surface).border_1().border_color(submitted ? tone(t, "+") : t.border);

  const badgeText = submitted
    ? "응답 저장 완료 ✓"
    : requiredFields.length > 0
      ? `필수 선택 ${requiredDone}/${requiredFields.length}`
      : `응답 ${answeredCount}/${fields.length}`;

  card.child(h_flex().items_center().gap(8).min_w(0)
    .child(chip(badgeText, t, submitted ? tone(t, "+") : t.accent).font_semibold().flex_none())
    .child(label("선택 항목은 즉시 저장 · 텍스트 입력은 제출 시 저장 (본문 변경 없음)", t.dim, 11).flex_1().truncate()));

  for (const field of fields) {
    const val = answers[field.name];
    const group = v_flex().id(`${id}-field-${field.name}`).min_w(0).gap(6)
      .child(h_flex().gap(6).items_center().min_w(0)
        .child(text(ctx, field.label, `fl-${field.name}`, { size: 13, weight: 600 }))
        .when(field.kind === "choice", (e) => e.child(label("필수", t.accent, 10).font_semibold().flex_none()))
        .when(field.kind === "check" && field.options.length > 0, (e) => e.child(label("복수 선택", t.dim, 11).flex_none()))
        .when(field.kind === "field", (e) => e.child(label("선택", t.dim, 11).flex_none())));

    if (field.kind === "choice") {
      const opts = v_flex().gap(5).min_w(0);
      for (const [oi, opt] of field.options.entries()) {
        const picked = val === opt.value;
        const radio = div().size(15).mt(2).rounded_full().flex_none().flex().items_center().justify_center()
          .border_1().border_color(picked ? t.accent : t.muted)
          .when(picked, (e) => e.bg(solidBg).child(div().size(6).rounded_full().bg(solidFg)));
        // Reserve fixed right slot width so selecting an option never reflows text lines.
        const optCard = h_flex().id(`${id}-choice-${field.name}-${oi}`).min_w(0).gap(8).items_start()
          .px(10).py(8).rounded(6).border_1()
          .border_color(picked ? t.accent : t.border)
          .bg(picked ? t.selected : surfaceBg)
          .when(Boolean(form?.onChoose && !busy), (e) => e.cursor_pointer().hover((s) => s.bg(picked ? t.selected : hoverBg))
            .on_mouse_down("left", stop)
            .on_click((_e, cx) => form.onChoose(field.name, opt.value, cx)))
          .child(radio)
          .child(v_flex().flex_1().min_w(0).gap(2)
            .child(label(opt.label, t.foreground, 12).font_semibold())
            .when(Boolean(opt.desc), (e) => e.child(label(opt.desc, t.muted, 11))))
          .child(div().w(40).flex_none().flex().justify_end()
            .when(picked, (e) => e.child(label("선택됨", t.accent, 11).font_semibold())));
        opts.child(optCard);
      }
      group.child(opts);
    } else if (field.kind === "check") {
      if (!field.options.length) {
        const ticked = val === "yes";
        group.child(h_flex().id(`${id}-check-${field.name}`).gap(8).items_center().px(10).py(7).rounded(6)
          .border_1().border_color(ticked ? t.accent : t.border).bg(ticked ? t.selected : surfaceBg)
          .when(Boolean(form?.onToggleBool && !busy), (e) => e.cursor_pointer().hover((s) => s.bg(hoverBg))
            .on_mouse_down("left", stop)
            .on_click((_e, cx) => form.onToggleBool(field.name, ticked ? "no" : "yes", cx)))
          .child(label(ticked ? "☑" : "☐", ticked ? t.accent : t.muted, 14).flex_none())
          .child(label(ticked ? "동의함 / 확인됨" : "클릭해 체크", t.foreground, 12)));
      } else {
        const pickedSet = new Set(Array.isArray(val) ? val : []);
        const grid = h_flex().flex_wrap().gap(6).min_w(0);
        for (const [oi, opt] of field.options.entries()) {
          const ticked = pickedSet.has(opt.value);
          grid.child(h_flex().id(`${id}-check-${field.name}-${oi}`).gap(6).items_center()
            .px(9).py(6).rounded(6).border_1()
            .border_color(ticked ? t.accent : t.border)
            .bg(ticked ? t.selected : surfaceBg)
            .when(Boolean(form?.onToggleMulti && !busy), (e) => e.cursor_pointer().hover((s) => s.bg(ticked ? t.selected : hoverBg))
              .on_mouse_down("left", stop)
              .on_click((_e, cx) => form.onToggleMulti(field.name, opt.value, cx)))
            .child(label(ticked ? "☑" : "☐", ticked ? t.accent : t.muted, 13).flex_none())
            .child(v_flex().min_w(0).gap(1)
              .child(label(opt.label, t.foreground, 12).font_medium())
              .when(Boolean(opt.desc), (e) => e.child(label(opt.desc, t.muted, 11)))));
        }
        group.child(grid);
      }
    } else if (field.kind === "field") {
      const inputState = !ctx.overview ? form?.textInput?.(field.name, field.placeholder ?? "내용을 입력해 주세요") : null;
      if (inputState && form?.Textarea) {
        group.child(div().w_full().min_w(0).on_mouse_down("left", () => form.onFocusText?.(field.name))
          .child(form.Textarea.new(inputState).w_full().min_w(0).text_size(12).px(8).py(6).rounded(6)
            .border_1().border_color(t.input ?? t.border).bg(surfaceBg).text_color(t.foreground)));
      } else {
        group.child(div().w_full().px(8).py(6).rounded(6).border_1().border_color(t.border).bg(surfaceBg)
          .child(label(val || field.placeholder || "입력 없음", val ? t.foreground : t.dim, 12)));
      }
    }
    card.child(group);
  }

  if (form?.onSubmit) {
    const defaultHint = requiredFields.length > 0 && requiredDone < requiredFields.length
      ? `필수 선택 ${requiredFields.length - requiredDone}개 남음`
      : submitted
        ? "응답이 로컬에 저장됐습니다. 수정 후 다시 제출할 수 있습니다."
        : "로컬에만 저장됩니다. 에이전트 전달은 제출 후 따로 선택할 수 있습니다.";
    const footer = h_flex().pt(6).gap(8).items_center().border_t_1().border_color(t.border)
      .child(label(form.notice || defaultHint,
        form.error ? t.blocked : submitted ? tone(t, "+") : t.dim, 11).flex_1().min_w(0))
      .when(Boolean(submitted && form.canDeliver && form.onDeliver), (e) => e.child(
        div().id(`${id}-deliver`).h(28).px(10).flex_none().flex().items_center().justify_center()
          .rounded(6).text_size(11).font_medium().border_1().border_color(t.border).bg(surfaceBg).text_color(t.foreground)
          .cursor_pointer().hover((s) => s.bg(hoverBg))
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => form.onDeliver(b, cx))
          .child("에이전트에게 전달")))
      .child(div().id(`${id}-submit`).h(28).px(12).flex_none().flex().items_center().justify_center()
        .rounded(6).text_size(12).font_semibold()
        .bg(canSubmit ? solidBg : t.raised)
        .text_color(canSubmit ? solidFg : t.dim)
        .when(canSubmit, (e) => e.cursor_pointer()
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => form.onSubmit(b, cx)))
        .child(busy ? "저장 중…" : (b.submit || "응답 저장")));
    card.child(footer);
  }
  return card;
}
