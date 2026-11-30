// HJ Config: settings for the hj-* mods, laid out like Herdr's own Settings (sections on the left,
// rows on the right), since mods can't add a section there. Opened as a dialog from the command
// palette (mod.json "palette"). Writes ~/.herdr/hj-config/config.json (HERDR_MOD_HJ_CONFIG_DIR moves
// it); the mods that use a setting read it through herdr/lib/hj-config.js when they need it.
//
// Links: the browser app, which keys a click on hj-agents' server URLs takes to open there, and the
// terminal URL patterns this mod's link.js opens in that browser.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Button, Switch, Toggle, InputState, Input } from "gpui-base";
import { checking, closeOverlay, exec, home, props, readTextFile, settings, theme, writeTextFile } from "herdr";
// Copied from herdr/lib/ by `just herdr-mods`.
import { createModConfig } from "./mod-config.js";
import { HJ_CONFIG, MODIFIERS, clickName, patternError } from "./hj-config.js";

const hjConfig = createModConfig({ ...HJ_CONFIG, home, exec, readTextFile, checking });
const SECTIONS = [{ id: "links", label: "Links", icon: "mods/hj-config/link.svg" }];
const X_ICON = "mods/workspace-chrome/x.svg";

// "/Applications/ego lite.app" reads as "ego lite"; a bare app name stays as it is.
const appName = (browser) => browser.split("/").filter(Boolean).pop()?.replace(/\.app$/i, "") ?? browser;

const tilde = (path) => {
  const own = home();
  return path?.startsWith(`${own}/`) ? `~${path.slice(own.length)}` : path ?? "";
};

// One section's change goes over what the file holds now, so keys this dialog doesn't know stay.
// Writes go one at a time; a second try covers another writer getting in between.
let saving = Promise.resolve();
async function saveSection(section, change) {
  const dir = await hjConfig.resolveDir(), path = await hjConfig.resolvePath();
  for (let tries = 2; ; tries--) {
    const raw = await readTextFile(path), kept = raw?.trim() ? JSON.parse(raw) : {};
    // A file that isn't a JSON object is the person's to fix, not ours to overwrite.
    if (!kept || typeof kept !== "object" || Array.isArray(kept)) throw new Error(`${tilde(path)} isn't a JSON object`);
    if (raw === null) {
      const made = await exec("/bin/mkdir", ["-p", dir]);
      if (made.code !== 0) throw new Error(made.stderr.trim() || `mkdir exited ${made.code}`);
    }
    const next = { ...kept, [section]: { ...(kept[section] ?? {}), ...change } };
    try {
      await writeTextFile(path, JSON.stringify(next, null, 2) + "\n", raw);
      return;
    } catch (error) {
      if (tries === 1) throw error;
    }
  }
}

export default class HjConfig extends View {
  init(_props, cx) {
    this.section = SECTIONS[0].id;
    this.config = HJ_CONFIG.validate({});
    this.path = null;
    this.notice = null;
    this.patternProblem = null;
    this.focusedInput = null;
    this.handle = cx.focus_handle();
    this.browser = InputState.new({ placeholder: "Your browser" });
    this.pattern = InputState.new({ placeholder: "New pattern, e.g. ^https?://localhost" });
    for (const input of [this.browser, this.pattern]) {
      input.on("focus", (_e, cx) => { this.focusedInput = input; cx.notify(); });
      input.on("blur", (_e, cx) => {
        if (this.focusedInput === input) this.focusedInput = null;
        if (input === this.browser) this.commitBrowser(cx);
        cx.notify();
      });
    }
    this.browser.on("submit", (_e, cx) => this.commitBrowser(cx));
    // Redraw on every keystroke: Add follows whether anything is typed.
    this.pattern.on("change", (_e, cx) => { this.patternProblem = null; cx.notify(); });
    this.pattern.on("submit", (_e, cx) => this.addPattern(cx));
    if (checking()) return;
    this.handle.focus();
    // Load on the next tick, not inside init: opened from the command palette, init runs inside the
    // palette's own call as it closes itself, and a load started there stalled on its readTextFile,
    // leaving the fields at their defaults (seen in Herdr, never when opened by `mod.open`).
    cx.timer.after(0, (cx) => cx.spawn(async (cx) => {
      const { config, path, error } = await hjConfig.loadSafe();
      this.config = config;
      this.path = path;
      if (error) this.notice = `Couldn't read ${tilde(path)}: ${error?.message ?? error}`;
      this.browser.set_value(config.links.browser);
      cx.notify();
    }));
  }

  close() {
    closeOverlay(props()?.overlay);
  }

  setLinks(change, cx) {
    this.config = { ...this.config, links: { ...this.config.links, ...change } };
    this.notice = null;
    cx.notify();
    if (checking()) return;
    const write = saving.then(() => saveSection("links", change));
    saving = write.catch(() => {});
    cx.spawn(async (cx) => {
      try {
        await write;
      } catch (error) {
        this.notice = `Not saved: ${error?.message ?? error}`;
        cx.notify();
      }
    });
  }

  // The browser field saves when it's left or Enter is pressed; emptying it unsets the browser.
  commitBrowser(cx) {
    const raw = this.browser.value(), value = raw.trim();
    if (raw !== value) this.browser.set_value(value);
    if (value !== this.config.links.browser) this.setLinks({ browser: value }, cx);
  }

  addPattern(cx) {
    const value = this.pattern.value().trim();
    if (!value) return;
    const problem = patternError(value);
    if (problem) { this.patternProblem = problem; cx.notify(); return; }
    const { patterns } = this.config.links;
    this.pattern.set_value("");
    if (patterns.includes(value)) { cx.notify(); return; }
    this.setLinks({ patterns: [...patterns, value] }, cx);
  }

  // Keys stay in MODIFIERS order, so the file and the description read the same way every time.
  setAgentsKey(key, pressed, cx) {
    const keys = this.config.links.agentsModifiers;
    this.setLinks({ agentsModifiers: MODIFIERS.map((m) => m.key).filter((k) => (k === key ? pressed : keys.includes(k))) }, cx);
  }

  removePattern(pattern, cx) {
    this.setLinks({ patterns: this.config.links.patterns.filter((p) => p !== pattern) }, cx);
  }

  key(e, cx) {
    if (e.key === "escape") { this.close(); cx.stop_propagation(); }
  }

  render() {
    const t = theme();
    return h_flex().id("hj-config").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .w_full().h_full().bg(t.popover).text_color(t.foreground)
      .child(this.sidebar(t))
      .child(this.body(t));
  }

  sidebar(t) {
    return v_flex().w(210).h_full().flex_none().p(14).gap(2).border_r_1().border_color(t.border)
      .child(div().px(8).pt(4).pb(16).text_size(17).font_semibold().child("HJ Config"))
      .children(SECTIONS.map((s) => {
        const on = s.id === this.section;
        return Button.new(`hj-config-nav-${s.id}`).selected(on).h(36).px(10).gap(10).flex().items_center().justify_start().rounded(8)
          .cursor_pointer().when(on, (e) => e.bg(t.selected)).when(!on, (e) => e.hover((st) => st.bg(t.hover)))
          .on_click((_e, cx) => { this.section = s.id; cx.notify(); })
          .child(svg(s.icon).size(16).flex_none().text_color(on ? t.foreground : t.muted))
          .child(div().text_size(13.5).child(s.label));
      }))
      .child(div().flex_1())
      .child(div().px(8).text_size(11).text_color(t.dim).truncate().child(tilde(this.path)));
  }

  body(t) {
    return v_flex().flex_1().min_w(0).h_full()
      .child(h_flex().flex_none().h(44).pl(28).pr(12).items_center()
        .child(div().flex_1().text_size(12).font_medium().text_color(t.muted)
          .child(SECTIONS.find((s) => s.id === this.section).label.toUpperCase()))
        .child(div().id("hj-config-esc").px(6).py(2).rounded(5).text_size(11).text_color(t.dim).cursor_pointer()
          .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .when(Boolean(this.notice), (e) => e.child(div().mx(28).mb(8).px(10).py(6).rounded(6).text_size(12)
        .bg(t.blocked + "14").border_1().border_color(t.blocked + "40").text_color(t.blocked).child(this.notice)))
      .child(v_flex().id("hj-config-rows").flex_1().min_h(0).overflow_y_scroll().px(28).pb(24)
        .children(this.linkRows(t)));
  }

  linkRows(t) {
    const { browser, agentsClick, agentsModifiers, patterns } = this.config.links;
    const target = browser ? appName(browser) : "the browser above";
    return [
      this.row(t, "browser", "Browser",
        browser
          ? "The app the links below open in: its path, such as /Applications/Safari.app, or its name."
          : "None set, so every link below opens in your default browser. Enter an app path, such as /Applications/Safari.app.",
        this.input(t, this.browser).w(260)),
      this.row(t, "agents-click", "Agents server links",
        agentsClick
          ? `${clickName(agentsModifiers)} a server URL in the Agents panel to open it in ${target}. Any other click opens your default browser.`
          : "Off: a click on a server URL in the Agents panel always opens your default browser.",
        this.toggle(t, "hj-config-agents-click", agentsClick, (_e, cx) => this.setLinks({ agentsClick: !agentsClick }, cx)),
        this.keyPicker(t, agentsModifiers, agentsClick)),
      this.row(t, "patterns", "Terminal links",
        `Cmd-click a URL in a terminal that matches one of these patterns to open it in ${target}. Others open as usual. Herdr gives mods only Cmd-clicks in a terminal, so the key is fixed here. Patterns are regular expressions, matched without case.`,
        null, this.patternList(t, patterns)),
    ];
  }

  row(t, id, title, description, control, below = null) {
    return v_flex().id(`hj-config-row-${id}`).flex_none().py(16).gap(12).border_b_1().border_color(t.border)
      .child(h_flex().gap(20).items_center()
        .child(v_flex().flex_1().min_w(0).gap(4)
          .child(div().text_size(14).font_medium().child(title))
          .child(div().text_size(12.5).line_height("18px").text_color(t.muted).child(description)))
        .when(Boolean(control), (e) => e.child(control)))
      .when(Boolean(below), (e) => e.child(below));
  }

  input(t, state) {
    return Input.new(state).h(32).px(10).flex_none().rounded(8).border_1()
      .border_color(this.focusedInput === state ? t.accent : t.input).bg(t.background).text_size(13).text_color(t.foreground);
  }

  toggle(t, id, on, onClick) {
    return Switch.new(id).checked(on).flex_none().w(36).h(20).p(2).flex().items_center().rounded(10)
      .bg(on ? t.solid : t.input).cursor_pointer().on_click(onClick)
      .child(div().size(16).rounded(8).bg(on ? t.solid_foreground : t.background).when(on, (e) => e.ml(16)));
  }

  // One pressed-or-not button per key; the click has to hold exactly the pressed ones.
  keyPicker(t, keys, enabled) {
    return h_flex().gap(6).items_center()
      .children(MODIFIERS.map(({ key, symbol, label }) => {
        const on = keys.includes(key);
        return Toggle.new(`hj-config-key-${key}`).pressed(on).disabled(!enabled)
          .h(30).px(10).gap(6).flex().items_center().rounded(8).border_1().text_size(12.5)
          .when(on, (e) => e.bg(t.solid).border_color(t.solid).text_color(t.solid_foreground))
          .when(!on, (e) => e.border_color(t.border).text_color(t.muted))
          .when(enabled, (e) => e.cursor_pointer().when(!on, (e) => e.hover((s) => s.bg(t.hover).text_color(t.foreground))))
          .when(!enabled, (e) => e.opacity(0.4))
          .on_change((pressed, cx) => this.setAgentsKey(key, pressed, cx))
          .child(div().text_size(14).child(symbol))
          .child(div().child(label));
      }))
      .when(enabled && keys.length === 0, (e) => e.child(div().pl(4).text_size(12).text_color(t.dim)
        .child("No keys: a plain click opens there.")));
  }

  patternList(t, patterns) {
    const mono = settings().font_family ?? "JetBrains Mono";
    const typed = this.pattern.value().trim();
    return v_flex().gap(6)
      // A pattern edited into the file by hand may not compile; it's skipped when matching, and shown so.
      .children(patterns.map((pattern, i) => { const problem = patternError(pattern); return h_flex().id(`hj-config-pattern-${i}`).h(32).pl(10).pr(4).gap(8).items_center()
        .rounded(8).border_1().border_color(problem ? t.blocked + "60" : t.border)
        .child(div().id(`hj-config-pattern-text-${i}`).flex_1().min_w(0).truncate().font_family(mono).text_size(12.5)
          .when(Boolean(problem), (e) => e.text_color(t.blocked).tooltip(`Skipped, not a valid pattern: ${problem}`))
          .child(pattern))
        .child(div().id(`hj-config-pattern-remove-${i}`).size(24).flex().flex_none().items_center().justify_center().rounded(6)
          .text_color(t.muted).cursor_pointer().tooltip("Remove").hover((s) => s.bg(t.hover).text_color(t.foreground))
          .on_click((_e, cx) => this.removePattern(pattern, cx))
          .child(svg(X_ICON).size(13))); }))
      .when(patterns.length === 0, (e) => e.child(div().text_size(12.5).text_color(t.dim)
        .child("No patterns yet: every Cmd-clicked link opens as usual.")))
      .child(h_flex().gap(8).pt(2)
        .child(this.input(t, this.pattern).flex_1().min_w(0).font_family(mono))
        .child(div().id("hj-config-pattern-add").h(32).px(14).flex().flex_none().items_center().rounded(8)
          .bg(t.solid).text_color(t.solid_foreground).text_size(12.5).font_medium()
          .when(!typed, (e) => e.opacity(0.4))
          .when(Boolean(typed), (e) => e.cursor_pointer().on_click((_e, cx) => this.addPattern(cx)))
          .child("Add")))
      .when(Boolean(this.patternProblem), (e) => e.child(div().text_size(12).text_color(t.blocked)
        .child(`Not a valid pattern: ${this.patternProblem}`)));
  }
}
