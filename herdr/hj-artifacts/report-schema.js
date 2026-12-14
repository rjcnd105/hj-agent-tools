// Validate schema 1 once at the wire boundary, before publishing a model to
// the viewer. Keep extra fields forward-compatible; never invent missing data.
import { historyKind } from "./history-model.js";

const object = (x) => x != null && typeof x === "object" && !Array.isArray(x);
const str = (x) => typeof x === "string";
const num = Number.isFinite;
const nat = (x) => Number.isSafeInteger(x) && x >= 0;
const bool = (x) => typeof x === "boolean";
const list = (x, valid) => Array.isArray(x) && x.every(valid);
const nullable = (x, valid) => x === null || valid(x);
const optional = (x, valid) => x === undefined || valid(x);
const marks = (x) => list(x, (m) => Array.isArray(m) && m.length === 3 && nat(m[0]) && nat(m[1]) && str(m[2]));
const text = (x) => object(x) && str(x.t) && optional(x.md, bool) && optional(x.marks, marks) &&
  optional(x.m, str) && optional(x.tag, str);
const author = (x) => object(x) && nullable(x.created_ms, nat) &&
  [x.address, x.machine, x.name, x.app, x.model, x.cwd].every((value) => nullable(value, str));
const anchor = (x) => object(x) && str(x.block) && optional(x.row, nat) && optional(x.quote, str) &&
  optional(x.range, (r) => object(r) && nat(r.start) && nat(r.end) && r.end > r.start);
const message = (x) => object(x) && str(x.id) && str(x.body) && nat(x.created_ms);
const thread = (x) => message(x) && nat(x.version) && bool(x.resolved) && list(x.replies, message) &&
  optional(x.kind, (k) => k === "pin" || k === "feedback" || k === "highlight") &&
  optional(x.anchor, anchor) && optional(x.entry, str) && optional(x.intent, (intent) => intent === "ask" || intent === "switch");
const historyEntry = (x) => {
  if (!object(x) || !str(x.kind)) return false;
  if (!historyKind(x.kind)) return true; // The projection drops unrecognized additions to schema 1.
  if (!str(x.id) || !nat(x.created_ms) || !nat(x.version)) return false;
  if (x.kind === "version") return (x.via === "publish" || x.via === "patch") && list(x.changed, str) && nat(x.changed_n);
  if (!nullable(x.by, str) || !nullable(x.block, str)) return false;
  return x.kind === "qa" ? str(x.q) && str(x.a)
    : str(x.what) && str(x.pick) && str(x.why) && list(x.over, (o) => object(o) && str(o.name) && str(o.why_not));
};
const stateGroup = (g) => object(g) && str(g.label) && nat(g.count) &&
  list(g.items, (x) => object(x) && text(x.name) && list(x.what, text));

export function validReportBlock(b) {
  if (!object(b) || !str(b.id) || !nullable(b.title, str) || !list(b.ln, nat) || b.ln.length !== 2) return false;
  switch (b.kind) {
    case "prose": return str(b.md) && str(b.sub) && marks(b.marks);
    case "image": case "figure": return str(b.alt) && nullable(b.src, str) && nat(b.w) && nat(b.h) &&
      (b.kind === "image" ? optional(b.video, (v) => object(v) && nullable(v.file, str) &&
        nullable(v.poster, str) && nullable(v.preview, str) && nullable(v.duration_ms, nat))
        : str(b.lang) && nullable(b.code, str) && nullable(b.note, str));
    case "stats": return nullable(b.axis, (a) => list(a, str)) && list(b.rows, (r) => object(r) && text(r.label) &&
      list(r.series, (s) => object(s) && str(s.v)) && nullable(r.bars, (bars) => list(bars, num)) && nullable(r.note, text));
    case "trace": return nullable(b.path, (p) => object(p) && list(p.nodes, (n) => object(n) && str(n.name) &&
      list(n.times, (t) => Array.isArray(t) && str(t[0]) && bool(t[1]))) &&
      list(p.edges, (e) => Array.isArray(e) && nat(e[0]) && nat(e[1]) && bool(e[2]))) &&
      list(b.phases, (p) => object(p) && num(p.share) && list(p.rows, nat)) &&
      list(b.rows, (r) => object(r) && text(r.text) && nullable(r.datum, text) && nullable(r.time, str));
    case "compare": return text(b.corner) && list(b.cols, (c) => object(c) && text(c.head)) &&
      list(b.rows, (r) => object(r) && text(r.name) && list(r.cells, text) && r.cells.length === b.cols.length);
    case "decision": return text(b.q) && list(b.opts, (r) => object(r) && text(r.name) && text(r.cons) &&
      optional(r.gain, text) && optional(r.cost, text) && optional(r.next, text) && optional(r.revert, text)) &&
      nullable(b.defer, (d) => object(d) && str(d.when) && text(d.what));
    case "todo": return nat(b.open) && list(b.rows, (r) => object(r) && text(r.what) && nullable(r.owner, text) && nullable(r.due, text));
    case "states": return object(b.band) && list(b.band.groups, stateGroup) && nullable(b.band.note, str) &&
      list(b.head, text) && list(b.state_cols, bool) && list(b.rows, (r) => object(r) && list(r.cells, text) && r.cells.length === b.head.length);
    case "table": {
      const richCell = (c) => object(c) && text(c.text) && nat(c.colspan) && nat(c.rowspan) && bool(c.covered);
      const richRow = (r) => object(r) && list(r.cells, richCell);
      return nat(b.header_columns) && list(b.cols, (c) => object(c) && str(c.type)) &&
        list(b.head_rows, richRow) && list(b.rows, richRow) && nullable(b.caption, text) && nat(b.verified_formulas);
    }
    case "form": return nullable(b.submit, str) && list(b.fields, (f) => object(f) && str(f.name) &&
      (f.kind === "choice" || f.kind === "check" || f.kind === "field") && text(f.label) &&
      list(f.options, (o) => object(o) && str(o.value) && str(o.label)));
    default: return false;
  }
}

export function validReport(model, id) {
  if (!object(model) || model.schema !== 1 || model.id !== id || !nat(model.version) || model.version < 1 ||
      !nat(model.published_ms) || !author(model.author)) return false;
  const { head, overview } = model;
  if (!object(head) || !text(head.title) || !text(head.verdict) || !str(head.status) || !str(head.status_label) ||
      !optional(head.goal, text) || !nullable(head.ask, text) || !nullable(head.risk, text) || !list(head.gaps, text) ||
      !list(model.sections, (s) => object(s) && str(s.id) && nat(s.level) && nullable(s.title, text) && list(s.blocks, validReportBlock)) ||
      !list(model.pins, (p) => thread(p) && bool(p.outdated) && nullable(p.location, anchor)) ||
      !list(model.feedback, thread) || !optional(model.history, (rows) => list(rows, historyEntry)) || !list(model.warnings, (w) => object(w) && nat(w.ln) && str(w.code) && str(w.msg))) return false;
  const sections = new Map(model.sections.map((s) => [s.id, new Map(s.blocks.map((b) => [b.id, b]))]));
  const all = model.sections.flatMap((s) => s.blocks);
  if (sections.size !== model.sections.length || new Set(all.map((b) => b.id)).size !== all.length) return false;
  return object(overview) && (overview.todo === null || all.some((b) => b.id === overview.todo && b.kind === "todo")) &&
    list(overview.sections, (s) => object(s) && sections.has(s.section) && nat(s.rank) && nullable(s.lead, text) &&
      list(s.folded, str) && list(s.show, (ref) => object(ref) && str(ref.as) && sections.get(s.section).has(ref.block)));
}
