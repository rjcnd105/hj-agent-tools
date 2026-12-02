/** @typedef {{ id: string, label: string, state: "stale" | "done" }} InitTarget */
/** @typedef {{ root: string, cwd: string }} Project */
/** @typedef {{ exec: (cmd: string, args: string[], options: { timeout: number }) => Promise<{ code: number, stdout: string, stderr: string }> }} InitIo */

const PRESET_TIMEOUT_MS = 8_000;

export default {
  mod: "hj-team",
  title: "Team",
  icon: "mods/workspace-chrome/terminal.svg",
  envVars: ["HERDR_MOD_HJ_TEAM_DIR", "HC_TEAM_PRESETS_DIR"],
  file: "_config.json",
  enable: true,
  fields: [],
  init: [{
    id: "project-overlays",
    label: "Project Overlays",
    description: "Sync this project's hc-team overrides to the current global presets. A preset with no override uses the global preset as is.",
    /** @param {InitIo} io @param {Project} project @returns {Promise<InitTarget[]>} */
    async targets(io, project) {
      const result = await io.exec("hc-team", ["preset", "list", "--cwd", project.cwd, "--json"], { timeout: PRESET_TIMEOUT_MS });
      if (result.code !== 0) {
        let message;
        try { message = JSON.parse(result.stdout)?.error?.message; } catch { /* A process failure may not have JSON output. */ }
        throw new Error(message || result.stderr?.trim() || `hc-team preset list exited ${result.code}`);
      }
      const { presets, errors } = JSON.parse(result.stdout) ?? {};
      // The CLI can omit unreadable presets and still exit successfully.
      if (Array.isArray(errors) && errors.length) {
        throw new Error(errors.map(({ id, message }) => `${id}: ${message}`).join("\n"));
      }
      if (!Array.isArray(presets)) throw new Error("hc-team preset list did not return a presets array.");
      // A preset without an override needs nothing here: overrides are written when a project setting is edited.
      return presets.filter(({ overlay }) => overlay?.state !== "none").map(({ id, name, overlay }) => {
        if (overlay?.state === "broken") throw new Error(overlay.error?.message || `Project overlay for ${id} is invalid.`);
        if ((overlay?.state !== "docs" && overlay?.state !== "config") || typeof overlay.outdated !== "boolean") {
          throw new Error(`Missing overlay status for ${id}.`);
        }
        // The CLI knows whether a docs-only or configured overlay needs an update.
        return { id, label: name, state: overlay.outdated ? "stale" : "done" };
      });
    },
    /** @param {InitTarget} target @param {Project} project */
    command(target, project) {
      if (target.state === "stale") return { cmd: "hc-team", args: ["update-project", target.id, "--cwd", project.cwd], timeout: PRESET_TIMEOUT_MS };
      throw new Error("This project overlay is already up to date.");
    },
    /** @param {InitTarget} target @param {Project} project */
    agent(target, project) {
      return [
        `Review this project's override of the hc-team preset ${JSON.stringify(target.id)} at ${JSON.stringify(project.cwd)} against the current global preset.`,
        "Use the specified preset ID and working directory for <id> and <cwd> in every command.",
        "First run `hc-team overlay show <id> --cwd <cwd> --json` to read the existing `mergedPreset`, `globalSha`, and `overlaySha`.",
        "Keep only the settings this project still needs to differ from the global preset, and preserve unrelated settings in the full `mergedPreset`.",
        "Write only with `hc-team overlay save <id> --cwd <cwd> --merged --stdin --expected-global-sha <globalSha>`, passing the complete edited preset on stdin. If `overlaySha` is present, add `--update --expected-sha <overlaySha>`.",
        "Then run `hc-team update-project <id> --cwd <cwd>` to record the current global version.",
        "Do not edit files directly or change the global preset. On conflict, reread the overlay before retrying.",
      ].join("\n");
    },
  }],
};
