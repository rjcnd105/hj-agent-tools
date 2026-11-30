const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const MAX_CACHE_AGE = 7 * DAY;
const MAX_RETRY = 30 * MINUTE;
const ZERO_DECIMAL_CURRENCIES = new Set(["JPY", "KRW", "VND"]);
const CURRENCY_SYMBOLS = { USD: "$", KRW: "₩", JPY: "¥", EUR: "€", GBP: "£" };

export const DEFAULT_AZURE_SERVICES = [
  "Foundry Tools",
  "Foundry Models",
  "Foundry IQ",
  "Cognitive Services",
  "Azure OpenAI",
  "Azure AI Services",
  "Azure Machine Learning",
];

export const FAILURE_LABELS = {
  auth: "Sign in",
  rate: "Rate limited",
  missing: "No usage data",
  failed: "Refresh failed",
};

const finite = Number.isFinite;
const usedPercent = (total, used) => total > 0 ? Math.max(0, Math.min(100, used / total * 100)) : undefined;

function parseOpenRouter({ key, credits, activity }, now) {
  const rows = [];
  const today = key?.usage_daily;
  if (finite(today)) rows.push({ kind: "amount", label: "Today", amount: today, note: "UTC" });

  if (finite(today) && Array.isArray(activity)) {
    const date = (offset) => new Date(now + offset * DAY).toISOString().slice(0, 10);
    const first = date(-6);
    const last = date(-1);
    const total = activity.reduce((sum, item) => (
      item?.date >= first && item.date <= last && finite(item.usage) ? sum + item.usage : sum
    ), today);
    rows.push({ kind: "amount", label: "7-day", amount: total, note: "UTC · includes today" });
  } else if (finite(key?.usage_weekly)) {
    rows.push({ kind: "amount", label: "Week", amount: key.usage_weekly, note: "UTC Mon–Sun" });
  }

  if (finite(credits?.total_credits) && finite(credits.total_usage)) {
    const of = credits.total_credits;
    rows.push({ kind: "amount", label: "Balance", amount: of - credits.total_usage, of,
      percent: usedPercent(of, credits.total_usage) });
  }
  if (finite(key?.limit) && finite(key.limit_remaining)) {
    const of = key.limit;
    rows.push({ kind: "amount", label: "Key limit", amount: key.limit_remaining, of,
      percent: usedPercent(of, of - key.limit_remaining) });
  }
  return rows.length ? { id: "openrouter", tag: null, rows } : null;
}

const PLAN_TAGS = new Map([
  ["free", "Free"], ["plus", "Plus"], ["pro", "Pro"], ["prolite", "Pro Lite"], ["team", "Team"],
  ["business", "Business"], ["enterprise", "Enterprise"], ["edu", "Edu"], ["go", "Go"],
]);

function resetTime(value) {
  const ms = finite(value) ? (value >= 1e12 ? value : value * 1000) : Date.parse(value);
  return finite(ms) && ms >= Date.UTC(2000, 0, 1) ? ms : undefined;
}

function quotaRow(label, percent, reset, note) {
  if (!finite(percent)) return null;
  const resetAt = resetTime(reset);
  return { kind: "percent", label, percent: Math.max(0, Math.min(100, percent)), note: note ?? null,
    ...(resetAt === undefined ? {} : { resetAt }) };
}

const quotaSection = (id, rows, tag = null) => {
  const available = rows.filter(Boolean);
  return available.length ? { id, tag, rows: available } : null;
};

function claudeScopeNote(scope) {
  const parts = [
    scope?.model?.display_name ?? scope?.model?.id,
    scope?.surface?.display_name ?? scope?.surface?.id,
  ].filter((part) => typeof part === "string" && part.trim()).map((part) => part.trim());
  return parts.length ? parts.join(" · ") : null;
}

function parseClaude(body) {
  const rows = [];
  const seen = new Set();
  const add = (label, percent, reset, note = null) => {
    const row = quotaRow(label, percent, reset, note);
    const key = `${label}\0${(note ?? "").toLowerCase()}`;
    if (!row || seen.has(key)) return;
    seen.add(key);
    rows.push(row);
  };
  add("5-hour", body.five_hour?.utilization, body.five_hour?.resets_at);
  add("7-day", body.seven_day?.utilization, body.seven_day?.resets_at);
  for (const item of Array.isArray(body.limits) ? body.limits : []) {
    if (!item || typeof item !== "object") continue;
    const isSession = item.group === "session" || item.kind === "session";
    const isWeekly = item.group === "weekly" || /^weekly(?:_|$)/.test(String(item.kind ?? ""));
    if (!isSession && !isWeekly) continue;
    add(isSession ? "5-hour" : "7-day", item.percent ?? item.utilization, item.resets_at, claudeScopeNote(item.scope));
  }
  for (const [key, name] of [["seven_day_fable", "Fable"], ["seven_day_opus", "Opus"], ["seven_day_sonnet", "Sonnet"]]) {
    add("7-day", body[key]?.utilization, body[key]?.resets_at, name);
  }
  return quotaSection("claude", rows);
}

function parseCodex(body, now) {
  const rate = body.rate_limit ?? body.rate_limits;
  const windows = new Map();
  for (const [key, fallback] of [["primary_window", "5-hour"], ["secondary_window", "7-day"],
    ["five_hour", "5-hour"], ["weekly", "7-day"], ["primary", "5-hour"], ["secondary", "7-day"]]) {
    const item = rate?.[key];
    if (!item) continue;
    const duration = item.limit_window_seconds;
    const label = duration > 0 && duration <= 6 * 3600 ? "5-hour" : duration >= 6 * 86_400 ? "7-day" : fallback;
    const percent = item.used_percent ?? (finite(item.percent_left) ? 100 - item.percent_left : undefined);
    const reset = item.reset_at ?? item.resets_at ?? item.reset_time_ms ??
      (finite(item.reset_after_seconds) ? now + item.reset_after_seconds * 1000 : undefined);
    const row = quotaRow(label, percent, reset);
    if (row && !windows.has(label)) windows.set(label, row);
  }
  const tag = PLAN_TAGS.get(body.plan_type) ?? null;
  const usage = quotaSection("codex", [windows.get("5-hour"), windows.get("7-day")], tag);
  const banked = body.rate_limit_reset_credits?.available_count;
  return Number.isInteger(banked) && banked > 0 ? { ...(usage ?? { id: "codex", tag, rows: [] }), banked } : usage;
}

function parseAntigravity({ text }) {
  const groups = new Map();
  for (const line of (text ?? "").split(/\r?\n/)) {
    const [group, window, percent, reset] = line.split("\t").map((field) => field.trim());
    if (!group || !window || !/^\d+(?:\.\d+)?%$/.test(percent)) continue;
    const label = /five hour|5[- ]hour/i.test(window) ? "5-hour" : /week/i.test(window) ? "7-day" : null;
    if (!label) continue;
    const name = /gemini/i.test(group) ? "Gemini" : /claude.*gpt/i.test(group) ? "Claude/GPT" : /argon/i.test(group) ? "Argon" : "Other";
    const rows = groups.get(name) ?? new Map();
    rows.set(label, quotaRow(label, 100 - Number(percent.slice(0, -1)), reset, name));
    groups.set(name, rows);
  }
  return quotaSection("antigravity", ["Gemini", "Claude/GPT", "Argon", "Other"].flatMap((name) => {
    const rows = groups.get(name);
    return rows ? [rows.get("5-hour"), rows.get("7-day")] : [];
  }));
}

function parseOpencode({ data }) {
  const go = data?.go;
  return quotaSection("opencode", [
    quotaRow("Rolling", go?.rolling?.percent, go?.rolling?.resetsAt),
    quotaRow("Weekly", go?.weekly?.percent, go?.weekly?.resetsAt),
    quotaRow("Monthly", go?.monthly?.percent, go?.monthly?.resetsAt),
  ], [go?.rolling, go?.weekly, go?.monthly].some((item) => item?.limited) ? "Limited" : null);
}

const utcDate = (ms) => new Date(ms).toISOString().slice(0, 10);

export function azureQueryWindow(now) {
  const today = utcDate(now);
  const sevenDaysAgo = utcDate(now - 6 * DAY);
  const monthStart = `${today.slice(0, 7)}-01`;
  const from = sevenDaysAgo < monthStart ? sevenDaysAgo : monthStart;
  return { from, to: today, today, sevenDaysAgo, monthStart };
}

function normalizeUsageDate(value) {
  const text = String(value ?? "").trim();
  const compact = text.match(/^(\d{4})(\d{2})(\d{2})$/);
  if (compact) return `${compact[1]}-${compact[2]}-${compact[3]}`;
  const iso = text.match(/^(\d{4}-\d{2}-\d{2})/);
  return iso ? iso[1] : null;
}

function parseAzure(raw, now) {
  const props = raw?.query?.properties ?? raw?.properties;
  if (!Array.isArray(props?.columns) || !Array.isArray(props?.rows)) return null;
  const names = props.columns.map((col) => String(col?.name ?? "").toLowerCase());
  const costIdx = names.findIndex((name) => name === "pretaxcost" || name === "cost");
  const dateIdx = names.indexOf("usagedate");
  const currencyIdx = names.indexOf("currency");
  if (costIdx < 0 || dateIdx < 0) return null;

  const { today, sevenDaysAgo, monthStart } = azureQueryWindow(now);
  let todayTotal = 0;
  let weekTotal = 0;
  let monthTotal = 0;
  let currency = null;

  for (const row of props.rows) {
    if (!Array.isArray(row)) continue;
    const amount = Number(row[costIdx]);
    const date = normalizeUsageDate(row[dateIdx]);
    if (!finite(amount) || !date) continue;
    if (!currency && currencyIdx >= 0) {
      const code = String(row[currencyIdx] ?? "").trim().toUpperCase();
      if (/^[A-Z]{3}$/.test(code)) currency = code;
    }
    if (date === today) todayTotal += amount;
    if (date >= sevenDaysAgo && date <= today) weekTotal += amount;
    if (date >= monthStart && date <= today) monthTotal += amount;
  }

  const unit = currency ?? "USD";
  return {
    id: "azure",
    tag: raw?.allServices ? "All" : null,
    rows: [
      { kind: "amount", label: "Today", amount: todayTotal, currency: unit, note: "UTC" },
      { kind: "amount", label: "7-day", amount: weekTotal, currency: unit, note: "UTC" },
      { kind: "amount", label: "Month", amount: monthTotal, currency: unit, note: "UTC" },
    ],
  };
}

export const PROVIDERS = [
  { id: "claude", title: "Claude", authName: "Claude Code", icon: "claude", url: "https://claude.ai/settings/usage",
    appLink: { bundle: "com.anthropic.claudefordesktop", url: "claude://claude.ai/settings/usage" },
    pollMs: 5 * MINUTE, staleMs: 10 * MINUTE, parse: parseClaude },
  { id: "codex", title: "Codex", icon: "codex", url: "https://chatgpt.com/settings/usage",
    pollMs: 2 * MINUTE, staleMs: 10 * MINUTE, parse: parseCodex },
  { id: "antigravity", title: "Antigravity", icon: "antigravity",
    pollMs: 10 * MINUTE, staleMs: 20 * MINUTE, parse: parseAntigravity },
  { id: "opencode", title: "OpenCode Go", icon: "opencode",
    pollMs: 2 * MINUTE, staleMs: 10 * MINUTE, parse: parseOpencode },
  { id: "openrouter", title: "OpenRouter", icon: "openrouter", url: "https://openrouter.ai/activity",
    pollMs: MINUTE, staleMs: 15 * MINUTE, parse: parseOpenRouter },
  { id: "azure", title: "Microsoft AI", authName: "Azure", icon: "azure",
    url: "https://portal.azure.com/#view/Microsoft_Azure_CostManagement/Menu/~/costanalysis",
    pollMs: 10 * MINUTE, staleMs: 60 * MINUTE, parse: parseAzure },
];

export const initialState = () => ({ phase: "idle", section: null, at: null, error: null, gen: 0 });

// gen is both a monotonic request identity and the last attempt time. Keep at
// separate so a failed refresh cannot make the previous success look fresh.
export function begin(state, now) {
  return { ...state, phase: "loading", error: null, gen: Math.max(now, state.gen + 1) };
}

export function succeed(state, gen, section, now) {
  return state.phase === "loading" && state.gen === gen
    ? { ...state, phase: "ready", section, at: now }
    : state;
}

export function fail(state, gen, error) {
  return state.phase === "loading" && state.gen === gen
    ? { ...state, phase: "failed", error, ...(error === "missing" ? { section: null, at: null } : {}) }
    : state;
}

export function due(state, now, pollMs) {
  if (state.phase === "idle") return true;
  if (state.phase === "loading") return now >= state.gen + MINUTE;
  const wait = state.error === "missing" ? MAX_RETRY : state.error === "rate" ? Math.min(pollMs * 2, MAX_RETRY) : pollMs;
  return now >= Math.max(state.at ?? 0, state.gen) + wait;
}

function sectionPeak(section) {
  if (!section) return null;
  const values = section.rows.map((row) => row.percent).filter(finite);
  return values.length ? Math.max(...values) : null;
}

export function peak(states, now) {
  const values = PROVIDERS.map(({ id, staleMs }) => {
    const state = states[id];
    return state?.at != null && now - state.at < staleMs ? sectionPeak(state.section) : null;
  }).filter(finite);
  return values.length ? Math.max(...values) : null;
}

export function summary(states, now) {
  const parts = PROVIDERS.flatMap(({ id, title, staleMs }) => {
    const state = states[id];
    const value = sectionPeak(state?.section);
    if (value === null) return [];
    const stale = state.at !== null && now - state.at >= staleMs;
    return [`${title} ${Math.round(value)}%${stale ? ` · ${ageLabel(state.at, now)}` : " used"}`];
  });
  return ["Usage limits", ...parts].join(" · ");
}

const duration = (minutes) => {
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h${minutes % 60 ? ` ${minutes % 60}m` : ""}`;
  const hours = Math.floor(minutes % 1440 / 60);
  return `${Math.floor(minutes / 1440)}d${hours ? ` ${hours}h` : ""}`;
};

export function resetLabel(resetAt, now) {
  const at = typeof resetAt === "number" ? resetAt : Date.parse(resetAt);
  if (!finite(at)) return "";
  return at <= now ? "Reset due" : `Resets in ${duration(Math.ceil((at - now) / MINUTE))}`;
}

export function ageLabel(at, now) {
  if (!finite(at)) return "";
  const minutes = Math.floor((now - at) / MINUTE);
  return minutes < 1 ? "Just now" : `${duration(minutes)} ago`;
}

export function usd(value) {
  if (!finite(value)) return "—";
  if (value > 0 && value < 0.01) return "<$0.01";
  return `${value < 0 ? "−" : ""}$${Math.abs(value).toFixed(2)}`;
}

const withCommas = (digits) => digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");

export function money(value, currency = "USD") {
  const code = typeof currency === "string" && /^[A-Z]{3}$/.test(currency.trim().toUpperCase())
    ? currency.trim().toUpperCase() : "USD";
  if (code === "USD") return usd(value);
  if (!finite(value)) return "—";
  const sign = value < 0 ? "−" : "";
  const abs = Math.abs(value);
  const symbol = CURRENCY_SYMBOLS[code];
  if (ZERO_DECIMAL_CURRENCIES.has(code)) {
    const unit = symbol ?? `${code} `;
    if (value > 0 && value < 1) return `<${unit}1`;
    return `${sign}${unit}${withCommas(String(Math.round(abs)))}`;
  }
  const [whole, frac] = abs.toFixed(2).split(".");
  if (symbol) {
    if (value > 0 && value < 0.01) return `<${symbol}0.01`;
    return `${sign}${symbol}${withCommas(whole)}.${frac}`;
  }
  if (value > 0 && value < 0.01) return `<0.01 ${code}`;
  return `${sign}${withCommas(whole)}.${frac} ${code}`;
}

export function parseEnvFile(text, name) {
  for (const line of (text ?? "").split(/\r?\n/)) {
    const match = line.match(/^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$/);
    if (!match || match[1] !== name) continue;
    const value = match[2];
    const quote = value[0];
    if (quote === '"' || quote === "'") {
      const end = value.lastIndexOf(quote);
      return end > 0 && /^\s*(?:#.*)?$/.test(value.slice(end + 1)) ? value.slice(1, end) || null : null;
    }
    return value.split(/\s+#/, 1)[0].trim() || null;
  }
  return null;
}

// Persist a snapshot of display data only. No loader response, credential,
// error, or request state is part of this format.
const CACHE_VERSION = 1;
function cacheSection(id, section) {
  if (section?.id !== id || !Array.isArray(section.rows)) return null;
  const rows = [];
  for (const row of section.rows) {
    if (typeof row?.label !== "string") continue;
    const { kind, label, note, percent, amount, of, resetAt, currency } = row;
    if (!(kind === "percent" ? finite(percent) : kind === "amount" && finite(amount))) continue;
    rows.push({ kind, label, ...(note === null || typeof note === "string" ? { note } : {}),
      ...(finite(percent) ? { percent } : {}), ...(kind === "amount" ? { amount } : {}),
      ...(kind === "amount" && typeof currency === "string" && /^[A-Z]{3}$/.test(currency) ? { currency } : {}),
      ...(finite(of) ? { of } : {}), ...(finite(resetAt) ? { resetAt } : {}) });
  }
  return rows.length ? { id, tag: typeof section.tag === "string" ? section.tag : null, rows } : null;
}

export function encodeCache(states) {
  const entries = PROVIDERS.flatMap(({ id }) => {
    const { section, at } = states[id] ?? {};
    const data = cacheSection(id, section);
    return data && finite(at) ? [{ id, at, section: data }] : [];
  });
  return JSON.stringify({ version: CACHE_VERSION, entries });
}

export function restoreCache(text, now) {
  let cache;
  try { cache = JSON.parse(text ?? "null"); } catch { return {}; }
  if (cache?.version !== CACHE_VERSION || !Array.isArray(cache.entries)) return {};
  const entries = new Map(cache.entries.filter((entry) => entry?.id && finite(entry.at) && entry.at > 0 &&
    entry.at <= now && now - entry.at <= MAX_CACHE_AGE).map((entry) => [entry.id, entry]));
  const restored = {};
  for (const { id } of PROVIDERS) {
    const entry = entries.get(id);
    const section = cacheSection(id, entry?.section);
    if (section) restored[id] = { ...initialState(), phase: "ready", at: entry.at, section };
  }
  return restored;
}
