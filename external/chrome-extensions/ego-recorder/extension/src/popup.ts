import type { RecordingSummary } from "./generated/RecordingSummary";
import { ask, isHostMissing, rpc } from "./messages";

const CONFIRM_RESET_MS = 3000;
const COPIED_RESET_MS = 1500;
const POLL_MS = 1500;
const SPEED_KEY = "speed";
const OPEN_SITES_KEY = "openSites";
/** `max` skips the recorded pauses: each step starts as soon as the page allows. */
const SPEEDS: [value: string, label: string][] = [
  ["1", "1×"],
  ["2", "2×"],
  ["4", "4×"],
  ["max", "최대"],
];

const control = document.querySelector<HTMLElement>("#control")!;
const list = document.querySelector<HTMLUListElement>("#list")!;
const message = document.querySelector<HTMLElement>("#message")!;

/** Which site folders the user left open. The current tab's site opens with the popup regardless. */
const savedSites: Record<string, boolean> = JSON.parse(localStorage.getItem(OPEN_SITES_KEY) ?? "{}");
const openSites = new Map(Object.entries(savedSites));
let tabHost = "";
/** Found in the first list, so closing it afterwards sticks until the popup reopens. */
let currentSite: string | undefined;

function element<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text = ""): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
}

function showError(error: unknown): void {
  const text = error instanceof Error ? error.message : String(error);
  message.hidden = false;
  if (isHostMissing(text)) {
    message.textContent = "네이티브 호스트가 설치되지 않았습니다. 터미널에서 실행하세요: ";
    message.append(element("code", "", "ego-rec install"));
  } else {
    message.textContent = text;
  }
}

function clearError(): void {
  message.hidden = true;
  message.textContent = "";
}

/** `?tab=` lets the E2E open this page in a tab of its own, where the active tab is the page itself. */
async function targetTab(): Promise<number | undefined> {
  const given = new URLSearchParams(location.search).get("tab");
  if (given) return Number(given);
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  return tab?.id;
}

function renderIdle(): void {
  const start = element("button", "primary", "이 탭 녹화 시작");
  start.id = "start";
  start.addEventListener("click", async () => {
    clearError();
    const tabId = await targetTab();
    if (tabId === undefined) return showError(new Error("녹화할 탭을 찾지 못했습니다"));
    const answer = await ask({ to: "start", tabId });
    if (!answer.ok) return showError(new Error(answer.error));
    await refresh();
  });
  control.replaceChildren(start);
}

function renderRecording(): void {
  const goal = element("input", "");
  goal.type = "text";
  goal.id = "goal";
  goal.placeholder = "목표 (선택)";
  goal.setAttribute("aria-label", "목표");
  const stop = element("button", "primary", "중지");
  stop.id = "stop";
  stop.addEventListener("click", async () => {
    clearError();
    stop.disabled = true;
    const answer = await ask({ to: "stop", goal: goal.value.trim() || null });
    if (!answer.ok) showError(new Error(answer.error));
    else if (answer.reply?.type === "error") showError(new Error(answer.reply.message));
    await refresh();
  });
  const status = element("p", "muted", "녹화 중입니다.");
  status.style.margin = "0";
  control.replaceChildren(status, goal, stop);
  goal.focus();
}

function inputChips(item: RecordingSummary): HTMLElement {
  const chips = element("div", "chips");
  for (const field of item.inputs) {
    if (field.present) {
      chips.append(element("span", "chip saved", `${field.label} 저장됨`));
      continue;
    }
    const chip = element("button", "chip missing", `${field.label} 입력 필요`);
    chip.addEventListener("click", () => {
      const keys = item.inputs.filter((i) => !i.present).map((i) => i.key).join(",");
      const url = chrome.runtime.getURL(`input.html?rec=${item.id}&keys=${encodeURIComponent(keys)}`);
      void chrome.tabs.create({ url });
    });
    chips.append(chip);
  }
  return chips;
}

function when(t: number): string {
  return new Date(t).toLocaleString("ko-KR", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

/** A first click arms the button for a few seconds; only a second click acts. */
function confirmTwice(button: HTMLButtonElement, armedLabel: string, act: () => Promise<void>): void {
  const label = button.textContent;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const disarm = () => {
    clearTimeout(timer);
    timer = undefined;
    button.textContent = label;
    button.classList.remove("danger");
  };
  button.addEventListener("click", async () => {
    if (timer === undefined) {
      button.textContent = armedLabel;
      button.classList.add("danger");
      timer = setTimeout(disarm, CONFIRM_RESET_MS);
      return;
    }
    disarm();
    clearError();
    try {
      await act();
    } catch (error) {
      showError(error);
    }
  });
}

function runStatus(item: RecordingSummary): HTMLElement | null {
  const run = item.run;
  if (!run) return null;
  if (run.running) return element("div", "run-status", "실행 중…");
  switch (run.status) {
    case "ok":
      return element("div", "run-status muted", `${when(run.t)} 실행 성공`);
    case "failed":
      return element("div", "run-status error", `${when(run.t)} 실행 실패${run.note ? `: ${run.note}` : ""}`);
    case "unknown":
      return element("div", "run-status error", `${when(run.t)} 결제 결과를 알 수 없습니다. 사이트에서 확인하세요.`);
    case "started":
      return element("div", "run-status error", `${when(run.t)} 실행이 도중에 끊겼습니다. 결제 여부를 확인하세요.`);
  }
}

function speedPicker(): HTMLSelectElement {
  const select = element("select", "speed");
  select.setAttribute("aria-label", "배속");
  select.title = "녹화할 때 단계 사이에 쉰 시간을 이 배속으로 재현합니다";
  for (const [value, label] of SPEEDS) select.append(new Option(label, value));
  select.value = localStorage.getItem(SPEED_KEY) ?? "1";
  select.addEventListener("change", () => {
    localStorage.setItem(SPEED_KEY, select.value);
    for (const other of list.querySelectorAll<HTMLSelectElement>("select.speed")) other.value = select.value;
  });
  return select;
}

function runControls(item: RecordingSummary): HTMLElement[] {
  const running = item.run?.running ?? false;
  const run = element("button", "run", running ? "실행 중…" : "실행");
  run.disabled = running;
  const speed = speedPicker();
  const cutOff = !running && (item.run?.status === "unknown" || item.run?.status === "started");
  const start = async () => {
    run.disabled = true;
    const rate = speed.value === "max" ? null : Number(speed.value);
    try {
      await rpc({ type: "run", rec: item.id, again: cutOff, speed: rate });
    } finally {
      await refreshList();
    }
  };
  if (cutOff) confirmTwice(run, "결제 안 됐으면 다시 눌러 재실행", start);
  else if (item.effect === "pays") confirmTwice(run, "결제 포함 · 다시 눌러 실행", start);
  else if (item.effect === "changes") confirmTwice(run, "변경 포함 · 다시 눌러 실행", start);
  else
    run.addEventListener("click", () => {
      clearError();
      start().catch(showError);
    });
  return [run, speed];
}

function row(item: RecordingSummary): HTMLLIElement {
  const li = element("li", "");
  li.dataset.rec = item.id;
  const steps = item.recording ? "녹화 중" : `${item.steps}단계`;
  li.append(element("div", "title", item.title || item.id), element("div", "muted", `${when(item.created_at)} · ${steps}`));
  if (item.inputs.length > 0) li.append(inputChips(item));
  if (item.recording) return li;
  if (item.script) {
    const script = element("div", "muted script", "연결된 스크립트 ");
    script.title = item.script;
    script.append(element("code", "", item.script.split("/").at(-1) ?? item.script));
    li.append(script);
  }
  const status = runStatus(item);
  if (status) li.append(status);

  const copy = element("button", "copy", "프롬프트 복사");
  copy.addEventListener("click", async () => {
    clearError();
    try {
      const reply = await rpc({ type: "prompt", rec: item.id });
      if (reply.type !== "prompt") throw new Error("unexpected reply");
      await navigator.clipboard.writeText(reply.text);
      copy.textContent = "복사됨";
      setTimeout(() => {
        copy.textContent = "프롬프트 복사";
      }, COPIED_RESET_MS);
    } catch (error) {
      showError(error);
    }
  });

  const remove = element("button", "delete", "삭제");
  remove.disabled = item.run?.running ?? false;
  confirmTwice(remove, "정말 삭제", async () => {
    await rpc({ type: "delete", rec: item.id });
    await refreshList();
  });

  const actions = element("div", "actions");
  actions.append(...runControls(item), copy, remove);
  li.append(actions);
  return li;
}

function siteFolder(site: string, items: RecordingSummary[], open: boolean): HTMLLIElement {
  const li = element("li", "site");
  li.dataset.site = site;
  const details = element("details", "");
  details.open = open;
  let shown = open;
  details.addEventListener("toggle", () => {
    if (details.open === shown) return;
    shown = details.open;
    openSites.set(site, shown);
    savedSites[site] = shown;
    localStorage.setItem(OPEN_SITES_KEY, JSON.stringify(savedSites));
  });
  const busy = items.some((item) => item.recording || item.run?.running);
  const summary = element("summary", "", site || "사이트 없음");
  summary.append(element("span", "muted", ` ${items.length}개${busy ? " · 진행 중" : ""}`));
  const rows = element("ul", "");
  rows.append(...items.map(row));
  details.append(summary, rows);
  li.append(details);
  return li;
}

/**
 * One folder per registrable domain, so `local.` and `renewal-dev.` recordings share `www.`'s.
 * Newest first within a site; the current tab's site leads, then the site recorded most recently.
 */
function siteFolders(items: RecordingSummary[]): HTMLLIElement[] {
  if (currentSite === undefined) {
    currentSite = items.map((item) => item.site).find((site) => site && (tabHost === site || tabHost.endsWith(`.${site}`)));
    if (currentSite !== undefined) openSites.set(currentSite, true);
  }
  const sites = new Map<string, RecordingSummary[]>();
  if (currentSite !== undefined) sites.set(currentSite, []);
  for (const item of items) {
    const site = sites.get(item.site);
    if (site) site.push(item);
    else sites.set(item.site, [item]);
  }
  const folders = [...sites].filter(([, rows]) => rows.length > 0);
  return folders.map(([site, rows]) => siteFolder(site, rows, folders.length === 1 || (openSites.get(site) ?? false)));
}

async function tabHostname(): Promise<string> {
  const tabId = await targetTab();
  const tab = tabId === undefined ? undefined : await chrome.tabs.get(tabId).catch(() => undefined);
  return URL.parse(tab?.url ?? "")?.hostname ?? "";
}

let poll: ReturnType<typeof setTimeout> | undefined;

/** Re-rendering would drop an armed button or close an open speed menu, so it waits for them. */
function busy(): boolean {
  return list.querySelector("button.danger") !== null || document.activeElement instanceof HTMLSelectElement;
}

async function refreshList(): Promise<void> {
  clearTimeout(poll);
  try {
    const reply = await rpc({ type: "list" });
    if (reply.type !== "recordings") return;
    if (busy()) {
      poll = setTimeout(() => void refreshList(), POLL_MS);
      return;
    }
    list.replaceChildren(...siteFolders(reply.items));
    if (reply.items.some((item) => item.run?.running)) poll = setTimeout(() => void refreshList(), POLL_MS);
  } catch (error) {
    showError(error);
  }
}

async function refresh(): Promise<void> {
  const state = await ask({ to: "state" });
  if (state.ok && state.state) renderRecording();
  else renderIdle();
  await refreshList();
}

tabHost = await tabHostname();
void refresh();
