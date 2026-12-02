// Builds herdr/hj-icons/icons from two pinned npm packages: Lucide's outline glyphs for kinds of
// file, and Simple Icons' brand marks for languages and tools. It reads only their SVG and licence
// files and runs none of their code. Every glyph is one colour, so a mod tints it with a theme colour.
import { execFileSync } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const PACKAGES = { lucide: "lucide-static@1.88.0", simple: "simple-icons@16.40.0" };
const LICENCES = { lucide: ["LICENSE", "LICENSE-lucide.txt"], simple: ["LICENSE.md", "LICENSE-simple-icons.txt"] };
// Name in the pack: name in the package. herdr/lib/file-icons.js names glyphs by the pack name.
const GLYPHS = {
  lucide: {
    file: "file", text: "file-text", image: "image", video: "film", audio: "music", archive: "file-archive",
    lock: "lock", key: "key-round", database: "database", shell: "terminal", config: "sliders-horizontal",
    json: "braces", license: "scroll-text", test: "flask-conical", font: "type", table: "table", agent: "bot",
  },
  simple: {
    typescript: "typescript", javascript: "javascript", react: "react", rust: "rust", python: "python", go: "go",
    nix: "nixos", godot: "godotengine", elixir: "elixir", lua: "lua", swift: "swift", java: "openjdk",
    markdown: "markdown", mermaid: "mermaid", html: "html5", css: "css", sass: "sass", docker: "docker", git: "git",
    npm: "npm", just: "just", claude: "claude", aseprite: "aseprite", tailwind: "tailwindcss", vite: "vite",
    eslint: "eslint", prettier: "prettier", toml: "toml",
  },
};

const XMLNS = 'xmlns="http://www.w3.org/2000/svg"';
const body = (source) => source.replace(/<!--[\s\S]*?-->/g, "").match(/<svg[^>]*>([\s\S]*)<\/svg>/)[1]
  .replace(/<title>[\s\S]*?<\/title>/, "").replace(/\s+/g, " ").replace(/> </g, "><").replace(/ \/>/g, "/>").trim();
const WRAP = {
  lucide: (inner) => `<svg ${XMLNS} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${inner}</svg>\n`,
  // A brand mark fills its whole box; the margin matches the room Lucide leaves around a glyph.
  simple: (inner) => `<svg ${XMLNS} viewBox="-2 -2 28 28" fill="currentColor">${inner}</svg>\n`,
};

const pack = fileURLToPath(new URL("../hj-icons/", import.meta.url));
const out = join(pack, "icons");
const work = await mkdtemp(join(tmpdir(), "hj-icons-"));
try {
  await rm(out, { recursive: true, force: true });
  await mkdir(out, { recursive: true });
  for (const [source, spec] of Object.entries(PACKAGES)) {
    const dir = join(work, source);
    await mkdir(dir);
    execFileSync("npm", ["pack", "--silent", "--pack-destination", dir, spec], { stdio: ["ignore", "ignore", "inherit"] });
    const [archive] = (await readdir(dir)).filter((name) => name.endsWith(".tgz"));
    execFileSync("tar", ["xzf", join(dir, archive), "-C", dir]);
    for (const [name, original] of Object.entries(GLYPHS[source])) {
      const svg = await readFile(join(dir, "package", "icons", `${original}.svg`), "utf8");
      await writeFile(join(out, `${name}.svg`), WRAP[source](body(svg)));
    }
    const [from, to] = LICENCES[source];
    await copyFile(join(dir, "package", from), join(pack, to));
  }
} finally {
  await rm(work, { recursive: true, force: true });
}
console.log(`${(await readdir(out)).length} glyphs in ${out}`);
