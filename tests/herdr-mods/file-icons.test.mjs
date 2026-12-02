import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import test from "node:test";
import { fileIcon, ICONS } from "../../herdr/lib/file-icons.js";

const pack = new URL("../../herdr/hj-icons/icons/", import.meta.url);
const glyph = (name) => fileIcon(name).path.replace(/^mods\/hj-icons\/icons\/|\.svg$/g, "");
// "glyph tone": the tone is the theme colour, or `quiet` for muted at less than full strength.
const look = (name) => `${glyph(name)} ${fileIcon(name).opacity < 1 ? "quiet" : fileIcon(name).color}`;

test("a name beats a name's start, which beats an extension, and the longer match wins", () => {
  // Extension, and the longest of two.
  assert.equal(look("main.ts"), "typescript ansi4");
  assert.equal(look("types.d.ts"), "typescript muted");
  assert.equal(look("app.test.ts"), "test ansi4");
  assert.equal(look("app.spec.jsx"), "test ansi3");
  assert.equal(look("archive.tar.gz"), "archive muted");
  // A whole name beats its extension.
  assert.equal(look("package.json"), "npm ansi1");
  assert.equal(look("data.json"), "json ansi3");
  assert.equal(look("Cargo.toml"), "rust ansi1");
  assert.equal(look("pnpm-lock.yaml"), "lock quiet");
  // A name's start, up to a dot, beats the extension after it.
  assert.equal(look("tsconfig.app.json"), "typescript muted");
  assert.equal(look("vite.config.ts"), "vite muted");
  assert.equal(look(".env.local"), "key ansi3");
  assert.equal(look("Dockerfile.dev"), "docker ansi4");
  assert.equal(look("README.ko.md"), "markdown ansi4");
  assert.equal(look("notes.md"), "markdown muted");
  // A start must end at a dot: these only look like `.env` and `readme`.
  assert.equal(look(".envrc"), "shell muted");
  assert.equal(look("readme-draft.md"), "markdown muted");
});

test("what a tool makes is quiet: muted, at less than full strength", () => {
  for (const name of ["Cargo.lock", "go.sum", "debug.log", "player.gd.uid", "sprite.png.import", "app.wasm", ".DS_Store"]) {
    assert.deepEqual([fileIcon(name).color, fileIcon(name).opacity < 1], ["muted", true], name);
  }
  // The source beside a generated file keeps its own icon.
  assert.equal(look("player.gd"), "godot ansi4");
  assert.equal(look("sprite.png"), "image muted");
});

test("names match in any case, as a whole path or a bare name, and unknown ones get the plain file", () => {
  assert.equal(look("CLAUDE.md"), "claude ansi3");
  assert.equal(look("/repo/skills/x/SKILL.md"), "agent ansi2");
  assert.equal(look("C:\\repo\\Main.RS"), "rust ansi1");
  for (const name of ["unknown", ".hidden", "weird.xyz", "trailing.", ".", ""]) assert.equal(look(name), "file muted", name);
});

test("the pack holds exactly the glyphs the table names, each tinted with one of four hues or muted", async () => {
  // Magenta and cyan (ansi5, ansi6) are left out: themes often put them too close to red and blue.
  const colors = new Set(["muted", "ansi1", "ansi2", "ansi3", "ansi4"]);
  for (const { path, color, opacity } of ICONS) {
    assert.match(path, /^mods\/hj-icons\/icons\/[a-z-]+\.svg$/);
    assert.ok(colors.has(color), `${path}: ${color} is not a colour the pack uses`);
    assert.ok(opacity === 1 || (color === "muted" && opacity > 0 && opacity < 1), `${path}: only a muted icon is quiet`);
  }
  const named = [...new Set(ICONS.map(({ path }) => path.split("/").pop()))].sort();
  assert.deepEqual((await readdir(pack)).sort(), named);
  // A lookup returns one of these shared icons, never a new object.
  assert.ok(ICONS.includes(fileIcon("main.ts")) && ICONS.includes(fileIcon("unknown")) && ICONS.includes(fileIcon("Cargo.lock")));
});

test("every glyph is one colour, so svg() can tint it", async () => {
  for (const name of await readdir(pack)) {
    const source = await readFile(new URL(name, pack), "utf8");
    const paints = [...source.matchAll(/\b(?:fill|stroke|color|stop-color)="([^"]*)"/g)].map((match) => match[1]);
    assert.deepEqual(paints.filter((paint) => paint !== "none" && paint !== "currentColor"), [], name);
    assert.doesNotMatch(source, /<style|style=|url\(|<image|<text/, name);
  }
});
