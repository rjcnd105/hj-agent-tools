import { div } from "gpui-kit";
import { h_flex, Textarea, TextareaState, v_flex } from "gpui-base";
import { exec, readTextFile } from "herdr";
import { Scroller, unzoom } from "./scroller.js";
import { CACHE } from "./model.js";
import { chip, highlightFill, label, markdown, renderBlock, tone, typed } from "./blocks.js";
import { headAnchorId, isHeadAnchor } from "./comments-model.js";
import { BODY_MAX, fitOverview, overviewOrder, OVERVIEW_MAX, picturePath, sectionTarget, SIDE_BY_SIDE, stepTarget, tocBadges, viewArgs } from "./view-model.js";
import { Comments, GUTTER, SHEET_BREAK, SIDEBAR } from "./comments.js";
import { extractSourceLinks, isBlockedExecutable, isPathInside, openLocalCommand, resolveLinkTarget, sectionRole } from "./links.js";
import { validReport } from "./report-schema.js";

const OVERVIEW = "artifact-overview";
const BODY_DIVIDER_HEIGHT = 24;
const stop = (_e, cx) => cx.stop_propagation();
const statusColor = (t, status) => ({ done: tone(t, "+"), blocked: tone(t, "?"), "needs-decision": t.accent })[status] ?? t.muted;
const titleNumber = (n) => String(n).padStart(2, "0");

async function readReport(location, id, home) {
  const out = await exec(location.cli, viewArgs(location.store, `${home}/${CACHE}`, id), { timeout: 10000 });
  if (out.code !== 0) throw new Error(out.stderr.trim() || `ade exited ${out.code}`);
  const model = JSON.parse(out.stdout);
  if (typeof model?.schema === "number" && model.schema !== 1) return { update: true, version: model.version };
  if (!validReport(model, id)) throw new Error("ade 보고서 응답 형식이 올바르지 않습니다");
  const media = model.sections.flatMap((s) => s.blocks.filter((b) => b.kind === "image" || b.kind === "figure"));
  // CLI names only materialized cache files. Decode and paint are separate;
  // a code fallback isn't an image.
  const missing = media.filter((b) => (b.kind === "image" || b.src != null) && !picturePath(b)).length;
  return { model, missing };
}

export class Viewer {
  constructor(row, size, { qa = false, location, delivery, decisionDelivery, inbox, block, focus, reload, go, onSeen, timelineScroll, homeDir = null, platform = "macos", inspectPath = null }) {
    this.row = row;
    this.targetBlock = block;
    this.qa = qa;
    this.homeDir = homeDir;
    this.platform = platform;
    this.inspectPath = inspectPath;
    this.scroll = new Scroller("artifact-report-scroll");
    this.scroll.width = size.width;
    this.scroll.height = size.height;
    this.heights = new Map();
    this.blockHeights = new Map();
    this.headingHeights = new Map();
    this.openAppendices = new Set();
    this.stateFilters = new Map();
    this.formAnswers = {};
    this.persistedFormAnswers = {};
    this.formDirtyFields = new Set();
    this.formFieldRev = new Map();
    this.formSeq = 0;
    this.formDocKey = null;
    this.formSubmitted = false;
    this.formBusy = false;
    this.formNotice = null;
    this.formError = false;
    this.formInputs = new Map();
    this.uiRevision = 0;
    this.linkError = null;
    this.linkNotice = null;
    this.pendingLink = null;
    this.paneWidth = size.width || 960;
    this.step = 0;
    this.onSeen = onSeen;
    this.comments = new Comments({ id: row.id, location, delivery, decisionDelivery, inbox, focus, reload, go, qa, timelineScroll,
      redraw: (cx) => this.notify(cx),
      jump: (block, cx) => this.jumpBlock(block, cx),
      onOpenLink: (url, cx) => this.openLink(url, cx) });
  }

  attach(cx, content) {
    this.content = content;
    cx.notify(content); // Drop any description left from the previous report.
    // Events owned by the retained document can change parent chrome (sidebar,
    // scroll position). Wake the parent task without keeping any callback cx.
    cx.spawn(async (cx) => {
      while (this.content) {
        await new Promise((resume) => { this.wake = resume; });
        if (this.content) cx.notify();
      }
    });
  }

  notify(cx) {
    if (this.wake) this.wake();
    else cx.notify();
  }

  release() {
    this.content = null; // The shell owns the entity for the lifetime of the tab.
    const wake = this.wake;
    this.wake = null;
    wake?.();
    this.comments.release();
    for (const input of this.formInputs.values()) input.release();
    this.formInputs.clear();
    this.request = null;
    this.versionCheck = null;
  }

  syncVersion(location, home, cx, { includeComments = false } = {}) {
    const { store } = location;
    const { id } = this.row;
    if (!store || !/^[a-zA-Z0-9_-]{1,120}$/.test(id)) return;

    // The list may not include this report. Comments and history do not bump its version.
    const defer = (request, comments) => {
      request.includeComments ||= comments;
      request.recheck = (cx) => this.syncVersion(location, home, cx, { includeComments: request.includeComments });
    };
    if (this.request) { defer(this.request, includeComments); return; }
    const check = this.versionCheck = { location, includeComments: includeComments ||
      (this.versionCheck?.location === location && this.versionCheck.includeComments) };
    cx.spawn(async (cx) => {
      let version;
      try {
        const raw = await readTextFile(`${store}/a/${id}/meta.json`);
        version = JSON.parse(raw)?.version;
      } catch { /* Keep the current report if the store is unavailable. */ }
      if (this.versionCheck !== check) return;
      this.versionCheck = null;
      if (!Number.isSafeInteger(version) || version < 1) return;
      const newer = location !== this.dataLocation || version > this.loadedVersion;
      if (!newer && !check.includeComments) return;
      if (newer && this.deferVersion(version)) this.notify(cx);
      else if (this.request) defer(this.request, check.includeComments);
      else this.load(location, home, cx, { expectedVersion: version, preservePin: true });
    });
  }

  deferVersion(version) {
    if (this.comments.editor?.target.kind !== "pin" || !(version > this.loadedVersion)) return false;
    this.pendingVersion = version;
    return true;
  }

  load(location, home, cx, { expectedVersion = 0, preservePin = false } = {}) {
    const request = this.request = {};
    this.error = null;
    this.pendingVersion = null;
    cx.spawn(async (cx) => {
      try {
        const acceptRead = this.comments.beginReportRead();
        const next = await readReport(location, this.row.id, home);
        if (this.request !== request) return;
        const version = next.model?.version ?? next.version ?? expectedVersion;
        // A publish may win the race between reading meta and the CLI view.
        if (!preservePin || !this.deferVersion(version)) {
          const changed = location !== this.dataLocation || next.model?.version !== this.model?.version;
          if (next.model) {
            acceptRead(next.model);
            this.syncFormFromModel(next.model);
          }
          this.data = next;
          this.dataLocation = location;
          this.loadedVersion = version;
          if (changed) {
            this.plan = null;
            // Retained element IDs can report the same size across versions.
            // Keep their measurements until the host reports a different size.
            this.frame = null;
            this.videoError = false;
            this.step = 0;
            this.stepBlock = null;
            if (this.flow === "step") this.comments.limitCursor([]);
            this.scroll.setTop(0);
          }
          if (next.model) this.markSeen(location, next.model.version, cx);
        }
      } catch (error) {
        if (this.request !== request) return;
        this.error = String(error?.message ?? error).trim().split(/\r?\n/, 1)[0];
      }
      this.request = null;
      request.recheck?.(cx);
      this.notify(cx);
    });
    this.notify(cx);
  }

  markSeen(location, version, cx) {
    if (location === this.seen?.location && version <= this.seen.version) return;
    const seen = this.seen = { location, version };
    cx.spawn(async (cx) => {
      try {
        const result = await exec(location.cli, ["--store", location.store, "seen", "--version", String(version), "--", this.row.id],
          { timeout: 5000 });
        if (result.code !== 0) throw new Error("ade seen failed");
        this.onSeen?.(location, cx);
      } catch {
        if (this.seen === seen) this.seen = null;
      }
    });
  }

  get model() { return this.data?.model; }
  get title() { return this.model?.head.title.t ?? this.row.title; }
  get stepSection() { return this.model?.sections[this.step - 1]; }

  geometry() {
    // Keep offsets in continuous reading coordinates, even while a step is shown.
    let y = (this.heights.get(OVERVIEW) ?? 0) + BODY_DIVIDER_HEIGHT;
    return (this.model?.sections ?? []).map((s) => {
      const start = y;
      y += this.heights.get(s.id) ?? 0;
      return { id: s.id, level: s.level, y: start };
    });
  }

  setReading(flow, overview, ruler) {
    if (this.flow !== flow) {
      const geometry = this.geometry();
      const step = this.flow === "scroll" && flow === "step"
        ? geometry.findLastIndex(({ y }) => y <= this.scroll.top + 1) + 1 : this.step;
      this.scrollRestore = flow === "scroll" && this.flow === "step" ? geometry[step - 1]?.y ?? 0 : 0;
      this.step = step;
      this.stepBlock = null;
      if (flow === "step") this.comments.limitCursor(this.stepSection?.blocks ?? []);
    }
    this.flow = flow;
    this.overviewVariant = overview;
    this.ruler = ruler;
  }

  setStep(step, cx) {
    if (step === this.step) return;
    this.step = step;
    this.stepBlock = null;
    this.comments.limitCursor(this.stepSection?.blocks ?? []);
    this.scroll.setTop(0);
    this.notify(cx);
  }

  jump(id, cx) {
    const section = this.model?.sections.find((s) => s.id === id);
    if (section && sectionRole(section) === "appendix" && !this.openAppendices.has(section.id)) {
      this.openAppendices.add(section.id);
      this.uiRevision++;
    }
    const geometry = this.geometry();
    const i = geometry.findIndex((s) => s.id === id);
    if (i < 0) return;
    if (this.flow === "step") this.setStep(i + 1, cx);
    else if (this.scroll.setTop(geometry[i].y)) this.notify(cx);
  }

  // A newly opened document has no measured offsets yet. Reveal the right
  // section first, then scroll once the layout callbacks have supplied them.
  prepareTarget(stepped) {
    const id = this.targetBlock;
    if (!id || this.request) return;
    const index = this.model.sections.findIndex((s) => s.blocks.some((b) => b.id === id));
    if (index < 0) {
      this.targetBlock = null;
      this.linkError = "이 버전에는 연결된 블록이 없습니다.";
      return;
    }
    const section = this.model.sections[index];
    if (sectionRole(section) === "appendix") this.openAppendices.add(section.id);
    if (stepped) this.step = index + 1;
    this.comments.cursor = id;
  }

  revealTarget(stepped, cx) {
    const id = this.targetBlock;
    if (!id || this.request || (!stepped && !this.heights.has(OVERVIEW))) return;
    for (const section of stepped ? [this.stepSection] : this.model.sections) {
      if (!this.heights.has(section.id)) return;
      const index = section.blocks.findIndex((b) => b.id === id);
      if (index < 0) continue;
      if (section.blocks.slice(0, index).some((b) => !this.blockHeights.has(b.id))) return;
      this.targetBlock = null;
      this.jumpBlock(id, cx);
      return;
    }
  }

  jumpBlock(id, cx) {
    if (isHeadAnchor(id)) {
      if (this.flow === "step" && this.step !== 0) this.setStep(0, cx);
      if (this.scroll.setTop(0)) this.notify(cx);
      return;
    }
    const section = this.model?.sections.find((s) => s.blocks.some((b) => b.id === id));
    if (section && sectionRole(section) === "appendix" && !this.openAppendices.has(section.id)) {
      this.openAppendices.add(section.id);
      this.uiRevision++;
    }
    const sectionY = section && this.geometry().find((s) => s.id === section.id)?.y;
    if (sectionY == null) return;
    const step = this.flow === "step";
    if (step) {
      const target = this.model.sections.indexOf(section) + 1;
      if (target !== this.step) {
        this.setStep(target, cx);
        const h = this.heights.get(section.id);
        if (h) this.scroll.measure([Math.max(h, this.scroll.height, 1)]);
        else { this.stepBlock = id; return; }
      }
    }
    let y = (step ? 0 : sectionY) + 17 + (section.title ? (this.headingHeights.get(section.id) ?? 22) + 12 : 0);
    for (const block of section.blocks) {
      if (block.id === id) break;
      y += (this.blockHeights.get(block.id) ?? 32) + 12;
    }
    if (this.scroll.setTop(y)) this.notify(cx);
  }

  syncFormFromModel(model) {
    const docKey = model ? `${model.id}@${model.version}` : null;
    const state = model?.form;
    const saved = { ...(state?.answers ?? {}) };
    this.persistedFormAnswers = saved;
    if (this.formDocKey !== docKey) {
      this.formDocKey = docKey;
      this.formDirtyFields.clear();
      this.formFieldRev.clear();
      this.formBusy = false;
      this.formNotice = null;
      this.formError = false;
      this.formFocused = null;
      this.formAnswers = { ...saved };
      for (const input of this.formInputs.values()) input.release();
      this.formInputs.clear();
    } else {
      const merged = { ...saved };
      for (const name of this.formDirtyFields) {
        if (Object.prototype.hasOwnProperty.call(this.formAnswers, name)) merged[name] = this.formAnswers[name];
      }
      this.formAnswers = merged;
    }
    this.formSubmitted = Boolean(state?.submitted_ms) && this.formDirtyFields.size === 0;
    // Pre-create TextareaState instances outside render() (GPUI forbids TextareaState.new during render).
    for (const section of model?.sections ?? []) {
      for (const block of section.blocks ?? []) {
        if (block.kind !== "form") continue;
        for (const field of block.fields ?? []) {
          if (field.kind !== "field" || this.formInputs.has(field.name)) continue;
          const value = typeof this.formAnswers[field.name] === "string" ? this.formAnswers[field.name] : "";
          const input = TextareaState.new({ rows: 2, placeholder: field.placeholder ?? "내용을 입력해 주세요", value });
          input.set_auto_grow(2, 4);
          input.on("focus", () => { this.formFocused = input; });
          input.on("blur", () => { if (this.formFocused === input) this.formFocused = null; });
          input.on("change", (_e, cx) => {
            this.formFocused = input;
            this.formDirtyFields.add(field.name);
            this.formFieldRev.set(field.name, (this.formFieldRev.get(field.name) ?? 0) + 1);
            this.formAnswers = { ...this.formAnswers, [field.name]: input.value() };
            this.formSubmitted = false;
            this.formNotice = null;
            this.formError = false;
            this.uiRevision++;
            this.notify(cx);
          });
          this.formInputs.set(field.name, input);
        }
      }
    }
    for (const [name, input] of this.formInputs) {
      if (this.formDirtyFields.has(name)) continue;
      const val = typeof this.formAnswers[name] === "string" ? this.formAnswers[name] : "";
      if (input.value() !== val) input.set_value(val);
    }
  }

  formInput(name) {
    return this.formInputs.get(name) ?? null;
  }

  persistForm(entries, cx, { submit = false, touched = [] } = {}) {
    if (this.formBusy) return;
    const location = this.dataLocation ?? this.comments.location;
    if (!location) {
      this.formAnswers = { ...this.persistedFormAnswers };
      this.formError = true;
      this.formNotice = "저장소 연결 정보를 찾을 수 없어 응답을 저장하지 못했습니다";
      this.uiRevision++;
      this.notify(cx);
      return;
    }
    const docKey = this.formDocKey;
    const artifactId = this.row.id;
    const seq = ++this.formSeq;
    // An answer on another screen replaces this.data without changing the form.
    const current = () => !this.comments.closed && this.formDocKey === docKey && this.formSeq === seq;
    const sentSet = new Set(touched);
    const sentRevs = new Map(touched.map((k) => [k, this.formFieldRev.get(k) ?? 0]));
    this.formBusy = true;
    this.formError = false;
    this.formNotice = null;
    const args = ["--store", location.store, "fill", "--json"];
    if (submit) args.push("--submit");
    args.push("--", artifactId, ...entries);
    cx.spawn(async (cx) => {
      try {
        const out = await exec(location.cli, args, { timeout: 10000 });
        if (out.code !== 0) throw new Error(out.stderr.trim() || `ade fill exited ${out.code}`);
        const state = JSON.parse(out.stdout);
        if (!current()) return;
        const saved = { ...(state?.answers ?? {}) };
        this.persistedFormAnswers = saved;
        // Only clear dirty flags for fields that were NOT edited again while this request was in flight!
        for (const k of sentSet) {
          if ((this.formFieldRev.get(k) ?? 0) === sentRevs.get(k)) this.formDirtyFields.delete(k);
        }
        // Preserve any concurrent local text edits made while the CLI request was in flight.
        const merged = { ...saved };
        for (const k of this.formDirtyFields) {
          if (Object.prototype.hasOwnProperty.call(this.formAnswers, k)) merged[k] = this.formAnswers[k];
        }
        this.formAnswers = merged;
        this.formSubmitted = Boolean(state?.submitted_ms) && this.formDirtyFields.size === 0;
        this.formNotice = submit
          ? (this.formDirtyFields.size === 0 ? "응답이 로컬에 저장됐습니다 ✓" : "저장 도중 수정된 내용이 있습니다. 다시 제출해 주세요.")
          : null;
      } catch (error) {
        if (!current()) return;
        // Revert optimistic choice/check clicks only; preserve unsaved textarea edits so retry matches what is on screen.
        const reverted = { ...this.formAnswers };
        for (const k of sentSet) {
          if (this.formInputs.has(k) || (this.formFieldRev.get(k) ?? 0) !== sentRevs.get(k)) continue;
          if (Object.prototype.hasOwnProperty.call(this.persistedFormAnswers, k)) reverted[k] = this.persistedFormAnswers[k];
          else delete reverted[k];
        }
        this.formAnswers = reverted;
        this.formError = true;
        this.formNotice = `응답을 저장하지 못했습니다 · ${String(error?.message ?? error).trim().split(/\r?\n/, 1)[0]}`;
      } finally {
        if (current()) {
          this.formBusy = false;
          this.uiRevision++;
          this.notify(cx);
        }
      }
    });
    this.uiRevision++;
    this.notify(cx);
  }

  formCard() {
    return this.model?.decisions?.find((card) => card.kind === "form");
  }

  deliverForm(cx) {
    const card = this.formCard();
    if (!card || this.formBusy || !this.formSubmitted) return;
    const docKey = this.formDocKey, seq = ++this.formSeq;
    this.formBusy = true;
    this.formError = false;
    this.uiRevision++;
    this.notify(cx);
    cx.spawn(async (cx) => {
      try {
        const { inbox, choice } = this.comments;
        const previous = inbox.snapshot().cards.find((c) => c.key === card.key) ?? card;
        const result = await inbox.deliverForm(card, cx, choice?.recipient);
        if (this.formDocKey !== docKey || this.formSeq !== seq || !this.formSubmitted || this.comments.closed) return;
        // 'already' identifies the saved feedback, not a successful delivery.
        // Never reroute an answer saved by another viewer while this click was in flight.
        const saved = inbox.snapshot().cards.find((c) => c.key === card.key && c.answer?.delivery_id === result.delivery_id);
        const action = this.comments.answerAction(saved);
        if (result.already && choice?.recipient && previous.answer?.delivery_id === result.delivery_id && action.retry === "select") {
          await inbox.retry(saved, choice.recipient, cx);
          this.formNotice = "응답 전달을 다시 요청했습니다";
        } else {
          this.formNotice = !choice?.recipient && action.retry ? "전달 대기 · 히스토리에서 수신자를 선택하세요" : action.reason ?? {
            delivered: "이미 전달됨", claimed: "보내는 중…", sent: "전달 확인 중",
            unclaimed: "전달 대기",
          }[saved?.answer.delivery?.state] ?? "전달 상태 확인 중";
        }
      } catch (error) {
        if (this.formDocKey === docKey && this.formSeq === seq) {
          this.formError = true;
          this.formNotice = `응답을 전달하지 못했습니다 · ${String(error?.message ?? error).split(/\r?\n/, 1)[0]}`;
        }
      } finally {
        if (this.formDocKey === docKey && this.formSeq === seq && !this.comments.closed) {
          this.formBusy = false;
          this.uiRevision++;
          this.notify(cx);
        }
      }
    });
  }

  formController() {
    return {
      Textarea,
      answers: this.formAnswers,
      submitted: this.formSubmitted,
      busy: this.formBusy,
      notice: this.formNotice,
      error: this.formError,
      canDeliver: Boolean(this.formCard()) && !this.formBusy,
      textInput: (name) => this.formInput(name),
      onFocusText: (name) => { const input = this.formInputs.get(name); if (input) this.formFocused = input; },
      onChoose: (name, value, cx) => {
        if (this.formBusy) return;
        this.formAnswers = { ...this.formAnswers, [name]: value };
        this.formSubmitted = false;
        this.persistForm([`${name}=${value}`], cx, { touched: [name] });
      },
      onToggleBool: (name, value, cx) => {
        if (this.formBusy) return;
        this.formAnswers = { ...this.formAnswers, [name]: value };
        this.formSubmitted = false;
        this.persistForm([`${name}=${value}`], cx, { touched: [name] });
      },
      onToggleMulti: (name, value, cx) => {
        if (this.formBusy) return;
        const prev = Array.isArray(this.formAnswers[name]) ? this.formAnswers[name] : [];
        const next = prev.includes(value) ? prev.filter((v) => v !== value) : [...prev, value];
        this.formAnswers = { ...this.formAnswers, [name]: next };
        this.formSubmitted = false;
        this.persistForm([`${name}=${next.join(",")}`], cx, { touched: [name] });
      },
      onSubmit: (block, cx) => {
        if (this.formBusy) return;
        const touched = [];
        const entries = (block.fields ?? []).map((f) => {
          touched.push(f.name);
          const raw = f.kind === "field" ? (this.formInputs.get(f.name)?.value() ?? this.formAnswers[f.name] ?? "")
            : this.formAnswers[f.name];
          const val = Array.isArray(raw) ? raw.join(",") : String(raw ?? "").replace(/\r\n?/g, "\n").trim();
          return `${f.name}=${val}`;
        });
        this.persistForm(entries, cx, { submit: true, touched });
      },
      onDeliver: (_block, cx) => this.deliverForm(cx),
    };
  }

  toggleAppendix(sectionId, cx) {
    if (this.openAppendices.has(sectionId)) this.openAppendices.delete(sectionId);
    else this.openAppendices.add(sectionId);
    this.uiRevision++;
    this.notify(cx);
  }

  toggleStateFilter(blockId, groupIndex, cx) {
    if (groupIndex == null) this.stateFilters.delete(blockId);
    else this.stateFilters.set(blockId, groupIndex);
    this.uiRevision++;
    this.notify(cx);
  }

  async verifyLocalPath(path, cwd) {
    if (this.inspectPath) return this.inspectPath(path, cwd);
    if (this.platform === "windows") return { realPath: path, realCwd: cwd, isRegularFile: false, mode: null, verified: false };
    const realpathBin = this.platform === "macos" ? "/bin/realpath" : "realpath";
    const rp = await exec(realpathBin, ["--", path], { timeout: 3000 }).catch(() => null);
    if (!rp || rp.code !== 0 || !rp.stdout?.trim()) {
      return { realPath: path, realCwd: null, isRegularFile: false, mode: null, verified: false };
    }
    const realPath = rp.stdout.trim();
    let realCwd = null;
    if (cwd) {
      const rc = await exec(realpathBin, ["--", cwd], { timeout: 3000 }).catch(() => null);
      if (rc?.code === 0 && rc.stdout?.trim()) realCwd = rc.stdout.trim();
    }
    const statArgs = this.platform === "macos" ? ["-f", "%HT|%Op", realPath] : ["-c", "%F|%a", realPath];
    const st = await exec(this.platform === "macos" ? "/usr/bin/stat" : "stat", statArgs, { timeout: 3000 }).catch(() => null);
    let isRegularFile = false, mode = null;
    if (st?.code === 0 && st.stdout?.trim()) {
      const [kind, octal] = st.stdout.trim().split("|");
      isRegularFile = /regular file/i.test(kind ?? "");
      const parsed = Number.parseInt(octal ?? "", 8);
      if (Number.isFinite(parsed)) mode = parsed;
    }
    return { realPath, realCwd, isRegularFile, mode, verified: Boolean(st?.code === 0) };
  }

  openLink(rawUrl, cx, { confirmed = false, background = false } = {}) {
    const target = resolveLinkTarget(rawUrl, { cwd: this.model?.author?.cwd ?? null, homeDir: this.homeDir });
    this.linkError = null;
    this.linkNotice = null;
    this.pendingLink = null;
    if (target.kind === "blocked") {
      this.linkError = target.reason;
      this.notify(cx);
      return;
    }
    if (target.kind === "anchor") {
      const frag = target.fragment.toLowerCase();
      const match = this.model?.sections.find((s) => s.id.toLowerCase() === frag ||
        (s.title?.t ?? "").trim().toLowerCase().replace(/\s+/g, "-") === frag);
      if (match) this.jump(match.id, cx);
      return;
    }
    if (target.kind === "web") {
      try {
        if (typeof cx?.open_url === "function") cx.open_url(target.url);
        else throw new Error("open_url unavailable");
      } catch {
        this.linkError = `링크를 열지 못했습니다 · ${target.url}`;
        this.notify(cx);
      }
      return;
    }
    const data = this.data;
    const cwd = this.model?.author?.cwd ?? null;
    cx.spawn(async (cx) => {
      const info = await this.verifyLocalPath(target.path, cwd);
      if (this.data !== data) return;
      const openPath = info.realPath || target.path;
      if (isBlockedExecutable(openPath, info)) {
        this.linkError = "실행 파일은 링크로 직접 열 수 없습니다";
        this.notify(cx);
        return;
      }
      const reallyInside = info.verified && isPathInside(openPath, info.realCwd);
      if (!reallyInside && !confirmed) {
        this.pendingLink = { rawUrl, target: { ...target, path: openPath, inWorkspace: false }, background };
        this.notify(cx);
        return;
      }
      const { cmd, args } = openLocalCommand(this.platform, openPath, { background });
      let failed = null;
      try {
        const out = await exec(cmd, args, { timeout: 10000 });
        if (out.code !== 0) failed = `파일을 열지 못했습니다 · ${target.display}`;
      } catch {
        failed = `파일을 열지 못했습니다 · ${target.display}`;
      }
      if (this.data !== data) return;
      if (this.linkError !== failed) {
        this.linkError = failed;
        this.notify(cx);
      }
    });
  }

  copyLink(rawUrl, cx) {
    this.linkError = null;
    try {
      if (typeof cx?.write_to_clipboard === "function") {
        cx.write_to_clipboard(rawUrl);
        this.linkNotice = `링크 주소를 복사했습니다 · ${rawUrl}`;
        this.notify(cx);
      }
    } catch { /* ignore clipboard errors */ }
  }

  textFocused() {
    return Boolean(this.comments.focused || this.formFocused);
  }

  move(key, cx) {
    if (key === "escape" && this.pendingLink) {
      this.pendingLink = null;
      this.notify(cx);
      return true;
    }
    if (this.formFocused) {
      if (key === "escape") {
        this.formFocused.blur();
        this.formFocused = null;
        this.comments.focus();
        this.notify(cx);
        return true;
      }
      return false;
    }
    const blocks = this.flow === "step" ? this.stepSection?.blocks ?? [] : undefined;
    if (this.comments.key(key, cx, blocks)) return true;
    if (this.comments.focused) return false;
    if (this.flow === "step" && this.model) {
      const target = stepTarget(this.model.sections, this.step, key);
      if (target != null) { this.setStep(target, cx); return true; }
    }
    if (key === "cmd-up" || key === "cmd-down" || key === "pageup" || key === "pagedown") {
      const y = key === "cmd-up" ? 0 : key === "cmd-down" ? this.scroll.max() :
        this.scroll.top + (key === "pageup" ? -1 : 1) * this.scroll.height;
      if (this.scroll.setTop(y)) this.notify(cx);
      return true;
    }
    if (!/^(?:[0-5]|alt-up|alt-down)$/.test(key)) return false;
    if (!this.model) return true;
    const y = sectionTarget(this.geometry(), this.scroll.top, key);
    if (y != null && this.scroll.setTop(y)) this.notify(cx);
    return true;
  }

  qaComments(command, cx) {
    if (!this.qa || !this.model || !this.comments.projection) return;
    const c = this.comments;
    const block = c.blocks.find((b) => (b.rows?.length || b.opts?.length) && b.kind !== "prose");
    if (command === "qa-comments-choose") c.choose(c.lastOptions.find((option) => !option.disabled), cx);
    else if (command === "qa-comments-row" && block) {
      this.jumpBlock(block.id, cx);
      c.addPin(block.id, 0, cx);
      c.editor.input.set_value("QA: 다시 발행한 뒤에도 이 행에 핀이 남는지 확인합니다.");
      c.change(c.editor, cx);
      c.submit(c.editor, cx);
    } else if (command === "qa-comments-prompt" && block) {
      this.jumpBlock(block.id, cx);
      c.pinPrompt(block.id, "근거", cx);
    } else if (command === "qa-comments-draft") {
      c.feedbackFocus(cx);
      c.feedback.input.set_value("QA: Herdr를 다시 시작한 뒤에도 초안이 남는지 확인합니다.");
      c.change(c.feedback, cx);
    } else if (command === "qa-comments-open") c.feedbackFocus(cx);
    else if (command === "qa-comments-close") c.closeSidebar(cx);
    else if (command === "qa-comments-next-pin") c.key("n", cx);
    else if (command === "qa-comments-retry") {
      const failed = c.dump().delivery.find(({ retry }) => retry);
      if (failed) c.retry(failed, cx);
    }
  }

  qaHistory(command, cx) {
    if (this.qa && this.model && this.comments.history) this.comments.qaHistory(command, cx);
  }

  dump() {
    return {
      schema: this.model?.schema ?? null, version: this.model?.version ?? null, viewer_error: this.error ?? null,
      scroll_y: this.scroll.top, sections: this.geometry(), pane_height: this.scroll.height,
      pane_width: this.paneWidth, reading_flow: this.flow, reading_ruler: this.ruler,
      reading_step: this.flow === "step" ? this.step : null, overview_variant: this.overviewVariant,
      overview_height: this.heights.get(OVERVIEW) ?? null, overview_folded: this.plan?.fit.folded ?? [],
      overview_blocks: this.plan?.fit.groups.flatMap((g) => g.blocks.map(({ block, mode, todo }) =>
        ({ id: block.id, mode, todo: todo?.id ?? null }))) ?? [],
      images: { missing: this.data?.missing ?? null }, blocks_drawn: this.blocksDrawn ?? {},
      frame: this.frame ?? null,
      ...this.comments.dump(),
    };
  }

  syncPlan(width, height) {
    const variant = this.overviewVariant;
    if (width === this.plan?.width && height === this.plan.height && variant === this.plan.variant) return;
    this.plan = { width, height, variant, fit: fitOverview(this.model, width, height, 0, variant) };
  }

  measure(id, height, cx) {
    const h = unzoom(height);
    const previous = this.heights.get(id);
    if (h === previous) return;
    this.heights.set(id, h);
    if (id === OVERVIEW && this.plan.variant !== "leads" && !this.comments?.hasHeaderUi?.() &&
        h > this.plan.height + 1 && this.plan.fit.groups.some((g) => g.blocks.length)) {
      this.plan.fit = fitOverview(this.model, this.plan.width, this.plan.height, this.plan.fit.folded.length + 1, this.plan.variant);
    }
    if (this.stepBlock && id === this.stepSection?.id) {
      const block = this.stepBlock;
      this.stepBlock = null;
      this.scroll.measure([Math.max(h, this.scroll.height, 1)]);
      this.jumpBlock(block, cx);
    }
    this.notify(cx);
  }

  overview(t, width, { stepped = false } = {}) {
    const { head } = this.model;
    const comments = this.comments;
    const onOpenLink = (url, cx) => this.openLink(url, cx);
    const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.surface;
    const callout = (caption, body, color) => h_flex().gap(8).items_start().min_w(0)
      .child(label(caption, color, 11).font_semibold().flex_none())
      .child(div().flex_1().min_w(0).child(body));
    // Render selectable header statements so readers can drag-select any phrase
    // (e.g. a term inside the hero verdict) and ask, comment, or highlight directly.
    const headSelectable = (field, value, style) => {
      const id = headAnchorId(field);
      const hb = { id, kind: "head", md: value.t };
      const view = markdown(value.t, value.marks, `${OVERVIEW}-${field}-md`, t, {
        ...style, color: tone(t, value.m) ?? style.color ?? t.foreground,
        selectable: true, onOpenLink,
      });
      view.on_selection_change((selection, cx) => comments.onSelection(hb, selection, cx));
      for (const item of comments.highlights(id)) {
        const fill = item.kind === "highlight" ? highlightFill(t.ansi3, t.selected) : t.selected;
        view.highlight_range(item.start, item.end, fill);
      }
      return value.tag ? v_flex().gap(4).child(view).child(chip(value.tag, t, tone(t, value.tag))) : view;
    };
    const headDecorated = (field, node) => comments.decorate(t, headAnchorId(field), null, node, { hidePrompts: true });
    const view = v_flex().w(width).max_w(width).min_w(0).gap(10)
      .child(h_flex().items_start().gap(8)
        .child(chip(head.status_label, t, statusColor(t, head.status)).font_semibold().flex_none())
        .child(div().min_w(0).flex_1().child(typed(head.title, `${OVERVIEW}-title`, t, { size: 15, weight: 600, onOpenLink }))));
    const order = overviewOrder(this.plan.variant);
    for (const part of order.slice(0, order.indexOf("sections"))) {
      // Tier 2 (context): goal stays above verdict by contract, styled quietly so verdict leads visually.
      if (part === "goal" && head.goal) view.child(headDecorated("goal", callout("목표",
        headSelectable("goal", head.goal, { size: 12, color: t.muted }), t.dim)
        .pl(8).border_l_2().border_color(t.border)));
      // Tier 1 (hero): verdict owns the screen through size, contrast, and breathing room.
      if (part === "verdict") view.child(headDecorated("verdict", div().py(2).child(
        headSelectable("verdict", head.verdict, { size: 22, weight: 600 }))));
      // Tier 1 (action): ask sits in a lifted accent card with a solid badge.
      if (part === "ask") view.child(head.ask
        ? headDecorated("ask", h_flex().gap(8).items_start().min_w(0).px(12).py(9).rounded(6)
          .border_1().border_color(t.accent).bg(t.raised)
          .child(label("할 일", solidFg, 11).font_semibold().px(6).rounded(4).bg(solidBg).flex_none())
          .child(div().flex_1().min_w(0).child(headSelectable("ask", head.ask, { size: 13, weight: 600 }))))
        : label("할 일 없음", t.dim, 12));
      // Tier 2 (caveat): risk and open-unknown cue sit directly beneath verdict/ask so qualifiers are never missed.
      if (part === "risk" && head.risk) view.child(headDecorated("risk", callout("결론이 달라질 수 있는 조건",
        headSelectable("risk", head.risk, { size: 12, color: t.muted }), tone(t, "?"))
        .px(10).py(6).rounded(5).bg(t.raised).border_l_2().border_color(tone(t, "?"))));
      if (part === "risk" && !head.risk && head.gaps.length > 0 && order.includes("gaps")) {
        view.child(callout("아직 확인하지 못한 사항",
          label(`${head.gaps.length}건 · 아래에서 확인하세요`, t.muted, 12), tone(t, "?"))
          .px(10).py(6).rounded(5).bg(t.raised).border_l_2().border_color(tone(t, "?")));
      }
    }
    const sectionMap = new Map((this.model.sections ?? []).map((s) => [s.id, s]));
    const decisionState = (blockId) => comments.history?.decisionByBlock?.get(blockId)?.state;
    const renderTocChip = (badge) => {
      if (badge.tone === "accent") {
        return label(badge.text, t.accent, 11).font_semibold().px(6).py(1).rounded(4)
          .bg(t.surface).border_1().border_color(t.accent).flex_none();
      }
      if (badge.tone === "ok") {
        const ok = tone(t, "+") ?? t.accent;
        return label(badge.text, ok, 11).font_semibold().px(6).py(1).rounded(4)
          .bg(t.surface).border_1().border_color(ok).flex_none();
      }
      if (badge.tone === "warn" || badge.tone === "bad") {
        const c = tone(t, badge.tone === "bad" ? "!" : "?") ?? t.muted;
        return label(badge.text, c, 11).font_semibold().px(6).py(1).rounded(4)
          .bg(t.surface).border_1().border_color(c).flex_none();
      }
      return label(badge.text, t.dim, 11).px(5).py(1).rounded(4).bg(t.surface).flex_none();
    };
    if (!stepped) {
      // In scroll mode, avoid duplicating full body blocks above the body; render a crisp clickable TOC
      // with right-aligned action/status micro-badges (e.g. `결정 필요 1`, `미확인 1`, `응답 필요`).
      if (this.plan.fit.groups.length > 0) {
        const toc = v_flex().id(`${OVERVIEW}-toc`).min_w(0).p(8).gap(2).rounded(8)
          .bg(t.raised).border_1().border_color(t.border)
          .child(h_flex().px(6).pb(4).items_center().justify_between()
            .child(label("목차", t.muted, 11).font_semibold())
            .child(label("항목을 누르면 본문으로 이동합니다", t.dim, 11)));
        for (const [i, g] of this.plan.fit.groups.entries()) {
          const badges = tocBadges(sectionMap.get(g.section), { decisionState, formSubmitted: this.formSubmitted });
          toc.child(h_flex().id(`${OVERVIEW}-jump-${g.section}`).gap(8).items_center().px(6).py(5).rounded(5).cursor_pointer()
            .hover((s) => s.bg(t.hover)).on_mouse_down("left", stop).on_click((_e, cx) => this.jump(g.section, cx))
            .child(label(titleNumber(i + 1), t.accent, 11).font_semibold().w(20).flex_none())
            .child(div().flex_1().min_w(0).child(label(g.title?.t ?? "", t.foreground, 13).font_medium().truncate()))
            .children(badges.map(renderTocChip))
            .child(label("›", t.dim, 12).flex_none()));
        }
        view.child(toc);
      }
    } else {
      view.child(div().h(1).w_full().bg(t.border));
      const options = {
        prefix: OVERVIEW, t, width, overview: true, onOpenLink, form: this.formController(),
        decisionAction: (block, row) => comments.decisionAction?.(block, row) ?? null,
      };
      const leads = this.plan.variant === "leads";
      for (const [i, g] of this.plan.fit.groups.entries()) {
        const badges = tocBadges(sectionMap.get(g.section), { decisionState, formSubmitted: this.formSubmitted });
        const group = v_flex().gap(4).min_w(0)
          .child(h_flex().id(`${OVERVIEW}-jump-${g.section}`).gap(8).items_center().px(4).py(3).rounded(5).cursor_pointer()
            .hover((s) => s.bg(t.hover)).on_mouse_down("left", stop).on_click((_e, cx) => this.jump(g.section, cx))
            .child(label(titleNumber(i + 1), t.accent, 11).font_semibold().w(20).flex_none())
            .child(div().flex_1().min_w(0).when(leads, (e) => e.h(20).overflow_hidden())
              .child(typed(leads ? g.lead ?? g.title : g.title, `${OVERVIEW}-title-${g.section}`, t,
                { size: leads ? 13 : 14, weight: leads ? 400 : 600, onOpenLink })))
            .children(badges.map(renderTocChip))
            .when(leads && Boolean(g.lead), (e) => e.tooltip(g.lead.t)));
        if (!leads && !g.blocks.length && g.lead) group.child(div().pl(32)
          .child(typed(g.lead, `${OVERVIEW}-lead-${g.section}`, t, { size: 12, color: t.muted, onOpenLink })));
        for (const { block, mode, todo } of g.blocks) {
          if (!todo) group.child(renderBlock(block, { ...options, mode }));
          else if (width >= SIDE_BY_SIDE) {
            const side = Math.floor((width - 12) * 0.38), primary = width - 12 - side;
            group.child(h_flex().gap(12).items_start()
              .child(div().w(primary).flex_none().child(renderBlock(block, { ...options, width: primary, mode })))
              .child(div().w(side).flex_none().child(renderBlock(todo, { ...options, width: side, mode: "compact" }))));
          } else group.child(renderBlock(block, { ...options, mode }))
            .child(renderBlock(todo, { ...options, mode: "compact" }));
        }
        view.child(group);
      }
    }
    if (order.includes("gaps") && head.gaps.length) {
      const items = (width >= SIDE_BY_SIDE ? h_flex() : v_flex()).gap(8).items_start();
      head.gaps.forEach((g, i) => items.child(h_flex().gap(4).min_w(0)
        .when(width >= SIDE_BY_SIDE, (e) => e.flex_1()).child(label("•", tone(t, "?"), 11))
        .child(div().flex_1().min_w(0).child(typed(g, `${OVERVIEW}-gap-${i}`, t, { size: 12, color: t.muted, onOpenLink })))));
      view.child(v_flex().p(10).gap(6).rounded(6).bg(t.raised).border_l_2().border_color(tone(t, "?"))
        .child(label(`아직 확인하지 못한 사항  ${head.gaps.length}`, tone(t, "?"), 12).font_semibold()).child(items));
    }
    return v_flex().id(OVERVIEW).w_full().items_center().flex_none().py(14)
      .on_size_change(({ height }, cx) => this.measure(OVERVIEW, height, cx)).child(view);
  }

  openVideo(file, cx) {
    const { data, dataLocation: location } = this;
    if (!location) return;
    cx.spawn(async (cx) => {
      let failed;
      try {
        const out = await exec(location.cli, ["--store", location.store, "open", "--asset", file, "--", this.row.id],
          { timeout: 10000 });
        failed = out.code !== 0;
      } catch { failed = true; }
      if (this.data !== data || this.videoError === failed) return;
      this.videoError = failed;
      this.notify(cx);
    });
  }

  fullSection(section, width, t, index, counts, { stepped = false, findingNumber = null } = {}) {
    const id = `artifact-body-${section.id}`;
    const role = sectionRole(section);
    const onOpenLink = (url, cx) => this.openLink(url, cx);
    const size = (map, key) => ({ height }, cx) => {
      const h = unzoom(height);
      if (h !== map.get(key)) { map.set(key, h); this.notify(cx); }
    };
    const comments = this.comments;
    const hidePrompts = role === "sources";
    const baseOptions = (innerWidth, extra = {}) => ({
      prefix: id, t, width: Math.max(1, innerWidth - GUTTER), rowGutter: GUTTER, ruler: this.ruler,
      decorateRow: (block, row, node) => comments.decorate(t, block, row, node),
      decorateBlock: (block, node) => comments.decorate(t, block.id, null, node, { hidePrompts })
        .on_size_change(size(this.blockHeights, block.id)),
      pinHighlights: (block) => comments.highlights(block),
      onSelection: (block, selection, cx) => comments.onSelection(block, selection, cx),
      onOpenVideo: (file, cx) => this.openVideo(file, cx),
      onOpenLink,
      decisionAction: (block, row) => comments.decisionAction(block, row),
      onToggleStateFilter: (blockId, group, cx) => this.toggleStateFilter(blockId, group, cx),
      form: this.formController(),
      ...extra,
    });
    const renderBlocksInto = (container, innerWidth, extra = {}) => {
      for (const block of section.blocks) {
        const opts = baseOptions(innerWidth, {
          ...extra,
          stateFilter: block.kind === "states" ? this.stateFilters.get(block.id) ?? null : null,
        });
        container.child(renderBlock(block, opts));
        counts[block.kind] = (counts[block.kind] ?? 0) + 1;
      }
    };

    // Tier 3 (sources): compact muted footer card with direct click / Cmd-click source chips.
    if (role === "sources") {
      const links = [];
      const seen = new Set();
      for (const block of section.blocks) {
        if (block.kind !== "prose") continue;
        for (const item of extractSourceLinks(block.md)) {
          if (!seen.has(item.target)) { seen.add(item.target); links.push(item); }
        }
      }
      const box = v_flex().w(width).min_w(0).p(12).gap(8).rounded(8).bg(t.raised).border_1().border_color(t.border)
        .child(h_flex().id(`${id}-heading`).gap(6).items_center().min_w(0)
          .on_size_change(size(this.headingHeights, section.id))
          .child(label(section.title?.t ?? "출처", t.muted, 12).font_semibold())
          .when(links.length > 0, (e) => e.child(label(`링크 ${links.length}개`, t.dim, 11).px(5).rounded(4).bg(t.surface)))
          .child(div().flex_1())
          .when(links.length > 0, (e) => e.child(label("클릭: 열기 · ⌘클릭: 배경에서 열기 · 우클릭: 복사", t.dim, 11))));
      if (links.length > 0) {
        box.child(h_flex().flex_wrap().gap(6).min_w(0).children(links.map((link, i) =>
          h_flex().id(`artifact-source-link-${section.id}-${i}`).gap(4).items_center().px(8).py(4).rounded(5)
            .bg(t.background ?? t.surface).border_1().border_color(t.border).cursor_pointer()
            .hover((s) => s.bg(t.hover ?? t.selected))
            .tooltip(`클릭: 열기 · ⌘클릭: 배경에서 열기 · 우클릭: 주소 복사 · ${link.target}`)
            .on_mouse_down("left", stop)
            .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); this.copyLink(link.target, cx); })
            .on_click((e, cx) => this.openLink(link.target, cx, { background: Boolean(e?.modifiers?.platform) }))
            .child(label(link.label, t.foreground, 12).font_medium())
            .child(label("↗", t.accent, 11).flex_none()))));
      }
      renderBlocksInto(box, Math.max(1, width - 24), { proseSize: 12, proseColor: t.muted });
      return v_flex().id(id).w_full().items_center().flex_none().pt(10).pb(20)
        .on_size_change(({ height }, cx) => this.measure(section.id, height, cx)).child(box);
    }

    // Tier 3 (appendix): collapsed by default so reference details never drown main findings.
    if (role === "appendix") {
      const open = stepped || this.openAppendices.has(section.id);
      const box = v_flex().w(width).min_w(0).rounded(8).bg(t.raised).border_1().border_color(t.border).overflow_hidden()
        .child(h_flex().id(`artifact-appendix-toggle-${section.id}`).gap(8).items_center().px(12).py(9)
          .role("button").cursor_pointer().hover((s) => s.bg(t.hover ?? t.selected))
          .on_size_change(size(this.headingHeights, section.id))
          .on_mouse_down("left", stop).on_click((_e, cx) => this.toggleAppendix(section.id, cx))
          .child(label(`${open ? "▾" : "▸"} 참고 부록`, t.muted, 11).font_semibold().px(6).rounded(4).bg(t.surface).flex_none())
          .child(div().flex_1().min_w(0).child(label(section.title?.t ?? "부록", t.muted, 13).font_semibold().truncate()))
          .child(label(`항목 ${section.blocks.length}개`, t.dim, 11).flex_none())
          .child(label(open ? "접기" : "펼치기", t.accent, 11).font_medium().flex_none()));
      if (open) {
        const inner = v_flex().px(12).pb(12).pt(8).gap(10).min_w(0).border_t_1().border_color(t.border);
        renderBlocksInto(inner, Math.max(1, width - 24), { proseSize: 13, proseColor: t.muted });
        box.child(inner);
      }
      return v_flex().id(id).w_full().items_center().flex_none().pt(8).pb(8)
        .on_size_change(({ height }, cx) => this.measure(section.id, height, cx)).child(box);
    }

    // Tier 1-2 (finding): numbered findings with clear rhythm and visual dominance.
    const view = v_flex().w(width).min_w(0).gap(12).py(18).border_t_1().border_color(t.border);
    if (section.title) view.child(h_flex().id(`${id}-heading`).gap(8).items_start()
      .on_size_change(size(this.headingHeights, section.id))
      .child(label(section.level === 2 ? titleNumber(findingNumber ?? (index + 1)) : "참고", t.accent, 11)
        .font_semibold().px(5).rounded(4).bg(t.raised).flex_none())
      .child(div().flex_1().min_w(0).child(typed(section.title, `${id}-title`, t, { size: 17, weight: 600, onOpenLink }))));
    renderBlocksInto(view, width);
    return v_flex().id(id).w_full().items_center().flex_none()
      .on_size_change(({ height }, cx) => this.measure(section.id, height, cx)).child(view);
  }

  renderContent({ t, width, stepped, selected }) {
    const start = this.qa && !this.frame ? Date.now() : null;
    const counts = {};
    let findingRank = 0;
    const ranks = new Map(this.model.sections.map((s) => [s.id, sectionRole(s) === "finding" ? ++findingRank : null]));
    const report = v_flex().relative().w_full().flex_none()
      .when(!stepped || !selected, (e) => e.child(this.overview(t, width, { stepped })))
      .when(!stepped && this.model.sections.length > 0, (e) => e.child(h_flex().id("artifact-body-divider")
        .w_full().h(BODY_DIVIDER_HEIGHT).flex_none().justify_center()
        .child(h_flex().w(width).px(8).items_center().bg(t.raised)
          .child(label("본문", t.muted, 11).font_semibold()))))
      .children(stepped ? selected ? [this.fullSection(selected, width, t, this.step - 1, counts,
        { stepped: true, findingNumber: ranks.get(selected.id) })] : []
        : this.model.sections.map((s, i) => this.fullSection(s, width, t, i, counts,
          { stepped: false, findingNumber: ranks.get(s.id) })));
    if (this.qa) this.blocksDrawn = counts;
    if (start !== null) {
      const build = Date.now() - start;
      report.child(div().id(`artifact-report-frame-${this.model.version}`).absolute().top(0).left(0).w(1).h(1)
        .on_size_change(() => { this.frame ??= { build_ms: build, layout_callback_ms: Date.now() - start }; }));
    }
    return report;
  }

  renderDocument() {
    return this.model && this.contentInput ? this.renderContent(this.contentInput) : div();
  }

  document(input, section, cx) {
    if (!this.content) return this.renderContent(input);
    const comments = this.comments;
    const recipient = comments.choice?.recipient;
    const key = [this.model, this.plan.fit, input.width, input.stepped, input.selected, section, this.ruler,
      this.uiRevision, comments.renderRevision, comments.deliveryItems, comments.decisionItems, recipient?.address, recipient?.created_ms,
      JSON.stringify([input.t, ...(comments.draftEntries ?? [])])];
    const redraw = !this.contentKey || key.some((value, i) => value !== this.contentKey[i]);
    this.contentKey = key;
    this.contentInput = input;
    if (redraw && !this.contentUpdateQueued) {
      this.contentUpdateQueued = true;
      cx.timer.after(0, (cx) => {
        this.contentUpdateQueued = false;
        if (this.content) cx.notify(this.content);
      });
    }
    return this.content;
  }

  view(t, retry, live, space, cx) {
    if (this.data?.update) return label("ade를 업데이트하세요", t.foreground, 13).p(12);
    if (this.error || !this.model) return h_flex().px(12).py(8).gap(8).items_start()
      .child(label(this.error ? "보고서를 열지 못했습니다" : "보고서 불러오는 중…", this.error ? t.blocked : t.muted))
      .when(Boolean(this.error), (e) => e.child(chip("다시 시도", t, t.accent).id("artifact-view-retry").cursor_pointer()
        .on_click((_e, cx) => retry(cx))));
    const narrow = this.comments.narrow = this.paneWidth < SHEET_BREAK;
    this.comments.update(this.model, narrow);
    this.comments.syncRecipient(live, space, cx);
    const remaining = this.paneWidth - (this.comments.open && !narrow ? SIDEBAR : 0);
    const width = Math.min(BODY_MAX, Math.max(1, remaining - 32));
    const height = this.scroll.height || OVERVIEW_MAX;
    this.syncPlan(width, Math.min(height, OVERVIEW_MAX));
    const stepped = this.flow === "step";
    this.prepareTarget(stepped);
    const selected = stepped ? this.stepSection : null;
    const geometry = stepped ? [] : this.geometry();
    const last = geometry.at(-1);
    // One measured item keeps native Markdown in natural flow. Step mode builds
    // only the current screen; a long section can still scroll within that step.
    this.scroll.measure([last ? last.y + Math.max(height, this.heights.get(last.id) ?? 0)
      : Math.max(1, this.heights.get(selected?.id ?? OVERVIEW) ?? 0)]);
    if (this.scrollRestore != null) {
      this.scroll.setTop(this.scrollRestore);
      this.scrollRestore = null;
    }
    this.revealTarget(stepped, cx);
    const section = geometry.findLast(({ y }) => y <= this.scroll.top + 1)?.id;
    const report = this.document({ t, width, stepped, selected }, section, cx);
    const view = v_flex().min_w(0).min_h(0).flex_1()
      .when(Boolean(this.comments.error), (e) => e.child(label(this.comments.error, t.blocked, 11).px(8)))
      .when(Boolean(this.comments.direct), (e) => e.child(this.comments.directView(t)))
      .when(Boolean(this.pendingLink), (e) => {
        const pending = this.pendingLink;
        const solidBg = t.solid ?? t.accent, solidFg = t.solid_foreground ?? t.surface;
        return e.child(h_flex().gap(8).px(10).py(6).items_center().bg(t.raised).border_b_1().border_color(t.border)
          .child(label(`작업 폴더 바깥 파일 열기 · ${pending.target.path}`, t.foreground, 11).flex_1().truncate())
          .child(div().id("artifact-link-confirm").px(8).py(3).rounded(4).bg(solidBg).text_color(solidFg)
            .text_size(11).font_semibold().cursor_pointer()
            .on_mouse_down("left", stop)
            .on_click((_ev, cx) => this.openLink(pending.rawUrl, cx, { confirmed: true, background: pending.background }))
            .child("열기"))
          .child(chip("취소", t, t.muted).id("artifact-link-cancel").cursor_pointer()
            .on_mouse_down("left", stop)
            .on_click((_ev, cx) => { this.pendingLink = null; this.notify(cx); })));
      })
      .when(Boolean(this.linkError), (e) => e.child(h_flex().gap(8).px(8).py(4).items_center().bg(t.raised)
        .child(label(this.linkError, t.blocked, 11).flex_1())
        .child(chip("닫기", t, t.muted).id("artifact-link-error-close").cursor_pointer()
          .on_click((_e, cx) => { this.linkError = null; this.notify(cx); }))))
      .when(Boolean(this.linkNotice), (e) => e.child(h_flex().gap(8).px(8).py(4).items_center().bg(t.raised)
        .child(label(this.linkNotice, t.muted, 11).flex_1().truncate())
        .child(chip("닫기", t, t.muted).id("artifact-link-notice-close").cursor_pointer()
          .on_click((_e, cx) => { this.linkNotice = null; this.notify(cx); }))))
      .when(this.videoError === true, (e) => e.child(label("동영상을 열지 못했습니다", t.blocked, 11).px(8)))
      .when(Boolean(this.pendingVersion), (e) => e.child(h_flex().gap(8).px(8)
        .child(label(`v${this.pendingVersion} 발행됨 · 핀 초안을 저장하거나 닫은 뒤 불러오세요`, t.muted, 11))
        .child(chip("다시 불러오기", t, t.accent).id("artifact-reload-version").cursor_pointer().on_click((_e, cx) => retry(cx)))))
      .child(this.scroll.view(t, () => report))
      .when(stepped, (e) => {
        const max = this.model.sections.length;
        const arrow = (text, step, tooltip) => chip(text, t, step === this.step ? t.dim : t.muted)
          .when(step !== this.step, (button) => button.id(`artifact-step-${text}`).cursor_pointer()
            .tooltip(tooltip).on_click((_e, cx) => this.setStep(step, cx)));
        return e.child(h_flex().id("artifact-step-marker").flex_none().h(25).gap(8).items_center().justify_center()
          .border_t_1().border_color(t.border)
          .child(arrow("‹", Math.max(0, this.step - 1), "이전 절 (Alt+↑)"))
          .child(label(`${this.step} / ${max}${this.step === 0 ? " · 개요" : ""}`, t.muted, 11))
          .child(arrow("›", Math.min(max, this.step + 1), "다음 절 (Space 또는 Alt+↓)")));
      });
    return h_flex().id("artifact-viewer").relative().flex_1().items_stretch().min_h(0).w_full().overflow_hidden()
      .on_size_change(({ width }, cx) => {
        const actual = unzoom(width);
        if (actual > 0 && this.paneWidth !== actual) { this.paneWidth = actual; this.notify(cx); }
      })
      .child(view).when(this.comments.open, (e) => e.child(this.comments.sidebar(t, narrow ? Math.min(320, this.paneWidth) : SIDEBAR, narrow)));
  }
}
