#!/usr/bin/env node
/**
 * Global MCP resident RSS census & mcp-lazy config policy auditor.
 * One-shot CLI (0 idle RAM). Inspects live agent sessions across agy/claude/pi/codex
 * and checks global MCP configs + plugins for unapproved direct stdio servers.
 */
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const JSON_OUT = process.argv.includes('--json');
const CHECK_CONFIGS = process.argv.includes('--check-configs');

// Documented allowlist for non-mcp-lazy stdio MCP servers:
// - hj-team: 1.2 MiB native Rust binary backed by single O(1) hj-teamd daemon
// - node_repl: stateful JS REPL whose bindings would be lost on idle reap
const DIRECT_ALLOWLIST = new Map([
  ['hj-team', '1.2 MiB native Rust frontdoor over O(1) hj-teamd'],
  ['node_repl', 'stateful REPL (idle reap drops live bindings)'],
]);

function isLazyCommand(cmd) {
  const s = String(cmd || '').trim();
  return s.endsWith('/mcp-lazy') || s === 'mcp-lazy' || s.endsWith('/hindsight-mcp-launcher');
}

function parseCodexTomlStdio(text) {
  const servers = [];
  let cur = null;
  let cmd = null;
  let url = null;
  let enabled = true;
  const flush = () => {
    if (cur && cmd && !url && enabled) servers.push({ name: cur, command: cmd });
  };
  for (const raw of text.split('\n')) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const hdr = /^\[mcp_servers\.([^\].]+)\]$/.exec(line);
    if (hdr) {
      flush();
      cur = hdr[1].replace(/^["']|["']$/g, '');
      cmd = null;
      url = null;
      enabled = true;
      continue;
    }
    if (/^\[/.test(line)) {
      if (!/^\[mcp_servers\.[^.]+\./.test(line)) {
        flush();
        cur = null;
      }
      continue;
    }
    if (!cur) continue;
    const cm = /^command\s*=\s*(['"])(.*?)\1/.exec(line);
    if (cm) cmd = cm[2];
    const um = /^url\s*=\s*(['"])(.*?)\1/.exec(line);
    if (um) url = um[2];
    const em = /^enabled\s*=\s*(true|false)/.exec(line);
    if (em) enabled = em[1] === 'true';
  }
  flush();
  return servers;
}

export function auditMcpConfigs(home = homedir()) {
  const targets = [
    { label: 'claude', path: join(home, '.mcp.json'), kind: 'json' },
    { label: 'agy', path: join(home, '.gemini/config/mcp_config.json'), kind: 'json' },
    { label: 'pi', path: join(home, '.pi/agent/mcp.json'), kind: 'json' },
    { label: 'cursor', path: join(home, '.cursor/mcp.json'), kind: 'json' },
    { label: 'codex', path: join(home, '.codex/config.toml'), kind: 'toml' },
  ];
  const pluginsDir = join(home, '.gemini/config/plugins');
  if (existsSync(pluginsDir)) {
    for (const ent of readdirSync(pluginsDir, { withFileTypes: true })) {
      if (!ent.isDirectory()) continue;
      const p = join(pluginsDir, ent.name, 'mcp_config.json');
      if (existsSync(p)) targets.push({ label: `agy-plugin:${ent.name}`, path: p, kind: 'json' });
    }
  }

  let totalStdio = 0;
  let lazyStdio = 0;
  let allowlistedStdio = 0;
  const violations = [];

  for (const t of targets) {
    if (!existsSync(t.path)) continue;
    const entries = [];
    if (t.kind === 'json') {
      const parsed = JSON.parse(readFileSync(t.path, 'utf8'));
      const map = parsed.mcpServers || {};
      for (const [name, cfg] of Object.entries(map)) {
        if (!cfg || typeof cfg !== 'object' || !cfg.command || cfg.disabled === true || cfg.enabled === false) continue;
        entries.push({ name, command: cfg.command });
      }
    } else {
      entries.push(...parseCodexTomlStdio(readFileSync(t.path, 'utf8')));
    }
    for (const { name, command } of entries) {
      totalStdio++;
      if (isLazyCommand(command)) {
        lazyStdio++;
      } else if (DIRECT_ALLOWLIST.has(name)) {
        allowlistedStdio++;
      } else {
        violations.push({ target: t.label, path: t.path, server: name, command });
      }
    }
  }
  return { totalStdio, lazyStdio, allowlistedStdio, violations };
}

function classifyAgent(cmd) {
  if (/(^|\/)(antigravity-cli|agy)\b|language_server_macos/.test(cmd)) return 'agy';
  if (/(^|\/)claude(\s|$)/.test(cmd)) return 'claude';
  if (/(^|\/)pi(\s|$)/.test(cmd)) return 'pi';
  if (/(^|\/)codex(\s|$)/.test(cmd)) return 'codex';
  return null;
}

function isMcpProcess(cmd) {
  return /\bmcp-lazy\b|\bhj-team\s+mcp\b|mcp-server\.(m?js|cjs)|iphone-control\s+mcp|agent-device\s+mcp|agent-desktop\s+mcp|\bnode_repl\b|figma-developer-mcp/.test(cmd);
}

function median(arr) {
  if (!arr.length) return 0;
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

export function censusLiveMcpRss() {
  const out = execFileSync('ps', ['-axo', 'pid=,ppid=,rss=,command='], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  const procs = new Map();
  const children = new Map();
  for (const line of out.split('\n')) {
    const m = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line);
    if (!m) continue;
    const pid = Number(m[1]);
    const ppid = Number(m[2]);
    const rssKb = Number(m[3]);
    const cmd = m[4];
    procs.set(pid, { pid, ppid, rssKb, cmd });
    if (!children.has(ppid)) children.set(ppid, []);
    children.get(ppid).push(pid);
  }

  const sessions = [];
  for (const p of procs.values()) {
    const harness = classifyAgent(p.cmd);
    if (!harness) continue;
    // Skip child helper processes whose parent is already the same harness
    const par = procs.get(p.ppid);
    if (par && classifyAgent(par.cmd) === harness) continue;

    // BFS descendants to collect MCP subtrees
    const q = [...(children.get(p.pid) || [])];
    const visited = new Set([p.pid]);
    let mcpRssKb = 0;
    let directCount = 0;
    let lazyCount = 0;
    const directNames = [];
    while (q.length) {
      const cid = q.shift();
      if (visited.has(cid)) continue;
      visited.add(cid);
      const cp = procs.get(cid);
      if (!cp) continue;
      if (isMcpProcess(cp.cmd)) {
        mcpRssKb += cp.rssKb;
        if (/\bmcp-lazy\b/.test(cp.cmd)) {
          lazyCount++;
        } else if (!/\bhj-team\s+mcp\b/.test(cp.cmd)) {
          directCount++;
          directNames.push(cp.cmd.slice(0, 80));
        }
        // Include descendants of this MCP process in RSS
        const subQ = [...(children.get(cid) || [])];
        while (subQ.length) {
          const sid = subQ.shift();
          if (visited.has(sid)) continue;
          visited.add(sid);
          const sp = procs.get(sid);
          if (sp) {
            mcpRssKb += sp.rssKb;
            for (const g of children.get(sid) || []) subQ.push(g);
          }
        }
        continue;
      }
      for (const g of children.get(cid) || []) q.push(g);
    }
    if (mcpRssKb > 0 || directCount > 0 || lazyCount > 0) {
      sessions.push({ pid: p.pid, harness, mcpRssMiB: +(mcpRssKb / 1024).toFixed(1), directCount, lazyCount });
    }
  }

  const byHarness = {};
  for (const s of sessions) {
    if (!byHarness[s.harness]) byHarness[s.harness] = [];
    byHarness[s.harness].push(s);
  }
  const summaryByHarness = {};
  let totalMiB = 0;
  let totalDirect = 0;
  let totalLazy = 0;
  for (const [h, list] of Object.entries(byHarness)) {
    const rssList = list.map(x => x.mcpRssMiB);
    const sum = rssList.reduce((a, b) => a + b, 0);
    const dir = list.reduce((a, b) => a + b.directCount, 0);
    const lzy = list.reduce((a, b) => a + b.lazyCount, 0);
    totalMiB += sum;
    totalDirect += dir;
    totalLazy += lzy;
    summaryByHarness[h] = {
      sessions: list.length,
      totalMiB: +sum.toFixed(1),
      medianMiB: +median(rssList).toFixed(1),
      directServers: dir,
      lazyWrappers: lzy,
      projected100GiB: +((median(rssList) * 100) / 1024).toFixed(2),
    };
  }
  return {
    totalSessions: sessions.length,
    totalMcpMiB: +totalMiB.toFixed(1),
    totalDirectServers: totalDirect,
    totalLazyWrappers: totalLazy,
    byHarness: summaryByHarness,
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const configs = auditMcpConfigs();
  const live = censusLiveMcpRss();
  const report = { configs, live };
  if (JSON_OUT) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(`MCP Configs: ${configs.totalStdio} stdio (${configs.lazyStdio} mcp-lazy, ${configs.allowlistedStdio} allowlisted, ${configs.violations.length} violations)`);
    for (const v of configs.violations) {
      console.log(`  VIOLATION [${v.target}] ${v.server}: ${v.command} (${v.path})`);
    }
    console.log(`Live MCP RSS: ${live.totalMcpMiB} MiB across ${live.totalSessions} sessions (direct=${live.totalDirectServers}, lazy=${live.totalLazyWrappers})`);
    for (const [h, s] of Object.entries(live.byHarness)) {
      console.log(`  ${h}: ${s.sessions} sessions, median ${s.medianMiB} MiB (total ${s.totalMiB} MiB, direct=${s.directServers}, lazy=${s.lazyWrappers}, 100-agent proj=${s.projected100GiB} GiB)`);
    }
  }
  if (CHECK_CONFIGS && configs.violations.length > 0) {
    process.exit(1);
  }
}
