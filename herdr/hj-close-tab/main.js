// Guard Cmd+W (`tab.close`): ask via Herdr's confirm dialog if the target tab
// has any agent in working, blocked, or done state; otherwise close at once.
// Bound through `mod.open:hj-close-tab` so it works across every layout.

import { View, div } from "gpui-kit";
import { agents, checking, closeOverlay, focused, openOverlay, panes, props, run, spaces } from "herdr";
import { planTabClose } from "./model.js";

let activeConfirmId = null;

export default class CloseTabGuard extends View {
  init() {
    if (checking()) return;
    const overlay = props()?.overlay;
    if (!overlay) return;

    const plan = planTabClose({
      spaces: spaces(),
      focused: focused(),
      agents: agents(),
      panes: panes(),
    });

    closeOverlay(overlay);

    if (plan.action === "close") {
      run("tab.close", { id: plan.tabId });
      return;
    }

    if (plan.action === "confirm") {
      if (activeConfirmId) {
        try { closeOverlay(activeConfirmId); } catch {}
      }
      activeConfirmId = openOverlay({
        mod: "confirm",
        kind: "dialog",
        width: 440,
        height: plan.height,
        props: plan.props,
      });
    }
  }

  render() {
    return div();
  }
}
