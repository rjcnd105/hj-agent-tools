import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { chip, label, renderBlock, renderFaceRow, tone } from "./blocks.js";
import { CARD_PAD, cardFace } from "./model.js";

const faceLine = (s, color, size, lines = 3) => label(s, color, size).line_height("17px").max_h(lines * 17).overflow_hidden().flex_none();

const statusTone = (t, status) => ({ done: tone(t, "+"), blocked: t.blocked, "needs-decision": t.accent })[status] ?? t.muted;

export function renderFace(row, { cardWidth, faceHeight }, t, variant = "rows1") {
  const face = cardFace(row);
  const header = h_flex().h(18).flex_none().justify_between().items_center()
    .child(chip(face?.status_label ?? "ade 업데이트", t, statusTone(t, row.status)))
    .when(row.confirmed === true, e => e.child(div().text_size(11).text_color(t.muted).child("✓ 확인했음")))
    .when(row.unseen === true, (e) => e.child(div().size(6).rounded_full().bg(t.accent)));
  // Three tiers: the title leads, the verdict supports it, the data row sits apart below.
  const out = v_flex().h(faceHeight).px(CARD_PAD).pt(10).gap(4).flex_none().w_full().overflow_hidden()
    .child(header)
    .child(faceLine(face?.title ?? row.title, t.foreground, 13).font_semibold().mt(2))
    .child(faceLine(face?.verdict ?? row.verdict, t.muted, 12, variant === "rows1" ? 4 : 3));
  if (face?.block || face?.lead) {
    const width = Math.max(1, cardWidth - 2 * (CARD_PAD + 1)); // Account for the enclosing card's border.
    out.child(div().mt(4).w_full().flex_none()
      .child(face.block ? variant === "rows1" ? renderFaceRow(face.block, t, width)
        : renderBlock(face.block, { t, mode: face.as, width, face: true })
        : variant === "rows1" ? label(face.lead, t.dim, 12).truncate().flex_none() : label(face.lead, t.dim, 12).flex_none()));
  }
  return out;
}
