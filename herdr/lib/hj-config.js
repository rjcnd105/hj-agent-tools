// hj-config's settings (~/.herdr/hj-config/config.json, HERDR_MOD_HJ_CONFIG_DIR moves it): the one
// schema every mod reads them through. Copied into each deployed mod folder by `just herdr-mods`.
// Read with `createModConfig({ ...HJ_CONFIG, home, exec, readTextFile, checking })`; only the
// hj-config dialog writes the file.

/** The keys a click setting can ask for, in macOS order (⌃⌥⇧⌘); `key` is GPUI's `Modifiers` field. */
export const MODIFIERS = [
  { key: "control", symbol: "⌃", label: "Control" },
  { key: "alt", symbol: "⌥", label: "Option" },
  { key: "shift", symbol: "⇧", label: "Shift" },
  { key: "platform", symbol: "⌘", label: "Command" },
];

// links.browser: the macOS app (`open -a`: a path such as /Applications/Safari.app, or an app name)
//   the two link features below open URLs in. Unset by default: until it's set they leave every link alone.
// links.agentsClick: a click on a server URL in hj-agents with exactly links.agentsModifiers held
//   (MODIFIERS keys; none means a plain click) opens it there.
// links.patterns: Cmd-clicked terminal URLs matching one of these (case-insensitive regex) open there.
export const HJ_CONFIG = { settings: {
  mod: "hj-config", title: "Links", icon: "mods/hj-config/link.svg",
  envVars: ["HERDR_MOD_HJ_CONFIG_DIR"], file: "config.json",
  fields: [
    { key: "links.browser", type: "path", nullable: true, default: "", label: "Browser", placeholder: "Your browser",
      description: "The app these links open in. Enter an app name or path, or leave it blank to use your default browser.",
      // The legacy file stores an unset browser as an empty string.
      parse: (raw) => raw === null ? "" : typeof raw === "string" ? raw.trim() : undefined },
    { key: "links.agentsClick", type: "bool", default: true, label: "Agents server links",
      description: "Open server URLs in the browser above when you click with the selected modifier keys." },
    { key: "links.agentsModifiers", type: "list", default: ["alt"], label: "Agents modifier keys",
      description: "Hold exactly these keys to open a server URL there. With no keys selected, a plain click opens it there.",
      options: MODIFIERS.map(({ key, symbol, label }) => ({ value: key, label: `${symbol} ${label}` })) },
    { key: "links.patterns", type: "custom", default: [], label: "Terminal links",
      description: "Cmd-click a terminal URL matching one of these case-insensitive regular expressions to open it in the browser above.",
      parse(raw) {
        if (!Array.isArray(raw)) return undefined;
        return [...new Set(raw.filter((item) => typeof item === "string").map((item) => item.trim()).filter(Boolean))];
      } },
  ],
} };

/** Why a pattern can't be used, or null when it compiles. */
export function patternError(pattern) {
  try {
    new RegExp(pattern, "i");
    return null;
  } catch (error) {
    return error?.message ?? String(error);
  }
}

/** Whether a URL matches one of the patterns; a pattern that doesn't compile never matches. */
export function matchesAny(patterns, url) {
  return patterns.some((pattern) => !patternError(pattern) && new RegExp(pattern, "i").test(url));
}

/** Whether the keys held in a click (GPUI `Modifiers`) are exactly the wanted ones; Fn is ignored. */
export function modifiersMatch(wanted, held) {
  return MODIFIERS.every(({ key }) => wanted.includes(key) === Boolean(held?.[key]));
}

/** "Option-Shift-click", or "Click" with no keys. */
export function clickName(keys) {
  const names = MODIFIERS.filter((m) => keys.includes(m.key)).map((m) => m.label);
  return names.length ? `${names.join("-")}-click` : "Click";
}

/** Opens a URL in a macOS app by name (`open -a`); rejects with what `open` said when it can't. */
export async function openInApp(exec, app, url) {
  const out = await exec("/usr/bin/open", ["-a", app, url], { timeout: 10000 });
  if (out?.code !== 0) throw new Error(out?.stderr?.trim() || `open exited ${out?.code}`);
}
