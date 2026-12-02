// hj-icons holds the file glyphs that other mods draw by path (herdr/lib/file-icons.js picks one).
// It needs no layout block. Opened anyway (`herdr-app do mod.open '{"name":"hj-icons"}'`), it shows
// sample names with their icons, one for every glyph in the pack.
import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { theme } from "herdr";
import { fileIcon } from "./file-icons.js";

// mod.json's overlay height fits these: 4 to a row, 26 px a row, 12 px around.
const SAMPLES = [
  "main.ts", "types.d.ts", "App.tsx", "App.jsx",
  "index.js", "app.test.ts", "app.spec.js", "main.rs",
  "Cargo.toml", "Cargo.lock", "main.py", "main.go",
  "flake.nix", "player.gd", "level.tscn", "app.ex",
  "init.lua", "App.swift", "Main.java", "index.html",
  "site.css", "site.scss", "query.sql", "data.sqlite",
  "run.sh", "Dockerfile", "justfile", "package.json",
  "tsconfig.json", "vite.config.ts", "eslint.config.js", ".prettierrc",
  "tailwind.config.js", "config.toml", "config.yaml", "data.json",
  "README.md", "notes.md", "flow.mmd", "CLAUDE.md",
  "AGENTS.md", "LICENSE", ".gitignore", ".env.local",
  "id_ed25519.pub", "notes.txt", "debug.log", "report.pdf",
  "table.csv", "sprite.aseprite", "photo.png", "clip.mp4",
  "song.mp3", "bundle.zip", "Geist.ttf", "sprite.png.import",
  "unknown",
];

export default class Icons extends View {
  render() {
    const t = theme();
    return v_flex().id("hj-icons").size_full().p(12).bg(t.background).text_color(t.foreground).text_size(13).overflow_y_scrollbar()
      .child(h_flex().flex_wrap().children(SAMPLES.map((name, i) => {
        const icon = fileIcon(name);
        return h_flex().id(`hj-icons-${i}`).w(168).h(26).flex_none().gap(7).items_center()
          .child(svg(icon.path).size(14).flex_none().text_color(t[icon.color]).opacity(icon.opacity))
          .child(div().flex_1().min_w(0).truncate().child(name));
      })));
  }
}
