import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import test from "node:test";
import { Script } from "node:vm";
import { createModConfig } from "../../herdr/lib/mod-config.js";
import { overridable } from "../../herdr/lib/mod-settings.js";

const herdr = new URL("../../herdr/", import.meta.url);

test("all mod declarations are standalone and document nullable fallbacks", async () => {
  for (const entry of await readdir(herdr, { withFileTypes: true })) {
    if (!entry.isDirectory() || !entry.name.startsWith("hj-")) continue;
    const filename = `${entry.name}/settings.js`;
    const source = await readFile(new URL(filename, herdr), "utf8").catch((error) => {
      if (error.code !== "ENOENT") throw error;
      return null;
    });
    if (source === null) continue;
    assert.match(source, /^export\s+default\s+\{/m, filename);
    assert.doesNotMatch(source, /\bimport\s*\(/, filename);
    // A script cannot contain a static import or re-export. Remove the declaration's only export.
    assert.doesNotThrow(() => new Script(source.replace(/^export\s+default\s+\{/m, "void {"), { filename }));
    const { default: settings } = await import(new URL(filename, herdr));
    for (const { key, nullable, placeholder } of settings.fields) {
      if (nullable) assert.ok(typeof placeholder === "string" && placeholder.trim(), `${filename}: ${key} needs a fallback placeholder`);
    }
  }
});

// Expected values are independent of the declarations, including former fixed runtime fallbacks.
const fixtures = {
  "hj-agents": {
    defaults: { serversEnabled: true },
    valid: [
      { serverPollMs: "5000.8", serverRefreshMs: 750, narrowSidebarPx: 44, serversEnabled: false, hcTeamBin: " ~/bin/hc-team " },
      { serversEnabled: false },
    ],
    invalid: { serverPollMs: 1999.9, serverRefreshMs: "fast", narrowSidebarPx: 43, serversEnabled: "false", hcTeamBin: "   " },
    globalOnly: [],
  },
  "hj-changes": {
    defaults: { maxWorktrees: 8 },
    valid: [
      { pollMs: "1000.9", maxWorktrees: 3.8, statusJobs: 2, claudeDir: " ~/.claude-alt ", menuMod: " my-menu ", reviewMod: " my-review " },
      { maxWorktrees: 3 },
    ],
    invalid: { pollMs: 999, maxWorktrees: 0, statusJobs: "many", claudeDir: false, menuMod: " ", reviewMod: 5 },
    globalOnly: [],
  },
  "hj-files": {
    defaults: {},
    valid: [
      { pollMs: 3500, perFolderLimit: "10.6", totalLimit: 200, menuMod: " my-files-menu " },
      {},
    ],
    invalid: { pollMs: "", perFolderLimit: 0.9, totalLimit: -1, menuMod: [] },
    globalOnly: [],
  },
  "hj-desk": {
    defaults: { stateDir: null },
    valid: [{ stateDir: " ~/Desk State " }, { stateDir: "~/Desk State" }],
    invalid: { stateDir: false },
    globalOnly: ["stateDir"],
  },
  "hj-menu": {
    file: "editors.json",
    defaults: { editors: [
      { label: "Zed", bundle: "dev.zed.Zed-Preview" },
      { label: "Cursor", bundle: "com.todesktop.230313mzl4w4u92" },
    ] },
    valid: [
      { editors: [{ label: " Editor A ", bundle: "com.example.a", extra: "preserved" }, { label: "Editor B", bundle: "com.example.b" }] },
      { editors: [{ label: " Editor A ", bundle: "com.example.a", extra: "preserved" }, { label: "Editor B", bundle: "com.example.b" }] },
    ],
    globalOnly: ["editors"],
  },
  "hj-review": {
    defaults: { codeFontSize: 13, codeLineHeight: 1.8, codeFontFamily: null },
    valid: [
      { codeFontSize: "19.5", codeLineHeight: "1.45", codeFontFamily: " Test Mono " },
      { codeFontSize: 20, codeLineHeight: 1.5, codeFontFamily: "Test Mono" },
    ],
    invalid: { codeFontSize: false, codeLineHeight: "  ", codeFontFamily: 12 },
    globalOnly: [],
  },
  "hj-team": {
    file: "_config.json",
    envVars: ["HERDR_MOD_HJ_TEAM_DIR", "HC_TEAM_PRESETS_DIR"],
    defaults: {},
    valid: [
      { hcTeamBin: " ~/bin/hc-team ", presetTimeoutMs: "1000.9", stopTimeoutMs: 5120, launchTimeoutMs: 11000, visiblePresetRows: "18.9" },
      {},
    ],
    invalid: { hcTeamBin: "   ", presetTimeoutMs: "fast", stopTimeoutMs: 4999, launchTimeoutMs: 9999, visiblePresetRows: 0.9 },
    globalOnly: [],
  },
  "hj-usage": {
    envVars: [],
    defaults: {
      openrouter: { keyFile: "~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env", managementKeyFile: null },
      azure: { credentialsFile: "~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env", subscriptionId: null, scope: null,
        services: ["Foundry Tools", "Foundry Models", "Foundry IQ", "Cognitive Services", "Azure OpenAI", "Azure AI Services", "Azure Machine Learning"] },
    },
    valid: [
      {
        openrouter: { keyFile: " ~/keys/usage.env ", managementKeyFile: "" }, codex: { authFile: "~/auth.json" },
        antigravity: { command: " agy " }, opencode: { command: "" },
        azure: { credentialsFile: "", subscriptionId: " sub-1 ", scope: " ", command: "~/bin/az",
          services: [" Azure OpenAI ", "", 17, "Azure OpenAI", "Foundry Tools"] },
      },
      {
        openrouter: { keyFile: " ~/keys/usage.env ", managementKeyFile: "" },
        azure: { credentialsFile: "~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env", subscriptionId: " sub-1 ", scope: " ",
          services: ["Azure OpenAI", "Azure OpenAI", "Foundry Tools"] },
      },
    ],
    invalid: { openrouter: { keyFile: false }, codex: { authFile: 7 }, antigravity: "agy", azure: { credentialsFile: {}, services: "Azure OpenAI" } },
    globalOnly: ["openrouter.keyFile", "openrouter.managementKeyFile", "azure.credentialsFile", "azure.services"],
  },
};

const standardEnabledMods = new Set(["hj-changes", "hj-files", "hj-team", "hj-usage"]);
for (const [mod, fixture] of Object.entries(fixtures)) {
  const file = fixture.file ?? "config.json";
  const withDefaultEnabled = (config) => standardEnabledMods.has(mod) ? { enabled: true, ...config } : config;
  test(`${mod} reads existing ${file} files with legacy defaults and normalization`, async (t) => {
    const { default: settings } = await import(new URL(`${mod}/settings.js`, herdr));
    assert.equal(settings.enable === true, standardEnabledMods.has(mod));
    assert.deepEqual(settings.fields.filter((field) => !overridable(field)).map((field) => field.key), fixture.globalOnly);
    const dir = `/home/test/.herdr/${mod}`;
    const path = `${dir}/${file}`;
    let raw = null;
    const envLookups = [];
    const loader = createModConfig({
      settings,
      home: () => "/home/test",
      exec: async (_cmd, args) => { envLookups.push(args); return { code: 1 }; },
      readTextFile: async (requested) => { assert.equal(requested, path); return raw; },
    });
    assert.deepEqual(await loader.load(), { dir, path, raw: null, config: withDefaultEnabled(fixture.defaults), exists: false });
    const envVars = fixture.envVars ?? [`HERDR_MOD_${mod.toUpperCase().replaceAll("-", "_")}_DIR`];
    assert.deepEqual(envLookups, envVars.map((name) => [name]));

    const [valid, expected] = fixture.valid;
    raw = JSON.stringify({ ...valid, extra: "ignored" });
    assert.deepEqual(await loader.load(), { dir, path, raw, config: withDefaultEnabled(expected), exists: true });

    if (fixture.invalid) {
      raw = JSON.stringify(fixture.invalid);
      assert.deepEqual(await loader.load(), { dir, path, raw, config: withDefaultEnabled(fixture.defaults), exists: true });
    }

    if (mod === "hj-menu") {
      raw = '{"editors":[]}';
      assert.deepEqual((await loader.load()).config, { editors: [] });
      const logger = t.mock.method(console, "error", () => {});
      const editorsError = { name: "Error", message: 'Expected an "editors" array of { "label", "bundle" } entries.' };
      const documentError = { name: "Error", message: `${path} isn't a JSON object` };
      const invalidFiles = [
        ["{}", editorsError],
        ["[]", documentError],
        ["null", documentError],
        ['{"editors":[{"label":" ","bundle":"invalid/bundle"}]}', editorsError],
        ["{ invalid JSON", { name: "SyntaxError" }],
      ];
      for (const [broken, error] of invalidFiles) {
        raw = broken;
        await assert.rejects(loader.load(), error);
        const { error: actual, ...safe } = await loader.loadSafe();
        assert.equal(actual.name, error.name);
        if (error.message) assert.equal(actual.message, error.message);
        assert.deepEqual(safe, { dir, path, raw: undefined, config: fixture.defaults, exists: false });
      }
      assert.equal(logger.mock.callCount(), invalidFiles.length);
    } else if (mod === "hj-review") {
      raw = '{"codeFontSize":100,"codeLineHeight":0.5}';
      assert.deepEqual((await loader.load()).config, { codeFontSize: 24, codeLineHeight: 1.2, codeFontFamily: null });
    } else if (mod === "hj-usage") {
      raw = '{"azure":{"services":[]}}';
      assert.deepEqual((await loader.load()).config, withDefaultEnabled({ ...fixture.defaults, azure: { ...fixture.defaults.azure, services: [] } }));
    }
  });
}
