import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex, Popover } from "gpui-base";
import { checking, exec, focused, home, nextCommand, notify, props, readTextFile, shared, spaces, theme, watchFolder, window } from "herdr";
import { createModConfig, expandHome, SETTINGS_REV } from "./mod-config.js";
import { projectLocation } from "./mod-project.js";
import { defaultsOf } from "./mod-settings.js";
import declaration from "./settings.js";
import { FAILURE_LABELS, PROVIDERS, ageLabel, azureQueryWindow, begin, due, encodeCache, fail,
  initialState, money, parseEnvFile, peak, resetLabel, restoreCache, succeed, summary } from "./model.js";

const modConfig = createModConfig({
  settings: declaration, home, exec, readTextFile, checking,
  where: () => projectLocation(spaces(), focused()), revision: () => shared(SETTINGS_REV),
  // Do not surface malformed files' contents in provider logs.
  onLoadError() {},
});
/** @type {({ enabled: boolean } & Record<string, any>) | null} */
let usageConfig = null;

const ICONS = "mods/hj-usage";
const TICK_MS = 30_000;
const MANUAL_COOLDOWN_MS = 10_000;
const OPENROUTER_URL = "https://openrouter.ai/api/v1";
const CODEX_URL = "https://chatgpt.com/backend-api/wham";
const AZURE_ARM_URL = "https://management.azure.com";
const AZURE_COST_API_VERSION = "2023-11-01";
const usageDefaults = defaultsOf(declaration);
const CLOSED = Symbol("Panel closed");
const SOURCE_ERROR = Symbol("Source error");
const CACHE_KEY = "usage-sections-v1";
const failureKind = (error) => typeof error === "string" && Object.hasOwn(FAILURE_LABELS, error) ? error : "failed";
const isStartFailure = (error) => {
  const message = String(error?.message ?? error);
  return /not found|no such file|ENOENT|(?:cannot|could not|failed to) (?:start|spawn)/i.test(message)
    && !/time(?:d? ?out)|deadline/i.test(message);
};

function normalizeAzureScope(scope, subscriptionId) {
  if (typeof scope === "string" && scope.trim()) {
    const clean = scope.trim().replace(/^\/+|\/+$/g, "");
    if (!clean.includes("..") && /^(?:subscriptions|providers\/Microsoft\.(?:Billing|Management))\/[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*$/.test(clean)) {
      return clean;
    }
    return null;
  }
  if (typeof subscriptionId === "string" && /^[A-Za-z0-9-]+$/.test(subscriptionId.trim())) {
    return `subscriptions/${subscriptionId.trim()}`;
  }
  return null;
}

async function bearerJson(io, url, token, headers = {}, init = {}) {
  if (typeof token !== "string" || !token) throw "auth";
  const response = await io.fetch(url, {
    ...init,
    headers: { Authorization: `Bearer ${token}`, Accept: "application/json", ...headers } });
  if (response.ok) return response.json();
  if (response.status === 401 || response.status === 403) throw "auth";
  if (response.status === 429) throw "rate";
  throw "failed";
}

async function cliUsage(io, command, args, timeout) {
  const cwd = home();
  const opts = { cwd, timeout };
  const withMise = () => io.exec(`${cwd}/.local/bin/mise`, ["exec", "--", command, ...args], opts);
  if (io.cliModes.get(command) === "mise") return withMise();
  if (io.cliModes.get(command) === "direct") return io.exec(command, args, opts);
  try {
    const result = await io.exec(command, args, opts);
    io.cliModes.set(command, "direct");
    return result;
  } catch (error) {
    if (error === CLOSED) throw error;
    // Never launch the same CLI twice after a timeout of the first process.
    if (!isStartFailure(error)) throw error;
    const result = await withMise();
    if (result.code === 0) io.cliModes.set(command, "mise");
    return result;
  }
}

const LOADERS = {
  async claude(io) {
    const result = await io.exec("/usr/bin/security", ["find-generic-password", "-s", "Claude Code-credentials", "-w"], { timeout: 10_000 });
    const token = result.code === 0 ? JSON.parse(result.stdout).claudeAiOauth?.accessToken : null;
    return await bearerJson(io, "https://api.anthropic.com/api/oauth/usage", token, {
      "anthropic-beta": "oauth-2025-04-20",
      "User-Agent": "claude-code/2.1.317",
    }) ?? {};
  },
  async codex(io) {
    const auth = JSON.parse(await io.read(`${home()}/.codex/auth.json`) ?? "null");
    if (!auth || (auth.auth_mode && auth.auth_mode !== "chatgpt")) throw "auth";
    const { access_token: token, account_id } = auth.tokens ?? {};
    // The CLI owns token rotation. Never refresh or write back auth.json.
    return await bearerJson(io, `${CODEX_URL}/usage`, token, {
      "User-Agent": "codex-cli/0.98.0", ...(account_id ? { "ChatGPT-Account-Id": account_id } : {}),
    }) ?? {};
  },
  async antigravity(io) {
    const result = await cliUsage(io, "agy", ["-p", "/usage"], 25_000);
    if (result.code !== 0) throw "failed";
    return { text: result.stdout };
  },
  async opencode(io) {
    const result = await cliUsage(io, "opencode", ["api", "GET", "/api/experimental/usage/limits"], 15_000);
    if (result.code !== 0) throw "failed";
    return JSON.parse(result.stdout) ?? {};
  },
  async openrouter(io) {
    const { openrouter } = await io.config();
    const keyFrom = async (path, ...names) => {
      try {
        const text = await io.read(expandHome(path, home()));
        return names.map((name) => parseEnvFile(text, name)).find(Boolean);
      } catch (error) {
        if (error === CLOSED) throw error;
        return null;
      }
    };
    const [key, managementKey] = await Promise.all([
      keyFrom(openrouter.keyFile, "OPENROUTER_API_KEY"),
      openrouter?.managementKeyFile
        ? keyFrom(openrouter.managementKeyFile, "OPENROUTER_MANAGEMENT_KEY", "OPENROUTER_API_KEY")
        : null,
    ]);
    if (!key && !managementKey) throw "auth";
    const get = async (route, token) => token ? (await bearerJson(io, `${OPENROUTER_URL}/${route}`, token))?.data : null;
    const results = await Promise.allSettled([get("key", key), get("credits", key), get("activity", managementKey)]);
    if (results.some(({ reason }) => reason === CLOSED)) throw CLOSED;
    const [keyData, credits, activity] = results.map(({ value }) => value);
    const failures = results.filter(({ status }) => status === "rejected").map(({ reason }) => failureKind(reason));
    return { key: keyData, credits, activity, [SOURCE_ERROR]: ["auth", "rate", "failed"].find((kind) => failures.includes(kind)) };
  },
  async azure(io) {
    const { azure } = await io.config();
    const own = home();
    const credentialsPath = expandHome(azure.credentialsFile, own);
    let envText;
    try {
      envText = await io.read(credentialsPath);
    } catch (error) {
      if (error === CLOSED) throw error;
    }
    const tenantId = parseEnvFile(envText, "AZURE_TENANT_ID");
    const clientId = parseEnvFile(envText, "AZURE_CLIENT_ID");
    const clientSecret = parseEnvFile(envText, "AZURE_CLIENT_SECRET");
    const envSubscription = parseEnvFile(envText, "AZURE_SUBSCRIPTION_ID");
    const envScope = parseEnvFile(envText, "AZURE_SCOPE");
    const hasSp = Boolean(tenantId || clientId || clientSecret);

    let token;
    let scope;
    // The default dotenv is optional. A different location opts into service principal auth.
    if (hasSp || credentialsPath !== expandHome(usageDefaults.azure.credentialsFile, own)) {
      if (!tenantId || !clientId || !clientSecret || !/^[A-Za-z0-9.-]+$/.test(tenantId)) throw "auth";
      scope = normalizeAzureScope(azure.scope || envScope, azure.subscriptionId || envSubscription);
      if (!scope) throw "auth";
      const tokenResponse = await io.fetch(`https://login.microsoftonline.com/${encodeURIComponent(tenantId)}/oauth2/v2.0/token`, {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded", Accept: "application/json" },
        body: `grant_type=client_credentials&client_id=${encodeURIComponent(clientId)}&client_secret=${encodeURIComponent(clientSecret)}&scope=${encodeURIComponent(`${AZURE_ARM_URL}/.default`)}`,
      });
      if (!tokenResponse.ok) {
        if (tokenResponse.status === 400 || tokenResponse.status === 401 || tokenResponse.status === 403) throw "auth";
        if (tokenResponse.status === 429) throw "rate";
        throw "failed";
      }
      const tokenBody = await tokenResponse.json();
      token = tokenBody?.access_token;
    } else {
      const args = ["account", "get-access-token", "--resource", `${AZURE_ARM_URL}/`, "--output", "json"];
      if (azure.subscriptionId && /^[A-Za-z0-9-]+$/.test(azure.subscriptionId)) args.push("--subscription", azure.subscriptionId);
      let result;
      try {
        result = await cliUsage(io, "az", args, 15_000);
      } catch (error) {
        if (error === CLOSED) throw error;
        if (isStartFailure(error)) throw "auth";
        throw error;
      }
      if (result.code !== 0) throw "auth";
      let parsed;
      try {
        parsed = JSON.parse(result.stdout);
      } catch {
        throw "failed";
      }
      token = parsed?.accessToken;
      scope = normalizeAzureScope(azure.scope, azure.subscriptionId || parsed?.subscription);
    }
    if (!token || !scope) throw "auth";

    const { services } = azure;
    const { from, to } = azureQueryWindow(Date.now());
    const payload = {
      type: "ActualCost",
      timeframe: "Custom",
      timePeriod: { from: `${from}T00:00:00Z`, to: `${to}T23:59:59Z` },
      dataset: {
        granularity: "Daily",
        aggregation: { totalCost: { name: "PreTaxCost", function: "Sum" } },
        ...(services.length ? {
          filter: { dimensions: { name: "ServiceName", operator: "In", values: services } },
        } : {}),
      },
    };
    const query = await bearerJson(
      io,
      `${AZURE_ARM_URL}/${scope}/providers/Microsoft.CostManagement/query?api-version=${AZURE_COST_API_VERSION}`,
      token,
      { "Content-Type": "application/json" },
      { method: "POST", body: JSON.stringify(payload) },
    );
    return { query, allServices: services.length === 0 };
  },
};

const colorFor = (t, percent) => percent >= 90 ? t.blocked : percent >= 70 ? t.working : t.accent;

function renderRow(t, row, now) {
  const amount = row.kind === "percent" ? `${Math.round(row.percent)}%` : money(row.amount, row.currency);
  const note = [row.note, resetLabel(row.resetAt, now)].filter(Boolean).join(" · ");
  return v_flex().gap(4)
    .child(h_flex().gap(8).items_center()
      .child(div().text_color(t.muted).child(row.label))
      .when(Boolean(note), (el) => el.child(div().text_size(10).text_color(t.dim).child(note)))
      .child(div().flex_1())
      .child(div().text_color(t.foreground).child(amount))
      .when(row.of !== undefined, (el) => el.child(div().text_color(t.dim).child(`/ ${money(row.of, row.currency)}`))))
    .when(Number.isFinite(row.percent), (el) => el.child(div().relative().h(3).rounded(2).bg(t.raised)
      .child(div().absolute().inset_0().w(`${row.percent}%`).rounded(2).bg(colorFor(t, row.percent)))));
}

export default class Usage extends View {
  init(_props, cx) {
    this.isStatus = props()?.part === "status" || checking();
    this.states = Object.fromEntries(PROVIDERS.map(({ id }) => [id, initialState()]));
    this.stats = { fetch: 0, exec: 0, read: 0, cacheReads: 0, cacheWrites: 0, panelBuilds: 0, ticks: 0 };
    this.panelGen = 0;
    this.open = false;
    this.wantOpen = false;
    this.timer = null;
    this.cliModes = new Map();
    this.cacheLoaded = false;
    this.cacheDirty = false;
    this.lastManualAt = -Infinity;
    if (checking() || !this.isStatus) return;
    const syncPanel = ({ config }, cx) => {
      const want = this.wantOpen && config.enabled;
      if (this.open !== want) this.setPanelOpen(want, cx);
      else if (want && window()?.visible !== false) this.refresh(cx);
      cx.notify();
    };
    modConfig.mount(this, cx, {
      watchFolder,
      shown: () => window()?.visible !== false,
      onConfig({ config }) { usageConfig = config; },
      onReady: syncPanel,
      onChange: syncPanel,
    });
  }

  close() {
    this.timer?.cancel();
    this.timer = null;
    this.open = false;
    this.panelGen++;
    modConfig.unmount(this);
  }

  listen(cx) {
    if (checking() || this.listening) return;
    this.listening = true;
    // The command inbox suspends on events; it does not poll, start IO, or
    // schedule a timer.
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        if (command === "stats") {
          const body = Object.entries(this.stats).map(([name, n]) => `${name}=${n}`).join(" · ");
          notify({ title: "hj-usage.stats", body, timeout: 8000 });
        } else if (command === "open" || command === "close") {
          this.setOpen(command === "open", cx);
        }
      }
    });
  }

  io(gen) {
    const call = (name, fn) => (...args) => {
      if (!usageConfig?.enabled || !modConfig.isCurrent() || !this.open || gen !== this.panelGen || window()?.visible === false) throw CLOSED;
      this.stats[name]++;
      return fn(...args);
    };
    const io = {
      fetch: call("fetch", fetch), exec: call("exec", exec), read: call("read", readTextFile),
      readCache: call("cacheReads", () => localStorage.getItem(CACHE_KEY)),
      saveCache: (value) => {
        this.stats.cacheWrites++;
        localStorage.setItem(CACHE_KEY, value);
      },
      cliModes: this.cliModes,
    };
    io.config = () => usageConfig;
    return io;
  }

  loadCache(io, now) {
    if (this.cacheLoaded) return;
    try {
      Object.assign(this.states, restoreCache(io.readCache(), now));
    } catch {
      // Storage is optional; its absence must not stop live usage.
    }
    this.cacheLoaded = true;
  }

  flushCache(io) {
    if (!this.cacheDirty) return;
    this.cacheDirty = false;
    try { io.saveCache(encodeCache(this.states)); } catch { /* live values still work */ }
  }

  finishLoad(id, gen, section, at, error) {
    const previous = this.states[id];
    const next = error ? fail(previous, gen, error) : succeed(previous, gen, section, at);
    if (next === previous) return;
    this.states[id] = next;
    this.cacheDirty ||= Boolean(section || (error === "missing" && previous.section));
  }

  refresh(cx, force = false) {
    if (!modConfig.isCurrent() || !this.open || window()?.visible === false) return;
    const now = Date.now();
    const panelGen = this.panelGen;
    const io = this.io(panelGen);
    this.loadCache(io, now);
    // A hung sibling must not strand results already received by a previous batch.
    this.flushCache(io);
    const ready = PROVIDERS.filter(({ id, pollMs }) => {
      const state = this.states[id];
      return (force && state.phase !== "loading") || due(state, now, pollMs);
    });
    if (!ready.length) return;
    const jobs = ready.map(({ id, parse }) => {
      const { gen } = this.states[id] = begin(this.states[id], now);
      return { id, parse, gen };
    });
    let pending = jobs.length;
    cx.spawn(async (cx) => {
      await Promise.all(jobs.map(async ({ id, parse, gen }) => {
        try {
          const raw = await LOADERS[id](io);
          const at = Date.now();
          const section = parse(raw, at);
          this.finishLoad(id, gen, section, at, section ? null : raw[SOURCE_ERROR] ?? "missing");
        } catch (error) {
          if (error === CLOSED) {
            const state = this.states[id];
            if (state.gen === gen) this.states[id] = { ...state, phase: "idle" };
            if (this.panelGen !== panelGen) this.refresh(cx);
          } else {
            // Don't store or display exception text, headers, or config contents.
            this.finishLoad(id, gen, null, Date.now(), failureKind(error));
          }
        } finally {
          if (--pending === 0 || !this.open) this.flushCache(io);
          cx.notify();
        }
      }));
    });
  }

  refreshManually(cx) {
    const now = Date.now();
    if (!this.open || window()?.visible === false || now < this.lastManualAt + MANUAL_COOLDOWN_MS) return;
    this.lastManualAt = now;
    this.refresh(cx, true);
    cx.notify();
  }

  schedule(cx) {
    if (this.timer !== null || !this.open || window()?.visible === false) return;
    const gen = this.panelGen;
    this.timer = cx.timer.after(TICK_MS, (cx) => {
      if (!this.open || gen !== this.panelGen) return;
      this.timer = null;
      if (window()?.visible === false) { this.paused = true; return; }
      this.stats.ticks++;
      this.refresh(cx);
      this.schedule(cx);
      cx.notify();
    });
  }

  setOpen(open, cx) {
    const changed = this.wantOpen !== open;
    this.wantOpen = open;
    if (open && !modConfig.isCurrent()) modConfig.wake(this, cx);
    const target = open && modConfig.isCurrent() && usageConfig?.enabled === true;
    if (this.open !== target) this.setPanelOpen(target, cx);
    else if (changed) cx.notify();
  }

  setPanelOpen(open, cx) {
    if (this.open === open) return;
    this.open = open;
    this.panelGen++;
    if (open) {
      this.paused = window()?.visible === false;
      if (!this.paused) this.refresh(cx);
      this.schedule(cx);
    } else {
      this.timer?.cancel();
      this.timer = null;
      this.flushCache(this.io(this.panelGen));
    }
    cx.notify();
  }

  openUsage(cx, url, appLink) {
    if (!appLink || window()?.platform !== "macos") {
      if (url) cx.open_url(url);
      return;
    }
    const io = this.io(this.panelGen);
    cx.spawn(async (cx) => {
      try {
        // The host's open_url only accepts HTTP(S). Launch Services tries the
        // verified bundle directly, so no separate app discovery is needed.
        const { code } = await io.exec("/usr/bin/open", ["-b", appLink.bundle, appLink.url], { timeout: 5_000 });
        if (code === 0) return;
      } catch (error) {
        if (error === CLOSED) return;
      }
      if (url) cx.open_url(url);
    });
  }

  renderPanel(t, now) {
    this.stats.panelBuilds++;
    const providers = PROVIDERS.filter(({ id }) => this.states[id].section || this.states[id].error === "auth");
    const loading = PROVIDERS.some(({ id }) => this.states[id].phase === "loading");
    const body = v_flex().flex_none().gap(8).children(providers.map(({ id, title, authName, icon, url, appLink, staleMs }) => {
      const { section, at, gen, error } = this.states[id];
      const banked = section?.banked ?? 0;
      const status = [error !== "auth" && FAILURE_LABELS[error],
        section && (now - at >= staleMs ? "Stale" : gen === 0 ? "Cached" : null), ageLabel(at, now)].filter(Boolean).join(" · ");
      const usageLink = (linkId, label) => div().child(label)
        .when(Boolean(url || appLink), (el) => el.id(linkId).role("link").accessibility_label(label).cursor_pointer()
          .hover((el) => el.underline()).on_click((_, cx) => this.openUsage(cx, url, appLink)));
      return v_flex().gap(8).bg(t.surface).p(8).rounded(4)
        .child(h_flex().gap(6).items_center()
          .child(svg(`${ICONS}/${icon}.svg`).size(14).text_color(t.foreground))
          .child(usageLink(`usage-link-${id}`, title).font_weight(600))
          .when(Boolean(section?.tag), (el) => el.child(div().text_size(10).text_color(t.muted).child(section.tag)))
          .child(div().flex_1())
          .child(div().text_size(10).text_color(error ? t.blocked : t.dim).child(status)))
        .when(error === "auth", (el) => el.child(div().text_color(t.muted).child(`Sign in with ${authName ?? title}`)))
        .children(section?.rows.map((row) => renderRow(t, row, now)) ?? [])
        .when(banked > 0, (el) => el.child(usageLink(`banked-link-${id}`, `${banked} banked ${banked === 1 ? "reset" : "resets"}`)
          .text_size(11).text_color(t.accent)));
    }));
    const maxHeight = Math.max(96, globalThis.window.viewport_size().height - 92);
    const bodyHeight = providers.reduce((height, { id }) => {
      const { section, error } = this.states[id];
      return height + 41 + (section?.rows.length ?? 0) * 34 + (error === "auth" ? 20 : 0) + (section?.banked ? 24 : 0);
    }, 0);
    return v_flex().w(324).py(12).pl(8).pr(16).gap(12).bg(t.popover).border_1().border_color(t.border).rounded(8)
      .text_size(12).text_color(t.foreground)
      .child(h_flex().items_center().gap(8)
        .child(div().font_weight(600).flex_1().child("Usage limits"))
        .child(h_flex().id("usage-refresh").size(22).items_center().justify_center().rounded(4)
          .role("button").cursor_pointer().accessibility_label("Refresh usage").tooltip("Refresh usage")
          .hover((el) => el.bg(t.hover)).on_click((_, cx) => this.refreshManually(cx))
          .child(loading ? svg(`${ICONS}/loading.svg`).size(14).text_color(t.accent).spin(900)
            : svg(`${ICONS}/refresh.svg`).size(14).text_color(t.muted))))
      .child(providers.length ? (bodyHeight > maxHeight
        ? v_flex().id("usage-scroll").h(maxHeight).overflow_y_scrollbar().child(body)
        : body) : div().text_color(t.muted).child(loading ? "Loading usage…" : "No usage data"));
  }

  render(cx) {
    if (!this.isStatus) return div();
    modConfig.wake(this, cx);
    this.listen(cx);
    const t = theme();
    const config = checking() ? usageDefaults : modConfig.isCurrent() ? usageConfig : null;
    if (config && !config.enabled) return div().px(4).text_size(10).text_color(t.muted)
      .tooltip("Usage is disabled.").accessibility_label("Usage is disabled.").child("Off");
    const now = Date.now();
    const max = config ? peak(this.states, now) : null;
    if (config && this.open && this.paused && window()?.visible !== false) {
      this.paused = false;
      this.refresh(cx);
      this.schedule(cx);
    }
    const banked = config ? this.states.codex?.section?.banked ?? 0 : 0;
    const label = banked ? `Usage limits · ${banked} Codex ${banked === 1 ? "reset" : "resets"} banked` : "Usage limits";
    const tooltip = config ? [summary(this.states, now), banked && `${banked} Codex ${banked === 1 ? "reset" : "resets"} banked`].filter(Boolean).join(" · ")
      : "Loading settings…";
    const gauge = h_flex().id("usage-gauge").relative().w(24).h(24).items_center().justify_center().rounded(4)
      .cursor_pointer().role("button").accessibility_label(label).tooltip(tooltip)
      .hover((el) => el.bg(t.hover)).child(svg(`${ICONS}/gauge.svg`).size(16)
        .text_color(max === null ? t.muted : colorFor(t, max)))
      .when(banked > 0, (el) => el.child(h_flex().absolute().right(0).bottom(0).size(12)
        .items_center().justify_center().rounded(6).bg(t.solid).text_color(t.solid_foreground)
        .text_size(8).font_weight(600).child(banked > 9 ? "9+" : String(banked))));
    const open = config ? this.open : this.wantOpen;
    return h_flex().size_full().items_center().justify_start().pr(12).bg(t.chrome).border_t(1).border_color(t.border)
      .child(Popover.new("usage-details").open(open).anchor("bottom_right").trigger(gauge)
        .on_open_change((open, cx) => this.setOpen(open, cx))
        .when(open, (el) => el.content(config ? this.renderPanel(t, now)
          : div().w(324).p(12).bg(t.popover).text_color(t.muted).text_size(12).child("Loading settings…"))));
  }
}
