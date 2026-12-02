// A pane's header (cloned from "pane" in herdr-app 0.1.16) that always shows
// the terminal's hc address, and marks a sub-agent's pane: its parent's address
// before its own, and an accent line under the header, muted at rest and solid
// with the keyboard. Other panes use the theme's neutral lines.
//   { "tab": "active", "pane": { "header": { "content": { "mod": "hj-pane" } },
//       "gap": 0, "radius": 0, "veil": 0.32,
//       "border": { "width": 0, "color": "border" }, "focus": { "width": 0, "color": "border" } } }
// No pane gets a frame of its own: the app draws a new pane before this mod
// could write one, and the frame's pixel would then nudge the terminal in.
// The layout's `veil` dims the panes without the keyboard instead.
// With a "border" of no width it draws one-pixel seams between panes, tinted
// with the theme accent between sub-agents that sit together.
// A sub-agent is any terminal with a parent, however it was started.
// Props from the app: { pane, terminal }. Click: focus the pane.

import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { panes, terminals, props, run, exec, checking, theme, home, layout } from "herdr";

const LEGACY_GROUP_FRAMES = [
  { rest: "#33435a", focus: "#5878a6" },
  { rest: "#b9c7db", focus: "#5b7cae" },
];
const subAgentSeam = (t) => t.accent + "80";

// Whether the layout leaves the seams between panes to this mod: it draws no border.
const seamless = (look) => !(look?.border?.width > 0);

// One write of seams at a time; `again` when one was asked for meanwhile.
// `sweptAt` is when the last one began, `queuedAt` when a header last set a
// timer for one. Module state, so the headers share it.
let sweptAt = 0, queuedAt = 0, sweeping = false, again = false;

// One request to the core, which keeps the app's tabs in its "herdr-app" document.
async function core(method, params) {
  const request = JSON.stringify({ jsonrpc: "2.0", id: 1, method, params });
  // The request travels as an argument, and the system caps those near 1 MiB.
  if (request.length > 400000) throw new Error("the layout document is too large to send");
  const out = await exec("sh", ["-c", 'printf "%s\\n" "$1" | hc connect', "sh", request], { timeout: 5000 });
  const reply = JSON.parse(out.stdout.split("\n")[0]);
  if (reply.error) throw new Error(reply.error.message);
  return reply.result;
}

function displayParent(term, allTerms) {
  const teamParent = term?.labels?.["hc.team.parent"];
  if (teamParent && teamParent !== term.address && allTerms.some((k) => k.address === teamParent && k.state !== "finished" && k.state !== "exited")) {
    return teamParent;
  }
  return term?.parent ?? null;
}

// Where the layout draws no border, the seams are the dividers of the tab tree's
// rows and columns, which the app draws as the tree's nodes carry them: accent
// between sub-agents only, the theme's border elsewhere. Frames that earlier
// versions wrote on panes and around groups of sub-agents are cleared.
// One write covers every tab; headers ask once between them.
async function writeSeams() {
  const line = (b) => (b ? `${b.width} ${b.color}` : "");
  const look_of = (n) => [line(n.border), line(n.focus?.border), line(n.divider), n.radius ?? ""].join("|");
  for (let attempt = 0; attempt < 3; attempt++) {
    // Read on every attempt: the appearance can change while a write waits.
    const accentSeam = subAgentSeam(theme());
    const rest = seamless(paneFrame(layout()));
    const allTerms = terminals();
    const kids = new Set(allTerms.filter((k) => displayParent(k, allTerms)).map((k) => k.address));
    const doc = await core("doc.get", { name: "herdr-app" });
    let changed = false;
    const put = (node, want) => {
      if (look_of(want) === look_of(node)) return;
      for (const [key, value] of Object.entries(want)) if (value === undefined) delete node[key]; else node[key] = value;
      changed = true;
    };
    // Whether every pane under a node is a sub-agent's.
    const sub = (node) => (node.type === "block" ? kids.has(node.content?.terminal) : Boolean(node.children?.length) && node.children.every(sub));
    const visit = (node) => {
      if (node.type === "block") {
        if (node.content?.terminal) put(node, { border: undefined, focus: undefined, divider: undefined, radius: undefined });
        return;
      }
      // Clear a group frame, without removing unrelated focus styles.
      const wasGroup = LEGACY_GROUP_FRAMES.some((colors) =>
        node.border?.width === 1 && node.border.color === colors.rest &&
        node.focus?.border?.width === 1 && node.focus.border.color === colors.focus);
      put(node, {
        border: undefined,
        focus: wasGroup ? undefined : node.focus,
        divider: rest ? { width: 1, color: sub(node) ? accentSeam : "border" } : undefined,
        radius: node.radius,
      });
      for (const child of node.children ?? []) visit(child);
    };
    for (const space of doc.value?.spaces ?? []) for (const tab of space.tabs ?? []) visit(tab.root);
    if (!changed) return;
    try {
      await core("doc.set", { name: "herdr-app", value: doc.value, version: doc.version });
      return;
    } catch (e) {
      // The app wrote in between: read again.
      if (e.message !== "conflict") throw e;
    }
  }
  throw new Error("the app kept changing its tabs: seams not written");
}

// Runs one write at a time, and again for whatever was asked for meanwhile,
// a few times at most. A failed one is reported and doesn't stop the next.
async function sweep() {
  if (sweeping) { again = true; return; }
  sweeping = true;
  for (let round = 0; round < 4; round++) {
    again = false;
    sweptAt = Date.now();
    try { await writeSeams(); } catch (e) { console.error(`hj-pane: ${e.message}`); }
    if (!again) break;
  }
  sweeping = false;
}

// Match the first visible tab frame, including the active child of a stack.
function paneFrame(node) {
  if (!node || node.hidden) return null;
  if (node.content?.tab && node.content.pane) return node.content.pane;
  let children = node.children ?? [];
  if (node.type === "stack") {
    const visible = children.filter(child => !child.hidden);
    children = [visible.find(child => child.id === node.active) ?? visible[0]];
  }
  for (const child of children) {
    const frame = paneFrame(child);
    if (frame) return frame;
  }
  return null;
}

function icon(p, size, color) {
  if (!p?.icon) return null;
  return p.tint ? svg(p.icon).size(size).flex_none().text_color(color) : image(p.icon).w(size).h(size).flex_none();
}

function folder(cwd) {
  if (!cwd) return "";
  const h = home();
  return cwd === h ? "~" : cwd.startsWith(h + "/") ? "~" + cwd.slice(h.length) : cwd;
}

export default class Pane extends View {
  init(_props, cx) {
    this.hovered = false;
    this.paint(cx, this.frameKey(panes(), paneFrame(layout()), theme()));
  }

  // Asks for the seams once. Off the render path: it runs a program.
  paint(cx, key, tries = 0) {
    // A check runs init for real: it leaves the document alone.
    if (checking()) return;
    this.framed = key;
    const pane = props()?.pane;
    // Panes on another machine live in that machine's document: left as they are.
    if (!pane || pane.includes("/")) return;
    // Headers that ask together share the first one's timer.
    const asked = Date.now();
    if (!tries && asked - queuedAt < 100) return;
    queuedAt = asked;
    cx.timer.after(tries ? 1500 : 100, (cx) => {
      // The terminal list can arrive after the pane.
      const mine = panes().find((q) => q.pane === pane)?.terminal;
      if (mine && !terminals().some((k) => k.address === mine)) { if (tries < 2) this.paint(cx, key, tries + 1); return; }
      // A write that began after this one asked has covered this pane too.
      if (sweptAt > asked) return;
      sweep();
    });
  }

  // What the seams depend on: the appearance, what the layout leaves to this
  // mod, and how many panes there are (one that closes can leave sub-agents alone together).
  frameKey(all, look, t) {
    return `${subAgentSeam(t)} ${seamless(look)} ${all.length}`;
  }

  button(t, id, icon, command, args) {
    return div()
      .id(id)
      .p(3)
      .rounded(4)
      .text_color(t.dim)
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .on_click((_e, cx) => {
        cx.stop_propagation();
        run(command, args);
      })
      .child(svg(`mods/pane/${icon}.svg`).size(14));
  }

  render(cx) {
    const t = theme();
    const all = panes(), id = props()?.pane;
    const p = all.find((q) => q.pane === id);
    if (!p) return div();
    const allTerms = terminals();
    const term = p.terminal && allTerms.find((k) => k.address === p.terminal);
    const parent = displayParent(term, allTerms);
    const name = term?.name || ((p.program?.agent || p.program?.shell) && p.program.name) || p.title || p.program?.name || "shell";
    const pic = icon(p.program, 14, t.dim);
    const st = p.status;
    const pane = p.pane;
    const look = paneFrame(layout());
    const bottom = look?.header?.position === "bottom";
    const line = parent ? (p.focused ? t.accent : subAgentSeam(t)) : p.focused ? t.muted : t.border;
    // Changing themes or the layout can change the seams.
    const key = this.frameKey(all, look, t);
    if (this.framed && this.framed !== key) this.paint(cx, key);
    return h_flex()
      .id(`pane-head-${pane}`)
      .size_full()
      .px(10)
      .gap(8)
      .items_center()
      .bg(t.background)
      .when(bottom, el => el.border_t(1))
      .when(!bottom, el => el.border_b(1))
      .border_color(line)
      .text_size(12)
      .on_hover((hovered, cx) => { this.hovered = hovered; cx.notify(); })
      .on_click(() => run("pane.focus", { pane }))
      .when(Boolean(pic), (el) => el.child(pic))
      .when(Boolean(parent), el => el.child(div().flex_none().text_size(10.5).text_color(t.muted + "73").child(parent)))
      .when(Boolean(p.terminal), el => el.child(div().flex_none().text_size(10.5).text_color((parent ? t.accent : t.muted) + "a6").child(p.terminal)))
      .child(div().flex_none().truncate().max_w(260).font_medium().text_color(t.foreground).child(name))
      .child(div().flex_1().truncate().text_color(t.dim).child(folder(p.cwd)))
      .when(st === "working", el => el.child(svg("mods/workspace-chrome/spinner.svg").size(12).flex_none().text_color(t.working).spin(900)))
      .when(st === "blocked", el => el.child(div().flex_none().px(6).h(18).flex().items_center().rounded(5).bg(t.blocked + "26").text_size(10.5).font_semibold().text_color(t.blocked).child("Needs you")))
      .when(st === "done", el => el.child(div().size(7).flex_none().rounded(4).bg(t.done)))
      .when(this.hovered, el => el
        .child(this.button(t, `ph-r-${pane}`, "split-right", "pane.split", { direction: "right", pane }))
        .child(this.button(t, `ph-d-${pane}`, "split-down", "pane.split", { direction: "down", pane }))
        .child(this.button(t, `ph-z-${pane}`, p.zoomed ? "unzoom" : "zoom", "pane.zoom", { pane }))
        .child(this.button(t, `ph-x-${pane}`, "close", "pane.close", { pane })));
  }
}
