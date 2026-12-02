import type { CaptureEvent } from "./generated/CaptureEvent";
import type { NetEvent } from "./generated/NetEvent";
import type { Reply } from "./generated/Reply";
import type { ReplyBody } from "./generated/ReplyBody";
import type { Request } from "./generated/Request";
import { type ContentMessage, isContentMessage, type PageAnswer, type PageMessage, RECORDING_KEY, TOGGLE_COMMAND } from "./messages";

const HOST = "com.hj.ego_recorder";
const TOGGLE_ERROR_MS = 3000;
const BODY_CAP = 2 * 1024 * 1024;
const NO_BODY_TYPES = new Set(["Image", "Media", "Font", "Stylesheet", "Script"]);
const FLUSH_MS = 250;
const SHOT_DELAY_MS = 150;
const STOP_BODY_WAIT_MS = 1500;
// How long stopping waits for frames to hand over the input they still hold.
const STOP_FLUSH_WAIT_MS = 1000;
const IDLE_DISCONNECT_MS = 3000;
const AUTO_ATTACH = { autoAttach: true, waitForDebuggerOnStart: true, flatten: true };

type Session = chrome.debugger.DebuggerSession;

interface Inflight {
  event: NetEvent;
  hasPostData: boolean;
}

interface Recording {
  rec: string;
  mainTab: number;
  tabs: Set<number>;
  requests: Map<string, Inflight>;
  /** Bodies and history indexes still being read, which stopping waits for. */
  waits: number;
  /** Each tab's history index at its last commit, which the next commit's delta is measured from. */
  entries: Map<number, number>;
  /** Each tab's commits, measured one after another. */
  commits: Map<number, Promise<void>>;
  /** Each worker session's script, which sent what that session requests. */
  workers: Map<string, string>;
  /** Each tab's open dialog, recorded once the user answers it. */
  dialogs: Map<number, { t: number; kind: string; message: string }>;
  queue: CaptureEvent[];
  /** The last viewport each tab reported, so a resize that changes nothing is not stored. */
  viewports: Map<number, string>;
  flushTimer: ReturnType<typeof setTimeout> | null;
  shooting: boolean;
  stopping: boolean;
}

let recording: Recording | null = null;
let port: chrome.runtime.Port | null = null;
let nextId = 1;
let idleTimer: ReturnType<typeof setTimeout> | null = null;
const pending = new Map<number, { resolve: (reply: ReplyBody) => void; reject: (error: Error) => void }>();

function connect(): chrome.runtime.Port {
  if (port) return port;
  const opened = chrome.runtime.connectNative(HOST);
  opened.onMessage.addListener((message: Reply) => {
    pending.get(message.id)?.resolve(message.reply);
    pending.delete(message.id);
    scheduleIdleDisconnect();
  });
  opened.onDisconnect.addListener(() => {
    const reason = chrome.runtime.lastError?.message ?? "native host disconnected";
    port = null;
    for (const waiter of pending.values()) waiter.reject(new Error(reason));
    pending.clear();
    // The host runs its stop pass on EOF, so all that is left is to let go of the tab.
    if (recording) void releaseTabs(recording);
  });
  port = opened;
  return opened;
}

function scheduleIdleDisconnect(): void {
  if (idleTimer) clearTimeout(idleTimer);
  idleTimer = setTimeout(() => {
    if (!recording && pending.size === 0 && port) {
      port.disconnect();
      port = null;
    }
  }, IDLE_DISCONNECT_MS);
}

function call(request: Request): Promise<ReplyBody> {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    connect().postMessage({ id, request });
  });
}

async function hostCall(request: Request): Promise<ReplyBody> {
  const reply = await call(request);
  if (reply.type === "error") throw new Error(reply.message);
  return reply;
}

function send<T = unknown>(session: Session, method: string, params?: object): Promise<T> {
  return chrome.debugger.sendCommand(session, method, params) as Promise<T>;
}

function ignore(): void {}

function enqueue(current: Recording, event: CaptureEvent): void {
  current.queue.push(event);
  current.flushTimer ??= setTimeout(() => flush(current), FLUSH_MS);
}

function flush(current: Recording): void {
  if (current.flushTimer) clearTimeout(current.flushTimer);
  current.flushTimer = null;
  if (current.queue.length === 0) return;
  const events = current.queue;
  current.queue = [];
  call({ type: "events", events }).catch(ignore);
}

function headerList(headers: Record<string, string> | undefined): [string, string][] {
  return Object.entries(headers ?? {});
}

function newInflight(tab: number, top: boolean): Inflight {
  return {
    hasPostData: false,
    event: {
      t: Date.now(),
      tab,
      top,
      method: "",
      url: "",
      resource_type: "",
      req_headers: [],
      post_data: null,
      status: null,
      mime: null,
      res_headers: [],
      body: null,
      body_base64: false,
      truncated: false,
      failed: null,
      initiator: null,
    },
  };
}

/**
 * The script a request started from: the outermost frame of its stack, through async parents, else
 * the worker it ran in. A collector that wraps `fetch` sits on top of the site's own requests, so
 * the top frame would blame it for them.
 */
function initiatorScript(initiator: any, worker: string | undefined): string | null {
  let root: string | null = null;
  for (let stack = initiator?.stack; stack; stack = stack.parent) {
    for (const frame of stack.callFrames ?? []) if (frame.url) root = frame.url;
  }
  return root ?? (worker || null);
}

function capped(text: string, isBase64: boolean): { text: string; truncated: boolean } {
  if (text.length <= BODY_CAP) return { text, truncated: false };
  // A base64 string can only be cut on a 4 character boundary and still decode.
  const end = isBase64 ? BODY_CAP - (BODY_CAP % 4) : BODY_CAP;
  return { text: text.slice(0, end), truncated: true };
}

/** Bodies go in their own batch so a large one cannot delay the action events around it. */
function emitNet(current: Recording, event: NetEvent): void {
  if (event.body) flush(current);
  enqueue(current, { type: "net", ...event });
  if (event.body) flush(current);
}

async function completeRequest(current: Recording, session: Session, requestId: string, key: string, failed: string | null): Promise<void> {
  const inflight = current.requests.get(key);
  if (!inflight) return;
  current.requests.delete(key);
  const { event } = inflight;
  event.failed = failed;
  current.waits += 1;
  try {
    if (inflight.hasPostData && event.post_data === null) {
      const posted = await send<{ postData: string }>(session, "Network.getRequestPostData", { requestId }).catch(() => null);
      if (posted) event.post_data = capped(posted.postData, false).text;
    }
    if (!failed && !NO_BODY_TYPES.has(event.resource_type)) {
      const body = await send<{ body: string; base64Encoded: boolean }>(session, "Network.getResponseBody", { requestId }).catch(() => null);
      if (body) {
        const cut = capped(body.body, body.base64Encoded);
        event.body = cut.text;
        event.body_base64 = body.base64Encoded;
        event.truncated = cut.truncated;
      }
    }
  } finally {
    current.waits -= 1;
  }
  emitNet(current, event);
}

function onNetwork(current: Recording, source: Session, method: string, params: any): void {
  const { tabId, sessionId } = source;
  if (tabId === undefined) return;
  const key = `${sessionId ?? "top"}:${params.requestId}`;
  const entry = (): Inflight => {
    let inflight = current.requests.get(key);
    if (!inflight) {
      inflight = newInflight(tabId, !sessionId);
      current.requests.set(key, inflight);
    }
    return inflight;
  };
  switch (method) {
    case "Network.requestWillBeSent": {
      if (params.redirectResponse) {
        const previous = current.requests.get(key);
        if (previous) {
          previous.event.status = params.redirectResponse.status;
          previous.event.res_headers = headerList(params.redirectResponse.headers);
          emitNet(current, previous.event);
          current.requests.delete(key);
        }
      }
      const inflight = entry();
      inflight.event.t = params.wallTime * 1000;
      inflight.event.method = params.request.method;
      inflight.event.url = params.request.url;
      inflight.event.resource_type = params.type ?? "Other";
      inflight.event.post_data = params.request.postData ?? null;
      inflight.hasPostData = Boolean(params.request.hasPostData);
      inflight.event.initiator = initiatorScript(params.initiator, sessionId && current.workers.get(sessionId));
      if (inflight.event.req_headers.length === 0) inflight.event.req_headers = headerList(params.request.headers);
      break;
    }
    case "Network.requestWillBeSentExtraInfo":
      entry().event.req_headers = headerList(params.headers);
      break;
    case "Network.responseReceived": {
      const { event } = entry();
      event.status = params.response.status;
      event.mime = params.response.mimeType;
      event.resource_type = params.type ?? event.resource_type;
      if (event.res_headers.length === 0) event.res_headers = headerList(params.response.headers);
      break;
    }
    case "Network.responseReceivedExtraInfo":
      entry().event.res_headers = headerList(params.headers);
      break;
    case "Network.loadingFinished":
      void completeRequest(current, source, params.requestId, key, null);
      break;
    case "Network.loadingFailed":
      void completeRequest(current, source, params.requestId, key, params.errorText ?? "failed");
      break;
  }
}

/** A dialog is recorded when it closes, with the answer, and timed from when it opened. */
function onDialog(current: Recording, tabId: number, method: string, params: any): void {
  if (method === "Page.javascriptDialogOpening") {
    current.dialogs.set(tabId, { t: Date.now(), kind: params.type, message: params.message ?? "" });
    return;
  }
  const opened = current.dialogs.get(tabId);
  if (method !== "Page.javascriptDialogClosed" || !opened) return;
  current.dialogs.delete(tabId);
  enqueue(current, {
    type: "dialog",
    ...opened,
    tab: tabId,
    accept: Boolean(params.result),
    text: params.result && opened.kind === "prompt" ? (params.userInput ?? "") : null,
  });
}

async function setUpChild(tabId: number, sessionId: string): Promise<void> {
  const child: Session = { tabId, sessionId };
  await send(child, "Network.enable", { maxPostDataSize: BODY_CAP }).catch(ignore);
  await send(child, "Target.setAutoAttach", AUTO_ATTACH).catch(ignore);
  // The frame stays paused until here, which is what guarantees its first request is seen.
  await send(child, "Runtime.runIfWaitingForDebugger").catch(ignore);
}

chrome.debugger.onEvent.addListener((source, method, params) => {
  const current = recording;
  if (!current || source.tabId === undefined || !current.tabs.has(source.tabId)) return;
  if (method.startsWith("Network.")) {
    onNetwork(current, source, method, params);
  } else if (method.startsWith("Page.javascriptDialog") && !source.sessionId) {
    onDialog(current, source.tabId, method, params);
  } else if (method === "Target.attachedToTarget") {
    const { sessionId, targetInfo } = params as { sessionId: string; targetInfo: { type: string; url: string } };
    if (targetInfo.type.endsWith("worker")) current.workers.set(sessionId, targetInfo.url);
    void setUpChild(source.tabId, sessionId);
  }
});

chrome.debugger.onDetach.addListener((source) => {
  const current = recording;
  if (!current || source.tabId === undefined) return;
  current.tabs.delete(source.tabId);
  if (source.tabId === current.mainTab && !current.stopping) void stopRecording(null).catch(ignore);
});

async function attach(current: Recording, tabId: number): Promise<void> {
  const session: Session = { tabId };
  await chrome.debugger.attach(session, "1.3");
  await send(session, "Network.enable", { maxPostDataSize: BODY_CAP });
  await send(session, "Page.enable");
  await send(session, "Target.setAutoAttach", AUTO_ATTACH);
  const index = await historyIndex(tabId);
  if (index !== null && !current.entries.has(tabId)) current.entries.set(tabId, index);
}

async function historyIndex(tabId: number): Promise<number | null> {
  const history = await send<{ currentIndex: number }>({ tabId }, "Page.getNavigationHistory").catch(() => null);
  return history?.currentIndex ?? null;
}

async function shoot(current: Recording, tabId: number): Promise<void> {
  if (current.shooting || current.stopping || !current.tabs.has(tabId)) return;
  current.shooting = true;
  try {
    const shot = await send<{ data: string }>({ tabId }, "Page.captureScreenshot", { format: "jpeg", quality: 50 });
    enqueue(current, { type: "shot", t: Date.now(), tab: tabId, jpeg_base64: shot.data });
  } catch {
    // A tab mid-navigation cannot be captured; the next action or load takes its own.
  } finally {
    current.shooting = false;
  }
}

async function startRecording(tabId: number): Promise<RecorderStateValue> {
  if (recording) throw new Error("이미 녹화 중입니다");
  const tab = await chrome.tabs.get(tabId);
  const started = await hostCall({ type: "start", tab_url: tab.url ?? "", title: tab.title ?? "" });
  if (started.type !== "started") throw new Error("unexpected reply to start");
  const current: Recording = {
    rec: started.rec,
    mainTab: tabId,
    tabs: new Set([tabId]),
    requests: new Map(),
    waits: 0,
    entries: new Map(),
    commits: new Map(),
    workers: new Map(),
    dialogs: new Map(),
    queue: [],
    viewports: new Map(),
    flushTimer: null,
    shooting: false,
    stopping: false,
  };
  recording = current;
  try {
    await attach(current, tabId);
  } catch (error) {
    recording = null;
    await hostCall({ type: "stop", goal: null }).catch(ignore);
    await hostCall({ type: "delete", rec: started.rec }).catch(ignore);
    throw error;
  }
  await chrome.storage.session.set({ [RECORDING_KEY]: true });
  await chrome.action.setBadgeBackgroundColor({ color: "#d11" });
  await chrome.action.setBadgeText({ text: "REC" });
  return { rec: started.rec, tabId };
}

type RecorderStateValue = { rec: string; tabId: number };

async function releaseTabs(current: Recording): Promise<void> {
  current.stopping = true;
  for (const tabId of current.tabs) await chrome.debugger.detach({ tabId }).catch(ignore);
  recording = null;
  await chrome.storage.session.remove(RECORDING_KEY);
  await chrome.action.setBadgeText({ text: "" });
}

async function stopRecording(goal: string | null): Promise<ReplyBody> {
  const current = recording;
  if (!current) throw new Error("녹화 중이 아닙니다");
  await flushFrames(current);
  current.stopping = true;
  const deadline = Date.now() + STOP_BODY_WAIT_MS;
  while (current.waits > 0 && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
  for (const { event } of current.requests.values()) emitNet(current, event);
  current.requests.clear();
  flush(current);
  await releaseTabs(current);
  return hostCall({ type: "stop", goal });
}

/** A field still debouncing, a wheel still rolling, or a gesture waiting on its click reaches the recording before it ends. */
async function flushFrames(current: Recording): Promise<void> {
  const acks = await Promise.all(
    [...current.tabs].map(async (tabId) => {
      const frames = (await chrome.webNavigation.getAllFrames({ tabId }).catch(() => null)) ?? [];
      return frames.map(({ frameId }) => chrome.tabs.sendMessage(tabId, { to: "flush" }, { frameId }).catch(ignore));
    }),
  );
  await Promise.race([Promise.all(acks.flat()), new Promise((resolve) => setTimeout(resolve, STOP_FLUSH_WAIT_MS))]);
}

function captureFrom(sender: chrome.runtime.MessageSender, message: ContentMessage): void {
  const current = recording;
  const tab = sender.tab?.id;
  if (!current || current.stopping || tab === undefined || !current.tabs.has(tab)) return;
  switch (message.to) {
    case "wheel":
      return enqueue(current, { type: "wheel", ...message.wheel, tab });
    case "drag":
      return enqueue(current, { type: "drag", ...message.drag, tab });
    case "touch":
      return enqueue(current, { type: "touch", ...message.touch, tab });
    case "viewport": {
      // The worker runs outside device emulation, so its user agent is the browser's own.
      const { t, ...size } = message.viewport;
      if (size.user_agent === navigator.userAgent) size.user_agent = null;
      const key = JSON.stringify(size);
      if (current.viewports.get(tab) === key) return;
      current.viewports.set(tab, key);
      return enqueue(current, { type: "viewport", t, ...size, tab });
    }
    case "capture":
      enqueue(current, { type: "action", ...message.action, tab });
      if (message.action.kind === "click" || message.action.kind === "submit") {
        setTimeout(() => void shoot(current, tab), SHOT_DELAY_MS);
      }
  }
}

async function answerPage(message: PageMessage): Promise<PageAnswer> {
  switch (message.to) {
    case "rpc":
      return { ok: true, reply: await call(message.request) };
    case "state":
      return { ok: true, state: recording ? { rec: recording.rec, tabId: recording.mainTab } : null };
    case "start":
      return { ok: true, state: await startRecording(message.tabId) };
    case "stop":
      return { ok: true, reply: await stopRecording(message.goal) };
  }
}

chrome.runtime.onMessage.addListener((message: PageMessage | ContentMessage, sender, respond) => {
  if (isContentMessage(message)) {
    captureFrom(sender, message);
    return false;
  }
  // Web pages can reach content scripts, never this: only the extension's own pages may drive the host.
  if (!sender.url?.startsWith(chrome.runtime.getURL(""))) return false;
  answerPage(message).then(respond, (error: Error) => respond({ ok: false, error: error.message }));
  return true;
});

type Commit = chrome.webNavigation.WebNavigationTransitionCallbackDetails;

/**
 * Records a top frame commit with how far it moved through the tab's history. A commit that is not
 * `kept` only moves the index the next one is measured from.
 */
function navigated(d: Commit, transition: string, kept = true): void {
  const current = recording;
  const tab = d.tabId;
  if (!current || d.frameId !== 0 || !current.tabs.has(tab)) return;
  current.waits += 1;
  const measured = (current.commits.get(tab) ?? Promise.resolve())
    .then(async () => {
      const index = await historyIndex(tab);
      const before = current.entries.get(tab);
      if (index !== null) current.entries.set(tab, index);
      if (!kept || !d.url.startsWith("http") || recording !== current) return;
      const delta = index !== null && before !== undefined ? index - before : null;
      enqueue(current, { type: "nav", t: d.timeStamp, tab, url: d.url, transition, qualifiers: d.transitionQualifiers, delta });
    })
    .finally(() => {
      current.waits -= 1;
    });
  current.commits.set(tab, measured);
}

chrome.webNavigation.onCommitted.addListener((d) => navigated(d, d.transitionType));
chrome.webNavigation.onHistoryStateUpdated.addListener((d) => navigated(d, "history"));
// A fragment change is a step's own effect, but Back or Forward across fragments is one to replay.
chrome.webNavigation.onReferenceFragmentUpdated.addListener((d) => navigated(d, "history", d.transitionQualifiers.includes("forward_back")));
chrome.webNavigation.onCompleted.addListener((d) => {
  if (recording && d.frameId === 0) void shoot(recording, d.tabId);
});
chrome.webNavigation.onCreatedNavigationTarget.addListener((d) => {
  const current = recording;
  if (!current || !current.tabs.has(d.sourceTabId)) return;
  current.tabs.add(d.tabId);
  attach(current, d.tabId).catch(ignore);
});

/** A press while a start or stop is still in flight would start a second recording or stop twice. */
let toggling = false;

// The shortcut has no popup to show an error in, so the badge says it failed for a moment.
chrome.commands.onCommand.addListener((command, tab) => {
  if (command !== TOGGLE_COMMAND || toggling) return;
  const action = recording ? stopRecording(null) : tab?.id !== undefined ? startRecording(tab.id) : null;
  if (!action) return;
  toggling = true;
  action
    .catch(async () => {
      if (recording) return;
      await chrome.action.setBadgeBackgroundColor({ color: "#d11" });
      await chrome.action.setBadgeText({ text: "ERR" });
      setTimeout(() => void chrome.action.setBadgeText({ text: recording ? "REC" : "" }), TOGGLE_ERROR_MS);
    })
    .finally(() => {
      toggling = false;
    });
});

void chrome.storage.session.setAccessLevel({ accessLevel: "TRUSTED_AND_UNTRUSTED_CONTEXTS" });

// A worker restart loses the in-memory recording, and the host has already stopped it on EOF.
void chrome.storage.session.get(RECORDING_KEY).then(async (stored) => {
  if (stored[RECORDING_KEY] && !recording) {
    await chrome.storage.session.remove(RECORDING_KEY);
    await chrome.action.setBadgeText({ text: "" });
    for (const target of await chrome.debugger.getTargets()) {
      if (target.attached && target.tabId !== undefined) await chrome.debugger.detach({ tabId: target.tabId }).catch(ignore);
    }
  }
});
