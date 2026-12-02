// Picks a file's glyph from the hj-icons mod, and the theme colour to tint it with.
// The glyphs are one colour each, so they follow the theme in light and dark. Colour marks what a
// person writes (code, entry docs, data); settings and assets are muted, and what a tool makes
// (lock files, generated files, logs) is quiet. A folder has no glyph: a tree's chevron already
// says folder, and open or shut.
// Copied into each deployed mod folder by `just herdr-mods`; the glyphs stay in hj-icons, read by path.
const PACK = "mods/hj-icons/icons";

const seen = new Map();
/** One shared, frozen icon per "glyph tone" pair, so a lookup allocates nothing. A tone is a theme
 *  colour, or `quiet`: muted at half strength. Only ansi1 to ansi4 are used: a theme's magenta and
 *  cyan often sit too close to its red and blue to tell apart at this size. */
function icon(spec) {
  if (!seen.has(spec)) {
    const [glyph, tone] = spec.split(" "), quiet = tone === "quiet";
    seen.set(spec, Object.freeze({ path: `${PACK}/${glyph}.svg`, color: quiet ? "muted" : tone, opacity: quiet ? 0.5 : 1 }));
  }
  return seen.get(spec);
}

/** `{ "glyph tone": "key key …" }` as a Map from key to icon. A key the lookup could never reach
 *  (not lower case) or that two groups claim is a mistake in the table: it throws on load. */
function table(groups) {
  const out = new Map();
  for (const [spec, keys] of Object.entries(groups)) {
    for (const key of keys.split(" ")) {
      if (key !== key.toLowerCase() || out.has(key)) throw new Error(`file-icons: bad or repeated key ${key}`);
      out.set(key, icon(spec));
    }
  }
  return out;
}

// A whole name, or a name's start up to one of its dots: `.env` also names `.env.local`,
// `dockerfile` also `Dockerfile.dev`, `tsconfig` also `tsconfig.app.json`.
const NAMES = table({
  "npm ansi1": "package.json",
  "npm muted": ".npmrc",
  "rust ansi1": "cargo.toml",
  "go ansi4": "go.mod",
  "lock quiet": "package-lock.json pnpm-lock.yaml bun.lockb go.sum",
  "just ansi3": "justfile .justfile",
  "docker ansi4": "dockerfile docker-compose compose.yml compose.yaml",
  "docker muted": ".dockerignore",
  "git muted": ".gitignore .gitattributes .gitmodules .gitkeep .jjignore",
  "claude ansi3": "claude.md claude.local.md",
  "agent ansi2": "agents.md skill.md",
  "markdown ansi4": "readme",
  "license muted": "license licence copying notice",
  "key ansi3": ".env",
  "shell muted": ".envrc .zshrc .bashrc .profile makefile",
  "config muted": ".editorconfig",
  "typescript muted": "tsconfig",
  "javascript muted": "jsconfig",
  "vite muted": "vite.config vitest.config",
  "eslint muted": "eslint.config .eslintrc",
  "prettier muted": "prettier.config .prettierrc",
  "tailwind muted": "tailwind.config",
  "file quiet": ".ds_store .gdignore",
});

// What follows one of a name's dots; the longest match wins, so `app.test.ts` is a test.
const EXTENSIONS = table({
  "typescript ansi4": "ts mts cts",
  "typescript muted": "d.ts",
  "javascript ansi3": "js mjs cjs",
  // The glyph says React, the colour says which language.
  "react ansi4": "tsx",
  "react ansi3": "jsx",
  // The glyph says test, the colour says which language.
  "test ansi4": "test.ts spec.ts test.tsx spec.tsx test.mts",
  "test ansi3": "test.js spec.js test.jsx spec.jsx test.mjs test.cjs",
  "rust ansi1": "rs",
  "python ansi3": "py pyi ipynb",
  "go ansi4": "go",
  "nix ansi4": "nix",
  "godot ansi4": "gd",
  "godot muted": "tscn tres godot",
  "elixir ansi4": "ex exs",
  "lua ansi4": "lua",
  "swift ansi1": "swift",
  "java ansi1": "java",
  "markdown muted": "md mdx markdown",
  "mermaid ansi1": "mmd",
  "json ansi3": "json jsonc json5 jsonl",
  "toml muted": "toml",
  "config muted": "yaml yml ini conf cfg kdl properties",
  "html ansi1": "html htm",
  "css ansi4": "css",
  "sass ansi1": "scss sass",
  "shell ansi2": "sh bash zsh fish nu",
  "docker ansi4": "dockerfile",
  "database ansi4": "sql",
  "database muted": "sqlite sqlite3 db",
  "aseprite ansi2": "aseprite ase",
  "image muted": "png jpg jpeg gif webp avif ico bmp tiff heic svg",
  "video muted": "mp4 mov webm mkv",
  "audio muted": "mp3 wav flac ogg m4a",
  "archive muted": "zip tar gz tgz xz zst bz2 7z rar",
  "lock quiet": "lock",
  "key ansi3": "pem key crt cer pub",
  "text muted": "txt",
  "text quiet": "log",
  "text ansi1": "pdf",
  "table ansi2": "csv tsv xlsx xls",
  "font muted": "ttf otf woff woff2",
  // Made by a tool, never read: compiled code, and the ids, import records and checksums beside a source.
  "file quiet": "wasm bin exe dll so dylib o a uid import sha256 sha",
});

const FILE = icon("file muted");

/** Every icon a lookup can return, for the tests and for a view that shows the whole pack. */
export const ICONS = Object.freeze([...seen.values()]);

/** The icon for the file at `path` (a name is enough): `{ path, color, opacity }`, where `path` is
 *  the glyph for `svg()`, `color` names a `theme()` colour and `opacity` is 1, or less for a quiet file:
 *  `svg(icon.path).text_color(theme()[icon.color]).opacity(icon.opacity)`.
 *  Names match in any case. A name beats a name's start, which beats an extension; of two starts or
 *  two extensions the longer wins. A caller that draws many rows picks once and keeps the icon. */
export function fileIcon(path) {
  const name = path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1).toLowerCase();
  let found = NAMES.get(name);
  for (let dot = name.lastIndexOf("."); !found && dot > 0; dot = name.lastIndexOf(".", dot - 1)) found = NAMES.get(name.slice(0, dot));
  for (let dot = name.indexOf("."); !found && dot !== -1; dot = name.indexOf(".", dot + 1)) found = EXTENSIONS.get(name.slice(dot + 1));
  return found ?? FILE;
}
