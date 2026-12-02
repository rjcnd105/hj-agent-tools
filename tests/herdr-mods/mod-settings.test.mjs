import assert from "node:assert/strict";
import test from "node:test";
import { defaultsOf, fieldsOf, inspect, overridable, parseSettings, resolve, withValue, without } from "../../herdr/lib/mod-settings.js";

const decl = {
  mod: "sample", title: "Sample", enable: true,
  fields: [
    { key: "delay", type: "int", min: 2, max: 7, default: 4 },
    { key: "ratio", type: "number", min: 0, max: 1, step: 0.1, default: 0.5 },
    { key: "jump", type: "number", min: 2, max: 7, step: 3, default: 3 },
    { key: "offset", type: "number", min: -10, default: 2 },
    { key: "rows", type: "int", min: 1, max: 12, default: 5, parse: (raw, field) => {
      const n = Math.floor(Number(raw));
      return Number.isFinite(n) && n >= field.min ? Math.min(field.max, n) : undefined;
    } },
    { key: "label", type: "text", default: "Initial" },
    { key: "layout", type: "text", scope: "global", default: "main" },
    { key: "style", type: "select", options: ["quiet", { value: "bright", label: "Bright" }], default: "quiet" },
    { key: "colors.dark.text", type: "color", default: "#abcdef" },
    { key: "tags", type: "list", default: ["default"] },
    { key: "keys", type: "list", options: ["control", { value: "alt", label: "Option" }, "shift", "alt"], default: ["alt"] },
    { key: "binary", type: "path", nullable: true, scope: "project", default: null },
    { key: "font", type: "text", nullable: true, default: "Menlo" },
    { key: "patterns", type: "custom", default: [], parse: (value) => Array.isArray(value) ? value.map((v) => v.trim()) : undefined },
    { key: "speed", type: "custom", scope: "project", default: 2, parse: (raw, field) =>
      typeof raw === "number" && raw >= 0 && raw <= 5 ? raw * field.default : undefined },
  ],
};

const settings = (raw) => parseSettings(decl, raw);

test("fieldsOf supplies the optional first enabled row and defaults are independent of the declaration", () => {
  assert.equal(fieldsOf(decl)[0].label, "Enable Sample");
  assert.equal(fieldsOf({ ...decl, enable: false }).some(({ key }) => key === "enabled"), false);
  const initial = defaultsOf(decl);
  assert.equal(initial.enabled, true);
  assert.equal(initial.colors.dark.text, "#abcdef");
  initial.colors.dark.text = "#000000";
  initial.tags.push("changed");
  assert.equal(defaultsOf(decl).colors.dark.text, "#abcdef");
  assert.deepEqual(defaultsOf(decl).tags, ["default"]);
});

test("typed strings, numbers, lists and colors normalize file values, not input drafts", () => {
  assert.deepEqual(settings({
    enabled: false, delay: "6.6", ratio: "0.35", jump: 99, offset: "-1.25",
    rows: 22, label: " Name ", layout: "preview", style: "bright", colors: { dark: { text: " #abcdEF7 " } },
    tags: [" a ", "", 2, "a", "B"], keys: ["shift", "alt", " control ", "other", "alt"],
    binary: " ~/bin/test ", font: " ", patterns: [" name "], speed: 3, unknown: 1,
  }), {
    enabled: false, delay: 6, ratio: 0.35, jump: 99, offset: -1.25, rows: 12,
    label: "Name", layout: "preview", style: "bright", colors: { dark: { text: "#abcdEF7" } },
    tags: ["a", "a", "B"], keys: ["control", "alt", "shift"], binary: "~/bin/test", font: null,
    patterns: ["name"], speed: 6,
  });
  assert.equal(settings({ delay: -1 }).delay, 4);
  assert.equal(settings({ jump: 3.5 }).jump, 3.5);
  for (const zero of [null, false, [], " "]) {
    assert.equal(settings({ ratio: zero }).ratio, 0);
    assert.equal(settings({ delay: zero }).delay, 4);
  }
  for (const bad of [{}, { toString: null, valueOf: null }, "Infinity", "NaN", "16px"]) {
    assert.equal(settings({ offset: bad }).offset, 2);
  }
  assert.deepEqual(settings({ enabled: 0, label: "", style: "new", colors: { dark: { text: "#xyz789" } }, keys: false }), defaultsOf(decl));
});

test("layers preserve explicit falsy values and ignore invalid, unknown and Global-only Project settings", () => {
  const global = { enabled: true, delay: 6, rows: 9, font: " Monaco ", ratio: 0.9, label: "Custom", style: "bright", keys: ["shift"], binary: "safe", unknown: 9 };
  const project = { enabled: false, delay: -1, rows: 0, font: null, ratio: 0, label: " ", style: "invalid", keys: [],
    binary: "no", layout: "no", patterns: ["no"], speed: 5, tags: ["default"], unknown: 11 };
  const effective = resolve(decl, global, project);
  assert.deepEqual(effective, { ...settings(global), enabled: false, font: null, ratio: 0, keys: [], speed: 10, tags: ["default"] });
  for (const field of fieldsOf(decl)) {
    const lookup = field.key.split(".").reduce((value, segment) => value[segment], effective);
    assert.deepEqual(inspect(decl, global, project, field.key).value, lookup);
  }
  assert.deepEqual(inspect(decl, global, project, "font"), {
    default: "Menlo", global: "Monaco", project: null, value: null, source: "project", invalid: {},
  });
  for (const key of ["enabled", "ratio", "keys", "tags"]) assert.equal(inspect(decl, global, project, key).source, "project");
  assert.equal(inspect(decl, global, project, "label").source, "global");
  assert.deepEqual(inspect(decl, global, project, "label").invalid, { project: " " });
  assert.deepEqual(inspect(decl, { delay: null }, project, "delay").invalid, { global: null, project: -1 });
  assert.deepEqual(inspect(decl, global, project, "binary").invalid, {});
  assert.equal(inspect(decl, global, { ...project, speed: -1 }, "speed").source, "default");
  assert.equal(inspect(decl, { style: "quiet" }, {}, "style").source, "global");
  assert.deepEqual(decl.fields.filter((field) => !overridable(field)).map(({ key }) => key), ["layout", "binary", "patterns"]);
});

test("custom parse distinguishes missing files, rejected values and a broken existing file", () => {
  const bad = new Error("Expected editors array");
  const strict = { fields: [
    { key: "editors", type: "custom", default: [], parse: (raw) => {
      if (!Array.isArray(raw)) throw bad;
      return raw;
    } },
    { key: "show", type: "bool", default: true },
  ] };
  assert.deepEqual(parseSettings(strict, null), { editors: [], show: true });
  assert.deepEqual(resolve(strict, null, { show: false }), { editors: [], show: false });
  assert.throws(() => parseSettings(strict, {}), (error) => error === bad);
  assert.throws(() => inspect(strict, { editors: false }, null, "editors"), (error) => error === bad);
  assert.deepEqual(parseSettings(strict, { editors: [], show: false }), { editors: [], show: false });
  const projectCustom = { fields: [{ ...strict.fields[0], scope: "project" }] };
  assert.throws(() => resolve(projectCustom, { editors: [] }, { editors: false }), (error) => error === bad);
  assert.deepEqual(resolve(projectCustom, { editors: [] }, {}), { editors: [] });
});

test("a broken Global value is hidden by a valid Project value in both resolve and inspect", () => {
  const bad = new Error("Invalid editor list");
  const settings = { fields: [{ key: "editors", type: "custom", scope: "project", default: [], parse: (value) => {
    if (!Array.isArray(value)) throw bad;
    return value;
  } }] };
  const global = { editors: false };
  const project = { editors: ["first valid layer"] };
  const result = resolve(settings, global, project);
  assert.deepEqual(result, project);
  assert.deepEqual(inspect(settings, global, project, "editors"), {
    default: [], global: undefined, project: project.editors, value: result.editors, source: "project", invalid: { global: false },
  });
  assert.throws(() => resolve(settings, global, {}), (error) => error === bad);
  assert.throws(() => inspect(settings, global, {}, "editors"), (error) => error === bad);
});

test("dotted updates keep unknown siblings, remove only empty ancestors, and never follow inherited keys", () => {
  const raw = { colors: { dark: { text: "#ffffff", future: 8 }, light: { text: "#000000" } }, other: true };
  const next = withValue(raw, "colors.dark.text", null);
  assert.equal(raw.colors.dark.text, "#ffffff");
  assert.equal(next.colors.dark.text, null);
  assert.deepEqual(without(next, "colors.dark.text"), { ...raw, colors: { ...raw.colors, dark: { future: 8 } } });
  assert.deepEqual(without({ colors: { light: { text: "#000000" } } }, "colors.light.text"), {});
  assert.deepEqual(without({ other: false }, "other.child"), { other: false });
  assert.equal(inspect(decl, Object.create({ enabled: false }), null, "enabled").source, "default");
  const literal = withValue({}, "__proto__.literal", 1);
  assert.equal(Object.getPrototypeOf(literal), Object.prototype);
  assert.equal(Object.hasOwn(literal, "__proto__"), true);
  assert.deepEqual(without(literal, "__proto__.literal"), {});
});
