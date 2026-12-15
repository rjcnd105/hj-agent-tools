// Shared by the inbox window, the optional layout button, Runs and its flow window.
import { h_flex, v_flex, Button, Input, InputState } from "gpui-base";
import { checking, exec, home, machines, panes, readTextFile, run, setShared, shared, terminals, theme, watchFolder, window } from "herdr";
import { isBlockedExecutable, isPathInside, openLocalCommand, resolveLinkTarget } from "./artifact-links.js";
import { createModConfig, normalizeDir, SETTINGS_REV } from "./mod-config.js";
import declaration from "./artifacts-settings.js";
import { recipientKey } from "./agent-delivery.js";
import { createDecisionDeliveries } from "./comment-delivery.js";
import { cardsForParent, recipientFor } from "./decision-card.js";
import { createDecisionInbox } from "./decision-inbox.js";
import { renderDecisionCard } from "./decision-view.js";

const settings = createModConfig({ settings: declaration, home, exec, readTextFile, checking });
const statusOf = term => term.status?.state ?? term.status;

function liveAgents(card) {
  const offline = new Set(machines().filter(m => m.layout === "unavailable").map(m => m.name));
  const runs = new Set([card.source.run, ...card.linked.map(id => id.split(".")[0])].filter(Boolean));
  const rank = term => runs.has(term.labels?.["hc.team.run"]) ? 0
    : card.source.project_root && (term.foreground?.cwd || term.cwd) === card.source.project_root ? 1 : 2;
  return terminals().filter(term => {
    const machine = term.machine || (term.address?.includes("/") && term.address.split("/")[0]);
    return term.state === "live" && term.program?.agent && !term.program.shell && recipientKey(term) && !offline.has(machine);
  }).sort((a, b) => rank(a) - rank(b));
}

// Finishing delivery does not replace the answer being edited.
const sameQuestion = (a, b) => a?.key === b?.key && a?.rev === b?.rev
  && (a?.state === b?.state || (a?.state === "answered" && b?.state === "done"))
  && a?.answer?.delivery_id === b?.answer?.delivery_id;

async function openDocument(card) {
  const cwd = card.source.project_root, raw = card.artifact;
  const platform = window()?.platform;
  const denied = new Error("프로젝트 안에서 확인된 일반 문서만 열 수 있습니다.");
  if (!["macos", "linux"].includes(platform) || typeof cwd !== "string" || !cwd.startsWith("/") || cwd === "/" ||
      typeof raw !== "string" || /^[a-z][a-z\d+.-]*:/i.test(raw) || raw.trim() !== raw || raw.includes("<")) throw denied;
  const target = resolveLinkTarget(raw, { cwd });
  if (target.kind !== "local" || !target.inWorkspace) throw denied;
  const mac = platform === "macos";
  const real = async path => {
    const result = await exec(mac ? "/bin/realpath" : "realpath", ["--", path], { timeout: 3000 });
    const value = result.stdout?.replace(/\n$/, "");
    if (result.code !== 0 || !value?.startsWith("/") || value === "/" || /[\x00-\x1f\x7f]/.test(value)) throw denied;
    return value;
  };
  const [base, path] = await Promise.all([real(cwd), real(target.path)]);
  if (!isPathInside(path, base) || !/\.(?:md|txt|log|json|csv|pdf|png|jpe?g|gif|webp)$/i.test(path)) throw denied;
  const result = await exec(mac ? "/usr/bin/stat" : "stat",
    mac ? ["-f", "%HT|%Op", path] : ["-c", "%F|%a", path], { timeout: 3000 });
  const match = /^regular (?:empty )?file\|([0-7]+)$/i.exec(result.stdout?.trim());
  if (result.code !== 0 || !match || isBlockedExecutable(path, { isRegularFile: true, mode: parseInt(match[1], 8) })) throw denied;
  const { cmd, args } = openLocalCommand(platform, path);
  if ((await exec(cmd, args, { timeout: 5000 })).code !== 0) throw new Error("파일을 열지 못했습니다.");
}

function terminal(card) {
  const address = recipientFor(card, terminals())?.recipient.address;
  if (!address || checking()) return;
  run(panes().some(p => p.terminal === address) ? "pane.focus" : "terminal.peek", { terminal: address });
}

function control(t, id, text, click, primary = false) {
  return Button.new(id).flex().h(25).px(8).items_center().rounded(5).text_size(12)
    .bg(primary ? t.solid : t.selected).text_color(primary ? t.solid_foreground : t.foreground)
    .disabled(!click).on_mouse_down("left", (_e, cx) => cx.stop_propagation())
    .when(Boolean(click), el => el.cursor_pointer().hover(s => s.opacity(0.8)).on_click((_e, cx) => click(cx)))
    .child(text);
}

export class InboxView {
  constructor({ focus, onDone, onChange } = {}) {
    this.onChange = onChange;
    this.focus = focus;
    this.onDone = onDone;
  }

  sync(cx, history = false) {
    if (checking()) return;
    const rev = shared(SETTINGS_REV) ?? 0;
    if (this.revision === rev) {
      this.current = this.client?.snapshot(cx);
      return;
    }
    this.stop();
    this.revision = rev;
    const ticket = this.ticket = {};
    cx.spawn(async cx => {
      const { config, error } = await settings.loadSafe();
      if (this.ticket !== ticket) return;
      this.settingsError = error ? "보고서 설정을 읽지 못했습니다." : null;
      const cli = normalizeDir(config.cli || "~/.local/bin/ade", home(), "");
      const store = normalizeDir(config.store, home(), "");
      this.client = createDecisionInbox({
        exec, home, terminals, shared, setShared, watchFolder, checking,
        locations: { ade: store ? { cli, store } : null },
        delivery: createDecisionDeliveries(), coordinated: true, history,
        onChange: (snapshot, cx) => {
          if (this.ticket !== ticket) return;
          this.current = snapshot;
          const draft = this.draft;
          if (draft) {
            const current = snapshot.cards.find(card => card.key === draft.card.key);
            if (current && !sameQuestion(draft.card, current)) this.clear();
            else if (!current && (draft.card.state === "open" || draft.type === "retry")) this.clear();
          }
          this.onChange?.(snapshot, cx);
          cx.notify();
        },
      });
      this.client.start(cx);
      cx.notify();
    });
  }

  stop() {
    this.ticket = this.revision = this.busy = null;
    this.client?.stop();
    this.client = this.current = null;
    this.clear();
  }

  get snapshot() { return this.current ?? this.client?.snapshot(); }
  get error() { return this.failure || this.settingsError || this.snapshot?.errors.join(" · "); }

  scope() {
    const groups = this.snapshot?.groups;
    const cards = groups ? [...groups.hold, ...groups.proceed, ...groups.action] : [];
    return { cards, cardsForParent, recipientKey };
  }

  clear() {
    this.draft?.input?.release();
    this.draft = this.failure = this.notice = null;
  }

  cancel(cx) {
    if (!this.draft) return false;
    if (!this.busy) this.clear();
    this.focus?.();
    cx.notify();
    return true;
  }

  begin(card, type, cx, choice = null) {
    if (this.busy || checking()) return;
    this.clear();
    if (card.state === "open") this.client.markSeen(card, cx);
    const draft = this.draft = { card, type, choice };
    if (type === "reply") {
      draft.input = InputState.new({ placeholder: "답변을 입력하세요" });
      draft.input.on("submit", (_event, cx) => { if (this.draft === draft) this.confirm(cx); });
      cx.timer.after(0, () => { if (this.draft === draft) draft.input.focus(); });
    } else this.focus?.();
    cx.notify();
  }

  confirm(cx, recipient) {
    const draft = this.draft;
    if (this.busy || !draft || checking()) return;
    const { card, type, choice, input } = draft;
    const text = input?.value().trim();
    if ((input && !text) || type === "snooze" || (type === "retry" && !recipient)) return;
    if (type === "retry") {
      const current = liveAgents(card).find(term => recipientKey(term) === recipientKey(recipient));
      if (!current || statusOf(current) === "blocked") {
        this.failure = "받을 수 없는 에이전트입니다. 다시 선택하세요.";
        cx.notify();
        return;
      }
    }
    const client = this.client;
    this.busy = card.key;
    this.failure = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = type === "dismiss" ? await client.dismiss(card, cx)
          : type === "retry" ? await client.retry(card, recipient, cx)
          : await client.answer(card, {
            ...(choice != null ? { choice } : {}), ...(text ? { text } : {}),
            ...(card.state !== "open" ? { replace: card.answer.delivery_id } : {}),
          }, cx);
        if (this.client !== client) return;
        this.clear();
        if (result?.already) {
          const answer = result.answer;
          const label = card.options.find(opt => opt.id === answer?.choice)?.label ?? answer?.text;
          this.notice = `이미 처리됨${label ? ` · ${label}` : ""}`;
        } else if (type !== "retry") this.onDone?.(card, cx);
        this.focus?.();
      } catch (error) {
        if (this.client === client) this.failure = error.message || String(error);
      } finally {
        if (this.client === client) { this.busy = null; cx.notify(); }
      }
    });
  }

  snooze(tomorrow, cx) {
    if (this.busy || this.draft?.type !== "snooze") return;
    const until = new Date();
    if (tomorrow) { until.setDate(until.getDate() + 1); until.setHours(9, 0, 0, 0); }
    else until.setTime(until.getTime() + 3600000);
    const { card } = this.draft;
    this.clear();
    this.client.snooze(card, until.getTime(), cx);
    this.onDone?.(card, cx);
    this.focus?.();
    cx.notify();
  }

  openLink(card, file, cx) {
    if (checking()) return;
    this.failure = null;
    if (!file) {
      try {
        const url = card.url;
        if (typeof url !== "string" || !/^https?:\/\/[^\s/\\?#]+/i.test(url) ||
            resolveLinkTarget(url).url !== url) throw new Error();
        cx.open_url(url);
      } catch {
        this.failure = "유효한 HTTP(S) 링크만 열 수 있습니다.";
      }
      cx.notify();
      return;
    }
    cx.spawn(async cx => {
      try { await openDocument(card); }
      catch (error) { this.failure = error.message || "파일을 열지 못했습니다."; }
      cx.notify();
    });
  }

  openReport(card, cx) {
    if (!card.report?.id || checking()) return;
    if (card.state === "open") this.client.markSeen(card, cx);
    const { id, block } = card.report;
    setShared("hj-artifacts.open", { id, block, nonce: Date.now() });
    run("mod.open", { name: "hj-artifacts" });
  }

  key(card, key, cx) {
    if (this.busy || !card || this.draft?.input) return false;
    if ((key === "o" || (key === "enter" && card.kind === "form" && !this.draft)) && card.report) this.openReport(card, cx);
    else if (key === "t") terminal(card);
    else if (card.missing) return false;
    else if (this.draft?.type === "snooze" && ["1", "2"].includes(key)) this.snooze(key === "2", cx);
    else if (key === "s" && card.state === "open") this.begin(card, "snooze", cx);
    else if (card.kind === "form") return false;
    else if (key === "enter" && this.draft && sameQuestion(this.draft.card, card)) this.confirm(cx);
    else if (key === "enter" && card.state === "open" && card.kind === "action" && !card.options.length) this.begin(card, "action", cx);
    else if (key === "a" && card.state === "open" && card.options.some(o => o.id === card.recommend?.id)) this.begin(card, "choice", cx, card.recommend.id);
    else if (key === "x" && card.state === "open") this.begin(card, "dismiss", cx);
    else if (card.state !== "open" && !card.answer?.delivery_id) return false;
    else if (key === "r") this.begin(card, "reply", cx);
    else if (/^[1-9]$/.test(key) && card.options[Number(key) - 1]) this.begin(card, "choice", cx, card.options[Number(key) - 1].id);
    else return false;
    return true;
  }

  editor(t, prefix) {
    const { type, input } = this.draft;
    const row = h_flex().w_full().min_w(0).gap(5).items_center().flex_wrap();
    const button = (id, text, click, primary) => control(t, `${prefix}-${id}`, text, click, primary);
    if (type === "snooze") {
      row.child(button("hour", "1 · 한 시간", cx => this.snooze(false, cx)))
        .child(button("tomorrow", "2 · 내일 9시", cx => this.snooze(true, cx)));
    } else if (type === "retry") {
      const agents = liveAgents(this.draft.card);
      if (!agents.length) row.child("실행 중인 에이전트가 없습니다.");
      for (const agent of agents) {
        const status = statusOf(agent);
        const label = { idle: "대기 중", working: "작업 중", done: "완료", blocked: "막힘" }[status] ?? "상태 미확인";
        const name = [agent.name || agent.program.name, agent.address, label].filter(Boolean).join(" · ");
        row.child(button(agent.address, name, status === "blocked" ? null : cx => this.confirm(cx, agent)));
      }
    } else {
      if (input) row.child(Input.new(input).flex_1().min_w(80).h(28).px(6).rounded(5).bg(t.background).border_1().border_color(t.input));
      const label = type === "dismiss" ? "제외 확정" : type === "action" ? "해결 확정" : "답변 확정";
      row.child(button("submit", label, cx => this.confirm(cx), true));
    }
    return row.child(button("cancel", "취소", cx => this.cancel(cx)));
  }

  render(card, mode, { onTerminal, onNode } = {}) {
    const t = theme(), prefix = `${mode}-${card.key}`;
    const draft = sameQuestion(this.draft?.card, card) ? this.draft : null;
    const editor = draft && draft.type !== "choice" && !this.busy ? this.editor(t, prefix) : null;
    const body = renderDecisionCard(card, {
      deliveryItem: card.answer?.delivery_id ? this.client.deliveryItem(card) : null,
      mode, prefix, selected: draft?.choice ?? null, busy: Boolean(this.busy), editor,
      onSelect: (choice, cx) => this.begin(card, "choice", cx, choice),
      onConfirm: (choice, cx) => {
        if (choice == null) this.begin(card, "action", cx);
        if (sameQuestion(this.draft?.card, card) && this.draft.choice === choice) this.confirm(cx);
      },
      onReply: (card, cx) => this.begin(card, "reply", cx),
      onDismiss: (card, cx) => this.begin(card, "dismiss", cx),
      onSnooze: (card, cx) => this.begin(card, "snooze", cx),
      onRetry: (card, cx) => this.begin(card, "retry", cx),
      onReport: (card, cx) => this.openReport(card, cx),
      onTerminal: onTerminal ?? (recipientFor(card, terminals()) ? terminal : null),
      onUrl: (card, cx) => this.openLink(card, false, cx), onArtifact: (card, cx) => this.openLink(card, true, cx),
    });
    return v_flex().id(`${prefix}-row`).flex_none().min_w(0).gap(5).text_size(12)
      .when(Boolean(onNode), row => row.child(control(t, `${prefix}-node`, card.source.from ? `${card.source.from} · 노드로 이동` : "노드로 이동", onNode)))
      .child(body);
  }
}
