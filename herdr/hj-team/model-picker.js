// Shared harness/model/effort picker and discrete stepped effort slider for hj-team Launch dialogs.
// Used by both Preset Launch (per-role popover) and Solo Right-Click Launch (inline card + role popover).
import { div } from "gpui-kit";
import { h_flex, v_flex, Button } from "gpui-base";
import { settings } from "herdr";
import { clampEffort } from "./model-pool.js";

export const STEP_TRACK_INSET = 7;
const uiZoom = () => Number(settings?.()?.zoom) || 1;

export function splitCatalogModelLabel(def) {
  const raw = String(def?.id ?? "");
  if (def?.harness === "pi") {
    const slash = raw.indexOf("/");
    if (slash > 0 && slash < raw.length - 1) return { name: raw.slice(slash + 1), provider: raw.slice(0, slash) };
  }
  return { name: raw, provider: null };
}

/**
 * Map a pointer x coordinate inside a stepped slider track to its nearest discrete step index.
 * Track stops sit at centers `inset + i * (width - 2 * inset) / (count - 1)`, so snapping matches
 * the rendered rail geometry at every width.
 */
export function stepIndexFromPointer(localX, width, count, inset = STEP_TRACK_INSET) {
  if (!Number.isInteger(count) || count <= 0) return null;
  if (count === 1) return 0;
  if (!Number.isFinite(localX) || !Number.isFinite(width) || width <= 0) return null;
  const pad = Math.min(Math.max(0, inset), Math.max(0, (width - 1) / 2));
  const usable = Math.max(1, width - pad * 2);
  const ratio = Math.max(0, Math.min(1, (localX - pad) / usable));
  return Math.round(ratio * (count - 1));
}

export function stepEffortFromPointer(localX, width, efforts, inset = STEP_TRACK_INSET) {
  const list = Array.isArray(efforts) ? efforts : [];
  if (!list.length) return null;
  const index = stepIndexFromPointer(localX, width, list.length, inset);
  if (index === null || !list[index]) return null;
  return { index, effort: list[index] };
}

export function resolveEffortStepState(efforts, currentEffort) {
  const list = Array.isArray(efforts) ? efforts.filter(Boolean) : [];
  if (!list.length) return { list, activeEffort: null, activeIndex: -1 };
  const activeEffort = clampEffort(currentEffort ?? "high", list);
  const activeIndex = Math.max(0, list.indexOf(activeEffort));
  return { list, activeEffort, activeIndex };
}

/**
 * Discrete stepped effort slider: clicks and drags snap directly to exact step stops with visible
 * step dots along the rail and clickable step buttons underneath.
 */
export function renderSteppedEffortSlider({
  t,
  sliderId,
  thumbId,
  effortButtonId,
  label = "Effort",
  efforts = [],
  activeEffort = null,
  disabled = false,
  isDragging = () => false,
  onDragStart = () => {},
  onDragEnd = () => {},
  onSelectEffort = () => {},
  caption,
}) {
  const { list, activeEffort: clamped, activeIndex } = resolveEffortStepState(efforts, activeEffort);
  const pickFromEvent = (e, cx) => {
    const hit = stepEffortFromPointer(e?.local_position?.x, e?.bounds?.width, list, STEP_TRACK_INSET * uiZoom());
    if (hit) onSelectEffort(hit.effort, cx);
  };
  const railChildren = [];
  for (let i = 0; i < list.length; i++) {
    const isActive = i === activeIndex;
    const isPassed = i < activeIndex;
    const leftFilled = i <= activeIndex;
    const rightFilled = i < activeIndex;
    const dot = isActive
      ? div().id(thumbId).size(14).rounded(7).bg(t.solid).border_2().border_color(t.popover).shadow_sm()
      : isPassed
        ? div().id(`${sliderId}-step-${i}`).size(7).rounded(4).bg(t.solid).border_1().border_color(t.popover)
        : div().id(`${sliderId}-step-${i}`).size(7).rounded(4).bg(t.background).border_1().border_color(t.muted);
    railChildren.push(
      h_flex().flex_none().w(STEP_TRACK_INSET * 2).h(14).relative().items_center()
        .child(i > 0 ? div().flex_1().h(4).bg(leftFilled ? t.solid : t.border) : div().flex_1().h(4))
        .child(i < list.length - 1 ? div().flex_1().h(4).bg(rightFilled ? t.solid : t.border) : div().flex_1().h(4))
        .child(div().absolute().inset_0().flex().items_center().justify_center().child(dot)),
    );
    if (i < list.length - 1) {
      railChildren.push(div().flex_1().h(4).bg(rightFilled ? t.solid : t.border));
    }
  }
  return v_flex().gap(4)
    .child(h_flex().gap(6).items_center()
      .child(caption(t, label))
      .child(div().flex_1())
      .when(Boolean(clamped), el => el.child(div().flex_none().px(6).py(1).rounded(4).bg(t.selected)
        .text_size(10.5).font_semibold().text_color(t.foreground).child(clamped))))
    .when(list.length >= 2, el => el
      .child(h_flex().id(sliderId).w_full().h(24).items_center()
        .when(!disabled, track => track.cursor_pointer()
          .on_mouse_down("left", (e, cx) => {
            cx.stop_propagation();
            onDragStart(cx);
            pickFromEvent(e, cx);
          })
          .on_window_mouse_move((e, cx) => {
            if (!isDragging()) return;
            if (e?.pressed_button !== "left") {
              onDragEnd(cx);
              return;
            }
            pickFromEvent(e, cx);
          })
          .on_window_mouse_up("left", (_e, cx) => {
            if (isDragging()) onDragEnd(cx);
          }))
        .children(railChildren))
      .child(h_flex().w_full().justify_between().items_center().gap(2)
        .children(list.map(eff => {
          const on = eff === clamped;
          return Button.new(effortButtonId(eff)).flex().flex_none().h(18).px(4).items_center().rounded(4)
            .text_size(10).text_color(on ? t.foreground : t.dim).when(on, b => b.font_semibold().bg(t.selected))
            .disabled(Boolean(disabled))
            .when(!disabled, b => b.cursor_pointer().hover(s => s.text_color(t.foreground).bg(t.hover))
              .on_click((_e, cx) => onSelectEffort(eff, cx)))
            .child(eff);
        }))))
    .when(list.length === 1, el => el.child(div().text_size(10.5).text_color(t.dim).child(`${list[0]} 고정`)));
}

/**
 * Shared Harness Tabs + Model List + Discrete Stepped Effort Slider picker.
 * Renders identically for Preset Launch per-role popovers and Solo Right-Click Launch.
 */
export function renderModelEffortPicker({
  t,
  harnesses = [],
  activeHarnessId = null,
  selectedKey = null,
  activeDef = null,
  activeEffort = null,
  enforceReadOnly = false,
  disabled = false,
  listId,
  listMaxHeight = 168,
  rowBg = t.popover,
  tabId,
  modelId,
  sliderId,
  thumbId,
  effortButtonId,
  isDragging = () => false,
  onDragStart = () => {},
  onDragEnd = () => {},
  onSelectHarness = () => {},
  onSelectModel = () => {},
  onSelectEffort = () => {},
  harnessIcon,
  caption,
}) {
  const activeHarness = harnesses.find(h => h.id === activeHarnessId)
    ?? harnesses.find(h => h.id === activeDef?.harness)
    ?? harnesses[0];
  const efforts = activeDef?.efforts ?? [];
  const activeLabel = activeDef ? splitCatalogModelLabel(activeDef).name : null;
  return v_flex().min_w(0).gap(8)
    .child(h_flex().gap(2).p(2).rounded(7).bg(t.chrome).border_1().border_color(t.border)
      .children(harnesses.map(h => {
        const on = h.id === activeHarness?.id;
        const allRoBlocked = enforceReadOnly && h.models.every(m => !m.readOnlyArgs?.length);
        return Button.new(tabId(h)).flex().flex_1().min_w(0).h(24).px(6).gap(4).items_center().justify_center().rounded(5)
          .bg(on ? t.selected : t.chrome).text_size(11).text_color(on ? t.foreground : allRoBlocked ? t.dim : t.muted)
          .when(on, b => b.font_semibold()).disabled(Boolean(disabled))
          .when(!disabled, b => b.cursor_pointer().hover(s => s.bg(on ? t.selected : t.hover).text_color(t.foreground))
            .on_click((_e, cx) => onSelectHarness(h, cx)))
          .when(Boolean(h.icon), b => b.child(harnessIcon(h.icon, 11, on ? t.foreground : t.dim)))
          .child(div().min_w(0).truncate().child(h.id === "agy" ? "agy" : h.label));
      })))
    .child(v_flex().id(listId).max_h(listMaxHeight).overflow_y_scrollbar().gap(2)
      .children((activeHarness?.models ?? []).map(m => {
        const roBlocked = enforceReadOnly && !m.readOnlyArgs?.length;
        const selected = m.key === selectedKey;
        const lbl = splitCatalogModelLabel(m);
        return Button.new(modelId(activeHarness, m)).flex().flex_none().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
          .bg(selected ? t.selected : rowBg).text_size(11.5).text_color(roBlocked ? t.dim : t.foreground)
          .when(selected, b => b.font_semibold()).when(roBlocked, b => b.opacity(0.55)).disabled(Boolean(disabled || roBlocked))
          .when(!disabled && !roBlocked, b => b.cursor_pointer().hover(s => s.bg(selected ? t.selected : t.hover))
            .on_click((_e, cx) => onSelectModel(m, cx)))
          .when(Boolean(activeHarness?.icon), b => b.child(harnessIcon(activeHarness.icon, 11, roBlocked ? t.dim : t.foreground)))
          .child(div().flex_1().min_w(0).truncate().child(lbl.name))
          .when(Boolean(lbl.provider), b => b.child(div().flex_none().text_size(10).text_color(t.dim).child(lbl.provider)))
          .when(roBlocked, b => b.child(div().flex_none().text_size(10).text_color(t.dim).child("RO 불가")))
          .when(!roBlocked && selected, b => b.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓")));
      })))
    .child(div().h(1).w_full().bg(t.border))
    .when(Boolean(activeDef), box => box.child(renderSteppedEffortSlider({
      t,
      sliderId,
      thumbId,
      effortButtonId,
      label: activeLabel ? `Effort · ${activeLabel}` : "Effort",
      efforts,
      activeEffort,
      disabled,
      isDragging,
      onDragStart,
      onDragEnd,
      onSelectEffort,
      caption,
    })))
    .when(!activeDef, box => box.child(div().text_size(10.5).text_color(t.dim).child("모델을 선택하면 effort를 조절할 수 있습니다.")));
}
