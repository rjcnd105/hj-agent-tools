#!/usr/bin/env node
/**
 * Repository structure, context-surface, and domain-doc verifier.
 * Encodes file-size caps, Rust inline-test ratchets, search-noise hygiene,
 * and AGENTS.md / GLOSSARY-MAP.md link integrity as an executable check.
 */
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { dirname, extname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const JSON_OUT = process.argv.includes('--json');

const SOURCE_EXTS = new Set(['.rs', '.js', '.mjs', '.cjs', '.ts', '.tsx', '.py']);
const DEFAULT_MAX_LINES = 1500;
const DEFAULT_MAX_INLINE_RUST_TEST_LINES = 400;
const MAX_AGENTS_MD_LINES = 80;

// Ratcheted ceilings for pre-existing monoliths.
// Lower these as files are split; never add new files here.
const LEGACY_LINE_RATCHET = {
  'crates/ade/src/store.rs': 1550,
  'crates/hj-desk/app/src/desk.rs': 3100,
  'crates/hj-desk/app/src/desk/detail.rs': 3550,
  'crates/hj-desk/app/src/desk/graph.rs': 3800,
  'crates/hj-desk/app/src/desk/menus.rs': 2500,
  'crates/hj-desk/app/src/desk/settings.rs': 3550,
  'crates/hj-desk/app/src/desk/tickets.rs': 2050,
  'crates/hj-desk/app/src/model.rs': 2700,
  'crates/hj-desk/core/src/action.rs': 2900,
  'external/chrome-extensions/ego-recorder/src/derive.rs': 2050,
  'herdr/hj-team/main.js': 3800,
  'skills/hj-team/scripts/hj-teamd.rs': 4300,
};

const LEGACY_INLINE_RUST_TEST_RATCHET = {
  'crates/hj-desk/app/src/desk/palette.rs': 600,
  'crates/hj-desk/app/src/model.rs': 600,
  'crates/hj-desk/providers/src/jira.rs': 700,
  'external/chrome-extensions/ego-recorder/src/derive.rs': 1050,
  'external/chrome-extensions/ego-recorder/src/host.rs': 550,
};

const REQUIRED_SEARCH_EXCLUDES = [
  'crates/hj-desk/vendor/',
  'crates/hj-desk/e2e/.e2e/',
  'herdr/hj-review/lezer/',
  'herdr/hj-icons/icons/',
];

function isTestPath(rel) {
  return (
    rel.startsWith('tests/') ||
    rel.includes('/tests/') ||
    rel.includes('/test/') ||
    rel.includes('/e2e/') ||
    rel.endsWith('_tests.rs') ||
    rel.endsWith('/tests.rs') ||
    rel.endsWith('.test.mjs') ||
    rel.endsWith('.test.js') ||
    rel.endsWith('.test.ts') ||
    rel.startsWith('tools/')
  );
}

function countLines(text) {
  if (!text.length) return 0;
  let n = 1;
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10) n++;
  }
  return text.endsWith('\n') ? n - 1 : n;
}

function scanRustBraceDelta(lines, startLine) {
  let depth = 0;
  let started = false;
  let blockCommentDepth = 0;
  let inString = false;
  let rawHashes = -1; // >= 0 when inside r#*"..."#*

  for (let k = startLine; k < lines.length; k++) {
    const line = lines[k];
    for (let c = 0; c < line.length; c++) {
      const ch = line[c];
      const next = line[c + 1];

      if (blockCommentDepth > 0) {
        if (ch === '/' && next === '*') {
          blockCommentDepth++;
          c++;
        } else if (ch === '*' && next === '/') {
          blockCommentDepth--;
          c++;
        }
        continue;
      }

      if (rawHashes >= 0) {
        if (ch === '"') {
          let h = 0;
          while (h < rawHashes && line[c + 1 + h] === '#') h++;
          if (h === rawHashes) {
            c += rawHashes;
            rawHashes = -1;
          }
        }
        continue;
      }

      if (inString) {
        if (ch === '\\') {
          c++;
        } else if (ch === '"') {
          inString = false;
        }
        continue;
      }

      if (ch === '/' && next === '/') break;
      if (ch === '/' && next === '*') {
        blockCommentDepth = 1;
        c++;
        continue;
      }

      // Raw string literal: r"..." or r#"..."# (or br#"..."#)
      if ((ch === 'r' || (ch === 'b' && next === 'r')) && (c === 0 || !/[A-Za-z0-9_]/.test(line[c - 1]))) {
        let p = ch === 'b' ? c + 2 : c + 1;
        let hashes = 0;
        while (line[p] === '#') {
          hashes++;
          p++;
        }
        if (line[p] === '"') {
          rawHashes = hashes;
          c = p;
          continue;
        }
      }

      if (ch === '"') {
        inString = true;
        continue;
      }

      // Char or byte-char literal: 'x', '\'', '\\', '\x7d', '\u{7d}' (never Rust lifetimes like 'a)
      if (ch === "'") {
        const charMatch = line
          .slice(c)
          .match(/^'(?:\\(?:['"\\nrt0]|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]{1,6}\})|[^'\\])'/);
        if (charMatch) {
          c += charMatch[0].length - 1;
          continue;
        }
      }

      if (ch === '{') {
        depth++;
        started = true;
      } else if (ch === '}') {
        depth--;
      }
    }
    if (started && depth <= 0) return k;
  }
  return lines.length - 1;
}

function countInlineRustTestLines(text) {
  const lines = text.split('\n');
  let inlineTestLines = 0;
  for (let i = 0; i < lines.length; i++) {
    if (!/^\s*#\[cfg\(test\)\]/.test(lines[i])) continue;
    let j = i + 1;
    while (j < lines.length && /^\s*(#\[|\/\/|$)/.test(lines[j])) j++;
    if (j >= lines.length || !/^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{/.test(lines[j])) {
      continue;
    }
    const endLine = scanRustBraceDelta(lines, j);
    inlineTestLines += endLine - i + 1;
    i = endLine;
  }
  return inlineTestLines;
}

function checkMarkdownPointers(relPath, violations) {
  const abs = resolve(ROOT, relPath);
  if (!existsSync(abs)) {
    violations.push({ kind: 'doc-missing', file: relPath, message: 'Required guide file is missing' });
    return 0;
  }
  const text = readFileSync(abs, 'utf8');
  const lines = countLines(text);
  const linkRe = /\[[^\]]+\]\((\.[^)#\s]+)(?:#[^)\s]*)?\)/g;
  for (const m of text.matchAll(linkRe)) {
    const target = resolve(dirname(abs), m[1]);
    if (!existsSync(target)) {
      violations.push({
        kind: 'broken-pointer',
        file: relPath,
        message: `Broken local link: ${m[1]}`,
      });
    }
  }
  return lines;
}

// Claude Code always loads these files from a plugin's root, and no manifest field turns that off.
const PLUGIN_ROOT_AUTOLOADS = ['.mcp.json', '.lsp.json'];

function checkPluginRootLeaks(violations) {
  const marketplace = JSON.parse(readFileSync(resolve(ROOT, '.claude-plugin/marketplace.json'), 'utf8'));
  if (!marketplace.plugins.some(plugin => resolve(ROOT, plugin.source) === ROOT)) return;
  for (const file of PLUGIN_ROOT_AUTOLOADS) {
    if (!existsSync(resolve(ROOT, file))) continue;
    violations.push({
      kind: 'plugin-root-leak',
      file,
      message: `${file} at the repository root ships with the Claude plugin to every project; keep it in the project it serves`,
    });
  }
}

function run() {
  const violations = [];
  checkPluginRootLeaks(violations);
  const rgFiles = execFileSync('rg', ['--files'], { cwd: ROOT, encoding: 'utf8' })
    .split('\n')
    .filter(Boolean);

  let searchLines = 0;
  let searchBytes = 0;
  const largestProd = [];

  for (const rel of rgFiles) {
    for (const excluded of REQUIRED_SEARCH_EXCLUDES) {
      if (rel.startsWith(excluded)) {
        violations.push({
          kind: 'search-noise',
          file: rel,
          message: `Excluded path leaked into default ripgrep search (${excluded})`,
        });
      }
    }
    const abs = resolve(ROOT, rel);
    let buf;
    try {
      const st = statSync(abs);
      if (!st.isFile()) continue;
      buf = readFileSync(abs);
    } catch {
      continue;
    }
    searchBytes += buf.length;
    const text = buf.toString('utf8');
    const lines = countLines(text);
    searchLines += lines;

    const ext = extname(rel);
    if (!SOURCE_EXTS.has(ext) || isTestPath(rel)) continue;

    largestProd.push({ file: rel, lines });

    const limit = LEGACY_LINE_RATCHET[rel] ?? DEFAULT_MAX_LINES;
    if (lines > limit) {
      violations.push({
        kind: 'file-size',
        file: rel,
        lines,
        limit,
        message: `${rel} has ${lines} lines (limit ${limit})`,
      });
    }

    if (ext === '.rs') {
      const inlineTests = countInlineRustTestLines(text);
      const testLimit = LEGACY_INLINE_RUST_TEST_RATCHET[rel] ?? DEFAULT_MAX_INLINE_RUST_TEST_LINES;
      if (inlineTests > testLimit) {
        violations.push({
          kind: 'inline-rust-tests',
          file: rel,
          inlineTests,
          limit: testLimit,
          message: `${rel} has ${inlineTests} inline #[cfg(test)] lines (limit ${testLimit})`,
        });
      }
    }
  }

  // Flag stale ratchet entries when a file drops under the default cap
  const ratchetSavings = [];
  for (const [rel, cap] of Object.entries(LEGACY_LINE_RATCHET)) {
    const abs = resolve(ROOT, rel);
    if (!existsSync(abs)) continue;
    const lines = countLines(readFileSync(abs, 'utf8'));
    if (lines <= DEFAULT_MAX_LINES) {
      ratchetSavings.push({ file: rel, lines, cap });
    }
  }

  const agentsLines = checkMarkdownPointers('AGENTS.md', violations);
  if (agentsLines > MAX_AGENTS_MD_LINES) {
    violations.push({
      kind: 'agents-md-bloat',
      file: 'AGENTS.md',
      lines: agentsLines,
      limit: MAX_AGENTS_MD_LINES,
      message: `AGENTS.md has ${agentsLines} lines (limit ${MAX_AGENTS_MD_LINES})`,
    });
  }
  checkMarkdownPointers('GLOSSARY-MAP.md', violations);

  largestProd.sort((a, b) => b.lines - a.lines);

  const report = {
    ok: violations.length === 0,
    searchSurface: {
      files: rgFiles.length,
      lines: searchLines,
      kb: Number((searchBytes / 1024).toFixed(1)),
    },
    agentsMdLines: agentsLines,
    topProductionFiles: largestProd.slice(0, 12),
    ratchetReadyToDrop: ratchetSavings,
    violations,
  };

  if (JSON_OUT) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  } else {
    console.log(
      `search surface: ${report.searchSurface.files} files, ${report.searchSurface.lines} lines, ${report.searchSurface.kb} KB`,
    );
    console.log(`AGENTS.md: ${report.agentsMdLines} / ${MAX_AGENTS_MD_LINES} lines`);
    console.log(`violations: ${violations.length}`);
    for (const v of violations) {
      console.error(`  FAIL [${v.kind}] ${v.message}`);
    }
    if (ratchetSavings.length) {
      console.log('ratchet entries ready to remove:');
      for (const r of ratchetSavings) {
        console.log(`  ${r.file} (${r.lines}L <= ${DEFAULT_MAX_LINES}L; ratchet was ${r.cap}L)`);
      }
    }
  }

  process.exitCode = violations.length === 0 ? 0 : 1;
}

run();
