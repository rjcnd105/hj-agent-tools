import { div } from "gpui-kit";
import { Button, h_flex, v_flex } from "gpui-base";
import { terminals, theme } from "herdr";
import { deliveryActionState } from "./agent-delivery.js";
import { answerSummary } from "./decision-card.js";

const label = (card, id) => card.options.find(option => option.id === id)?.label ?? id;
const stop = (_event, cx) => cx.stop_propagation();

// No draft state lives in the renderer: keyboard and pointer changes go to
// the same preview, and only the explicit confirmation writes an answer.
export function renderDecisionCard(card, opts = {}) {
  const { prefix = card.key, busy, selected, split = false, onSelect, onConfirm, onReply,
    onDismiss, onSnooze, onReport, onTerminal, onRetry, onUrl, onArtifact } = opts;
  const t = theme(), size = split ? 14 : 13;
  const open = card.state === "open", form = card.kind === "form";
  const { answer, source, recommend } = card;
  const editable = !card.missing && !form && (open || Boolean(answer?.delivery_id));
  const line = (text, color = t.muted, bold = false, fontSize = size, leading = fontSize + (split ? 8 : 5)) =>
    div().min_w(0).w_full().whitespace_normal()
      .text_color(color).text_size(fontSize).line_height(`${leading}px`)
      .when(bold, el => el.font_semibold()).child(text);
  const control = (id, body, callback, active = false, chosen = false) => Button.new(`${prefix}-${id}`)
    .flex().items_center().min_w(0).rounded(5).px(10).py(7)
    .border_1().border_color(active ? t.ansi4 : chosen ? t.ansi2 : t.border)
    .bg(active || chosen ? t.selected : split ? t.background : t.chrome)
    .text_size(13).text_color(active ? t.ansi4 : chosen ? t.foreground : busy || !callback ? t.dim : t.foreground)
    .disabled(Boolean(busy || !callback)).on_mouse_down("left", (e, cx) =>
      opts.onPress ? opts.onPress(`${prefix}-${id}`, e, cx) : stop(e, cx))
    .when(Boolean(callback && !busy), el => el.cursor_pointer().hover(s => s.bg(t.hover))
      .on_click((event, cx) => { stop(event, cx); callback(cx); })).child(body);
  const bodyNodes = [];
  const provenance = [card.report?.title, source.from, source.run, source.slice,
    Number.isInteger(card.importance) && `중요도 ${card.importance}/10`].filter(Boolean).join(" · ");
  if (provenance) bodyNodes.push(line(provenance, t.muted, false, split ? 12 : size));
  bodyNodes.push(line(card.question, t.foreground, true, split ? 16 : size));
  if (card.context) bodyNodes.push(line(card.context, split ? t.foreground : t.muted));
  if (open && card.while_pending === "proceed") {
    bodyNodes.push(line(card.proceed_with ? `${label(card, card.proceed_with)} 안으로 진행 중` : "답변을 기다리는 동안 진행 중", t.ansi4, false, 13));
  }
  if (recommend) bodyNodes.push(line(`추천: ${[label(card, recommend.id), recommend.why].filter(Boolean).join(" · ")}`, t.ansi2, false, 13));
  if (open && card.defer) bodyNodes.push(line(`보류 시: ${[card.defer.when, card.defer.what].filter(Boolean).join(" · ")}`, t.ansi3, false, 13));
  const summary = answerSummary(card);
  const answerBanner = summary && (() => {
    const caption = summary.dismissed ? "제외됨"
      : summary.choiceLabel ? "내 선택"
      : summary.note ? "내 답변"
      : form ? "제출함" : "처리 결과";
    const headline = summary.choiceLabel
      ? (summary.choiceNumber ? `${summary.choiceNumber}. ${summary.choiceLabel}` : summary.choiceLabel)
      : summary.note || (summary.dismissed ? "요청함에서 제외됨" : form ? "보고서에 제출됨" : "해결됨");
    const extraNote = summary.choiceLabel && summary.note ? summary.note : null;
    const accent = summary.dismissed ? t.muted : t.ansi2;
    return v_flex().id(`${prefix}-answer`).flex_none().min_w(0).gap(4).px(12).py(10).rounded(6)
      .border_1().border_color(accent).bg(split ? t.background : t.selected)
      .child(div().text_size(11).font_semibold().text_color(accent).child(caption))
      .child(line(headline, t.foreground, true, 13, 19))
      .when(Boolean(extraNote), el => el.child(line(extraNote, t.muted, false, 12, 18)));
  })();
  if (answerBanner && !split) bodyNodes.push(answerBanner);
  const delivery = card.state === "answered" && answer?.delivery
    ? deliveryActionState(card, terminals(), opts.deliveryItem) : null;
  if (delivery?.pending) bodyNodes.push(line(delivery.reason ? `전달 대기 · ${delivery.reason}` : "전달 대기", t.ansi3, false, 13));
  const optionNodes = card.options.map((option, index) => {
    const chosen = answer?.choice === option.id, preview = selected === option.id;
    const recommended = open && recommend?.id === option.id;
    const titleColor = preview ? t.ansi4 : chosen || (!busy && editable) ? t.foreground : t.dim;
    const header = h_flex().w_full().min_w(0).items_center().gap(6)
      .child(div().flex_1().min_w(0).whitespace_normal().text_size(13).line_height("18px")
        .font_semibold().text_color(titleColor).child(`${index + 1}. ${option.label}`))
      .when(chosen, el => el.child(div().id(`${prefix}-chosen-${option.id}`).flex_none().px(6).py(1).rounded(4).bg(t.raised)
        .text_size(11).line_height("15px").font_semibold().text_color(t.ansi2).child("선택함")))
      .when(recommended && !chosen, el => el.child(div().flex_none().px(6).py(1).rounded(4).bg(t.raised)
        .text_size(11).line_height("15px").font_semibold().text_color(t.ansi4).child("추천")));
    const content = v_flex().w_full().min_w(0).gap(3).child(header);
    if (option.summary) content.child(line(option.summary, t.muted, false, 13, 18));
    for (const [key, title, color] of [
      ["gain", "좋아짐", t.ansi2], ["cost", "비용·위험", t.ansi3],
      ["next", "선택 후", t.accent], ["revert", "되돌림", t.muted],
    ]) {
      if (!option[key]) continue;
      content.child(h_flex().w_full().min_w(0).gap(8).items_start()
        .child(div().flex_none().w(58).px(5).py(1).rounded(4).bg(t.raised)
          .text_size(11).line_height("16px").font_semibold().text_color(color).child(title))
        .child(div().flex_1().min_w(0).whitespace_normal().text_size(12)
          .line_height("18px").text_color(t.foreground).child(option[key])));
    }
    return control(`option-${option.id}`, content, editable && onSelect && (cx => onSelect(option.id, cx)), preview, chosen).w_full();
  });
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
  if (delivery?.retry === "select") action("retry", "받을 에이전트 선택", onRetry);
  if (delivery?.retry === "resend") action("resend", "다시 보내기", onRetry);
  if (card.report) action("report", "보고서 열기", onReport, form && open);
  if (card.url) action("url", "링크 열기", onUrl);
  if (card.artifact) action("file", "파일 열기", onArtifact);
  action("explain", "추가 설명", opts.onExplain);
  actions.child(control("jump", "바로가기", opts.onJump)
    .tooltip(opts.onJump ? "메시지를 보내지 않고 에이전트 채팅으로 이동" : "질문한 에이전트가 연결되어 있지 않습니다"));
  action("terminal", "터미널에서 대화", onTerminal);
  if (!split) {
    return v_flex().id(`${prefix}-card`).min_w(0).flex_none().gap(10)
      .children(bodyNodes).children(optionNodes).child(actions);
  }
  const bodyPane = v_flex().id(`${prefix}-body`).flex_1().h_full().min_w(0).min_h(0)
    .overflow_y_scrollbar().p(24).gap(14).children(bodyNodes);
  const optionsPane = v_flex().id(`${prefix}-options`).flex_1().min_w(0).min_h(0)
    .overflow_y_scrollbar().p(14).gap(8)
    .children(optionNodes)
    .when(!optionNodes.length, el => el.child(line(
      form ? "보고서에서 폼을 작성해 제출하세요." : "선택지 없이 아래 버튼으로 바로 처리할 수 있습니다.",
      t.muted, false, 13, 19)));
  const choicesHeader = h_flex().flex_none().px(16).py(11).gap(8).items_center()
    .border_b(1).border_color(t.border)
    .child(div().text_size(12).font_semibold().text_color(t.foreground)
      .child(optionNodes.length ? `선택지 ${optionNodes.length}` : form ? "폼 응답" : "조치"))
    .child(div().flex_1())
    .when(editable && Boolean(optionNodes.length), el => el.child(div().text_size(11).text_color(t.muted)
      .child("1–9 선택 · Enter 확정")));
  const choicesPane = v_flex().id(`${prefix}-choices`).w(380).h_full().flex_none().min_h(0)
    .border_l(1).border_color(t.border).bg(t.chrome)
    .child(choicesHeader)
    .when(Boolean(answerBanner), el => el.child(div().flex_none().px(14).pt(12).child(answerBanner)))
    .child(optionsPane)
    .child(v_flex().id(`${prefix}-actions`).flex_none().p(14).border_t(1).border_color(t.border).child(actions));
  return h_flex().id(`${prefix}-card`).flex_1().size_full().min_w(0).min_h(0)
    .child(bodyPane).child(choicesPane);
}
