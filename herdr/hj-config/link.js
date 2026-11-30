// Cmd-clicked terminal URLs that match one of hj-config's links.patterns open in links.browser;
// every other link, and every link while no browser is set, passes on to the next handler or the usual opener.
// mod.json claims every http(s) URL because its rules can't follow the config; this reads the
// config on each click instead. Any failure passes too, so a bad setting never eats a click.

import { checking, exec, home, readTextFile, window } from "herdr";
// Copied from herdr/lib/ by `just herdr-mods`.
import { createModConfig } from "./mod-config.js";
import { HJ_CONFIG, matchesAny, openInApp } from "./hj-config.js";

const hjConfig = createModConfig({ ...HJ_CONFIG, home, exec, readTextFile, checking });

export async function handleLink({ link }) {
  if (link.kind !== "url") return "pass";
  try {
    const { config: { links } } = await hjConfig.loadSafe();
    if (!links.browser || !matchesAny(links.patterns, link.url) || window()?.platform !== "macos") return "pass";
    await openInApp(exec, links.browser, link.url);
    return "handled";
  } catch (error) {
    console.warn(`hj-config: could not open ${link.url} in the HJ Config browser: ${error?.message ?? error}`);
    return "pass";
  }
}
