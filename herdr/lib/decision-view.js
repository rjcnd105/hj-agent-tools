import { div } from "gpui-kit";
import { Button, h_flex, v_flex } from "gpui-base";
import { terminals, theme } from "herdr";
import { deliveryActionState } from "./agent-delivery.js";

const label = (card, id) => card.options.find(option => option.id === id)?.label ?? id;
const stop = (_event, cx) => cx.stop_propagation();

// No draft state lives in the renderer: keyboard and pointer changes go to
// the same preview, and only the explicit confirmation writes an answer.
export function renderDecisionCard(card, opts = {}) {
  const { mode, prefix = card.key, busy, selected, onSelect, onConfirm, onReply,
    onDismiss, onSnooze, onReport, onTerminal, onRetry, onUrl, onArtifact } = opts;
  const t = theme(), small = mode === "compact", size = small ? 11 : 13;
  const open = card.state === "open", form = card.kind === "form";
  const { answer, source, recommend } = card;
  const editable = !card.missing && !form && (open || Boolean(answer?.delivery_id));
  const line = (text, color = t.muted, bold = false) => div().min_w(0).w_full().whitespace_normal()
    .text_color(color).text_size(size).line_height(`${size + 5}px`).when(bold, el => el.font_semibold()).child(text);
  const control = (id, body, callback, active = false) => Button.new(`${prefix}-${id}`)
    .flex().items_center().min_w(0).rounded(5).px(small ? 6 : 10).py(small ? 4 : 7)
    .border_1().border_color(active ? t.ansi4 : t.border).bg(active ? t.selected : t.chrome)
    .text_size(size).text_color(busy || !callback ? t.dim : active ? t.ansi4 : t.foreground)
    .disabled(Boolean(busy || !callback)).on_mouse_down("left", (e, cx) =>
      opts.onPress ? opts.onPress(`${prefix}-${id}`, e, cx) : stop(e, cx))
    .when(Boolean(callback && !busy), el => el.cursor_pointer().hover(s => s.bg(t.hover))
      .on_click((event, cx) => { stop(event, cx); callback(cx); })).child(body);
  const root = v_flex().id(`${prefix}-card`).min_w(0).flex_none().gap(small ? 5 : 10)
    .when(small, el => el.p(8).bg(t.background).border_1().border_color(t.border).rounded(7));
  const provenance = [card.report?.title, source.from, source.run, source.slice,
    Number.isInteger(card.importance) && `중요도 ${card.importance}/10`].filter(Boolean).join(" · ");
  if (provenance) root.child(line(provenance));
  root.child(line(card.question, t.foreground, true));
  if (card.context) root.child(line(card.context));
  if (open && card.while_pending === "proceed") {
    root.child(line(card.proceed_with ? `${label(card, card.proceed_with)} 안으로 진행 중` : "답변을 기다리는 동안 진행 중", t.ansi4));
  }
  if (recommend) root.child(line(`추천: ${[label(card, recommend.id), recommend.why].filter(Boolean).join(" · ")}`, t.ansi2));
  if (open && card.defer) root.child(line(`보류 시: ${[card.defer.when, card.defer.what].filter(Boolean).join(" · ")}`, t.ansi3));
  if (answer) {
    const result = card.state === "dismissed" ? "제외됨" : [label(card, answer.choice), answer.text].filter(Boolean).join(" · ");
    root.child(line(result ? `처리 결과: ${result}` : form ? "제출함" : "해결됨", t.foreground, true));
  }
  for (const [index, option] of card.options.entries()) {
    const chosen = answer?.choice === option.id, preview = selected === option.id;
    const content = v_flex().w_full().min_w(0).gap(3)
      .child(line(`${index + 1}. ${option.label}${chosen ? " · 선택함" : ""}`, t.foreground, true));
    if (option.summary) content.child(line(option.summary));
    if (!small || preview || chosen) {
      for (const [key, title, color] of [
        ["gain", "좋아짐", t.ansi2], ["cost", "비용·위험", t.ansi3],
        ["next", "선택 후", t.accent], ["revert", "되돌림", t.muted],
      ]) {
        if (!option[key]) continue;
        content.child(h_flex().w_full().min_w(0).gap(small ? 5 : 8).items_start()
          .child(div().flex_none().w(58).px(5).py(1).rounded(4).bg(t.raised)
            .text_size(11).line_height("16px").font_semibold().text_color(color).child(title))
          .child(div().flex_1().min_w(0).whitespace_normal().text_size(small ? 11 : 12)
            .line_height(small ? "16px" : "18px").text_color(t.foreground).child(option[key])));
      }
    }
    root.child(control(`option-${option.id}`, content, editable && onSelect && (cx => onSelect(option.id, cx)), preview).w_full());
  }
  const actions = h_flex().min_w(0).items_center().gap(5).flex_wrap();
  const action = (id, title, fn, primary = false) => {
    if (!fn) return;
    const trigger = control(id, title, cx => fn(card, cx), primary);
    actions.child(opts.decorate ? opts.decorate(id, trigger) : trigger);
  };
  if (editable && card.options.length && onConfirm) {
    actions.child(control("choose", open ? "선택 확정" : "변경 확정", selected == null ? null : cx => onConfirm(selected, cx), selected != null));
  } else if (open && card.kind === "action" && onConfirm) {
    action("done", "해결", (_card, cx) => onConfirm(null, cx), true);
  }
  if (editable) action("reply", open ? "직접 답변" : "답변 수정", onReply);
  if (open && !card.missing) action("snooze", "미루기", onSnooze);
  if (open && editable) action("dismiss", "제외", onDismiss);
  if (card.state === "answered" && answer?.delivery) {
    const { pending, reason, retry } = deliveryActionState(card, terminals(), opts.deliveryItem);
    if (pending) root.child(line(reason ? `전달 대기 · ${reason}` : "전달 대기", t.ansi3));
    if (retry === "select") action("retry", "받을 에이전트 선택", onRetry);
    if (retry === "resend") action("resend", "다시 보내기", onRetry);
  }
  if (card.report) action("report", "보고서 열기", onReport, form && open);
  if (card.url) action("url", "링크 열기", onUrl);
  if (card.artifact) action("file", "파일 열기", onArtifact);
  action("explain", "추가 설명", opts.onExplain);
  action("terminal", "터미널에서 대화", onTerminal);
  return root.child(actions);
}
