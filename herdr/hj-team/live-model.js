// hj-team pure domain model: live.
import {
  EDGE_RANK,
  EFFORT_TOKEN_RE,
  FLOW_PO,
  KNOWN_AGENT_RE,
  MAX_ROLE_INSTANCES,
  MAX_TOTAL_ROLES,
  PROVIDER_TOKEN_RE,
  RUNTIME_WRAPPERS,
  SHELL_NAMES,
  STALL_MS,
  derivePairedChains,
  derivePeerBundles,
  liveTitle,
  lookup,
  nextScaledRoleId,
  pairAnchorOf,
  presetRoleGraph,
  roleActivity,
  roleLiveInstances,
  roleOrdinal,
  segmentOf,
  sliceTag,
  termStatus,
  terminalDisplayName,
} from "./flow-model.js";

export function parseCommandInput(text) {
  const trimmed = String(text ?? "").trim();
  if (!trimmed) return [];
  if (trimmed.startsWith("[")) {
    try {
      const parsed = JSON.parse(trimmed);
      if (Array.isArray(parsed)) return parsed.map(String).filter(Boolean);
    } catch { /* Fall through to token parsing. */ }
  }
  const tokens = [];
  let cur = "", quote = null, escaped = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (escaped) {
      if (quote === '"') {
        if (ch === "n") cur += "\n";
        else if (ch === "r") cur += "\r";
        else if (ch === "t") cur += "\t";
        else cur += ch;
      } else {
        cur += ch;
      }
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") { escaped = true; continue; }
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (cur) { tokens.push(cur); cur = ""; }
    } else {
      cur += ch;
    }
  }
  if (cur) tokens.push(cur);
  return tokens;
}

/** Split a described harness into compact model text and a standalone effort tag so effort never clips. */
export function splitModelEffort(harness) {
  if (!harness || harness.error) return { model: harness?.error ? "route?" : "", effort: "" };
  const raw = String(harness.model || "").split(" · ").map(s => s.trim()).filter(Boolean)
    .filter(p => !PROVIDER_TOKEN_RE.test(p));
  let effort = "";
  const rest = [];
  for (const tok of raw) {
    if (!effort && EFFORT_TOKEN_RE.test(tok)) effort = tok.toLowerCase();
    else rest.push(tok);
  }
  return { model: rest.join(" · ") || harness.name || "", effort };
}

/** Extract a preview/service URL passively from terminal labels, title, or port flags. */

export function extractTerminalUrl(term) {
  if (!term || typeof term !== "object") return null;
  const labels = term.labels;
  if (typeof labels?.["hj.url"] === "string" && labels["hj.url"].trim()) return labels["hj.url"].trim();
  if (typeof labels?.["hj.urls"] === "string" && labels["hj.urls"].trim()) {
    const first = labels["hj.urls"].split(/[\s,]+/).find(u => /^https?:\/\//i.test(u));
    if (first) return first;
  }
  if (typeof term.title === "string") {
    const m = /https?:\/\/[^\s)"'<>]+/i.exec(term.title);
    if (m) return m[0];
  }
  for (const argv of [term.foreground?.argv, term.argv]) {
    if (!Array.isArray(argv)) continue;
    for (let i = 0; i < argv.length; i++) {
      const a = String(argv[i] ?? "");
      if ((a === "--port" || a === "-p") && /^\d{2,5}$/.test(String(argv[i + 1] ?? ""))) {
        return `http://localhost:${argv[i + 1]}`;
      }
      const pm = /^(?:--port=|-p=|PORT=)(\d{2,5})$/.exec(a);
      if (pm) return `http://localhost:${pm[1]}`;
    }
  }
  return null;
}

function unwrapCommand(argv) {
  if (!Array.isArray(argv) || !argv.length) return [];
  let cmd = argv.map(x => String(x ?? "")).filter(Boolean);
  for (let depth = 0; depth < 4 && cmd.length; depth++) {
    const base = cmd[0].split(/[\\/]/).pop().replace(/^-/, "");
    if (base === "env") {
      let i = 1;
      while (i < cmd.length && (cmd[i] === "-S" || cmd[i] === "-i" || cmd[i] === "--" || /^[A-Za-z_][A-Za-z0-9_]*=/.test(cmd[i]) || (cmd[i] === "-u" && ++i))) i++;
      cmd = cmd.slice(i);
      continue;
    }
    if (SHELL_NAMES.has(base)) {
      const cIdx = cmd.findIndex((tok, i) => i > 0 && /^-[a-zA-Z]*c$/.test(tok));
      if (cIdx !== -1 && cmd[cIdx + 1]) {
        const script = cmd[cIdx + 1].trim();
        if (/\bexec\s+["']?\$@["']?/.test(script) && cmd.length > cIdx + 3) {
          cmd = cmd.slice(cIdx + 3);
          continue;
        }
        const parsed = parseCommandInput(script);
        if (parsed.length && parsed[0] !== "exec") {
          cmd = parsed;
          continue;
        }
        if (parsed[0] === "exec" && parsed.length > 1) {
          cmd = parsed.slice(1);
          continue;
        }
      }
      break;
    }
    if (RUNTIME_WRAPPERS.has(base) && cmd.length > 1) {
      let j = 1;
      while (j < cmd.length && cmd[j].startsWith("-")) j++;
      if (j < cmd.length) {
        const target = cmd[j].split(/[\\/]/).pop().replace(/\.(?:m?js|cjs|ts|py)$/i, "");
        if (KNOWN_AGENT_RE.test(target) || target === "pi-coding-agent") {
          cmd = [target === "pi-coding-agent" ? "pi" : target, ...cmd.slice(j + 1)];
          continue;
        }
      }
      break;
    }
    break;
  }
  return cmd;
}

/** Passively infer harness, model, effort and command text from a live Herdr terminal snapshot. */

export function describeTerminalHarness(term) {
  if (!term || typeof term !== "object") return null;
  const fg = unwrapCommand(term.foreground?.argv);
  const root = unwrapCommand(term.argv);
  const isShell = cmd => !cmd.length || SHELL_NAMES.has(cmd[0].split(/[\\/]/).pop().replace(/^-/, ""));
  const fromFg = !isShell(fg) ? describeRoleCommand(fg) : null;
  const fromRoot = !isShell(root) ? describeRoleCommand(root) : null;
  // Prefer whichever argv actually carries --model/--thinking/--effort flags (e.g. Node overwrites foreground.argv).
  let chosen = [];
  let fromCmd = null;
  if (fromFg && !fromFg.error && fromFg.model) { chosen = fg; fromCmd = fromFg; }
  else if (fromRoot && !fromRoot.error && fromRoot.model) { chosen = root; fromCmd = fromRoot; }
  else if (fromFg && !fromFg.error) { chosen = fg; fromCmd = fromFg; }
  else if (fromRoot && !fromRoot.error) { chosen = root; fromCmd = fromRoot; }
  else { chosen = fg.length ? fg : root; fromCmd = chosen.length ? describeRoleCommand(chosen) : null; }
  const progKey = String(term.program?.key ?? "").toLowerCase();
  const progName = term.program?.name ?? "";
  const progMap = { claude: ["Claude", "claude"], codex: ["Codex", "codex"], pi: ["Pi", "pi"], "pi-bolt": ["Pi-Bolt", "pi"], agy: ["Antigravity", "antigravity"], antigravity: ["Antigravity", "antigravity"] };
  const cmdText = chosen.length ? [chosen[0].split(/[\\/]/).pop(), ...chosen.slice(1)].join(" ").slice(0, 120) : "";
  if (fromCmd && !fromCmd.error) {
    const knownProg = Object.hasOwn(progMap, progKey) ? progMap[progKey] : null;
    if (!fromCmd.icon && knownProg) {
      return { ...fromCmd, name: knownProg[0], icon: knownProg[1], commandText: cmdText };
    }
    return { ...fromCmd, commandText: cmdText };
  }
  if (Object.hasOwn(progMap, progKey)) {
    return { executable: progKey, name: progMap[progKey][0], icon: progMap[progKey][1], model: "", commandText: cmdText };
  }
  if (progName) {
    const lower = progName.toLowerCase();
    const known = Object.hasOwn(progMap, lower) ? progMap[lower] : null;
    return { executable: progKey || progName, name: known ? known[0] : progName, icon: known ? known[1] : null, model: "", commandText: cmdText };
  }
  return null;
}

/** Passively parse live model and effort from the bottom status bar of `hc read <addr>` output. */

export function parseTerminalFooterModel(screenText) {
  const lines = String(screenText ?? "").split(/\r?\n/).map(l => l.trim()).filter(Boolean).slice(-8);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    // Pi footer: "(openai) gpt-6.2-astra • xhigh"
    const piM = /\([a-z0-9_-]+\)\s+([a-z0-9][a-z0-9._-]+)(?:\s*[•·]\s*(minimal|low|medium|high|xhigh|max))?\s*$/i.exec(line);
    if (piM) return { model: piM[1].trim(), effort: (piM[2] ?? "").toLowerCase() };
    // Antigravity footer: "... auto · Gemini 4 Neon · high"
    const agyM = /(?:^|[·•\s])((?:Gemini|Claude|GPT)[^·•\n]{2,36}?)\s*[·•]\s*(minimal|low|medium|high|xhigh|max)\s*$/i.exec(line);
    if (agyM) return { model: agyM[1].trim(), effort: agyM[2].toLowerCase() };
    // Claude Code footer: "Opus 5.5 · repo · branch" or "Opus 5.5 (1M context) · ..."
    const claudeM = /^((?:Claude\s+)?(?:Opus|Sonnet|Haiku|Fable)\s+\d+(?:\.\d+)?(?:\s*\([^)]*\))?)(?:\s*[·•]|$)/i.exec(line);
    if (claudeM) {
      const effM = /(?:effort[:\s]+|\b)(minimal|low|medium|high|xhigh|max)\b/i.exec(lines.slice(Math.max(0, i - 1), i + 2).join(" "));
      return { model: claudeM[1].trim(), effort: effM ? effM[1].toLowerCase() : "" };
    }
    // Codex / generic model IDs in footer
    const codexM = /\b(gpt-\d[a-z0-9._-]*|o[1-9][a-z0-9._-]*|claude-[a-z0-9._-]+|gemini-[a-z0-9._-]+)\b(?:\s*[(\[·•]\s*(minimal|low|medium|high|xhigh|max)[)\]]?)?/i.exec(line);
    if (codexM) return { model: codexM[1].trim(), effort: (codexM[2] ?? "").toLowerCase() };
  }
  return null;
}

function mergeProbedHarness(harness, probed) {
  if (!probed?.model) return harness;
  const modelStr = [probed.model, probed.effort].filter(Boolean).join(" · ");
  if (!harness) return { executable: "", name: probed.model, icon: null, model: modelStr, commandText: "" };
  if (harness.model) return harness;
  return { ...harness, model: modelStr };
}

function isAgentTerm(term) {
  return Boolean((term?.program?.agent || KNOWN_AGENT_RE.test(term?.program?.key || term?.program?.name || "")) && !term?.program?.shell);
}

function templateFor(templates, roleId) {
  const exact = templates.find(t => t.id === roleId);
  if (exact) return { template: exact, ord: 1 };
  for (const t of templates) {
    const ord = roleOrdinal(t.id, roleId);
    if (ord !== null && (ord === 1 || t.scalable)) return { template: t, ord };
  }
  return { template: null, ord: 1 };
}

function inferWorktreeLabel(cwd, baseCwd, worktreesByCwd, pane) {
  if (cwd) {
    const known = lookup(worktreesByCwd, cwd);
    if (known) return known;
    const m = /\/(?:\.claude\/)?\.?worktrees?\/([^/]+)/.exec(cwd);
    if (m) return m[1];
    if (baseCwd && cwd !== baseCwd) {
      const folder = cwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
      const baseFolder = baseCwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
      if (folder && folder !== baseFolder) {
        const rest = baseFolder && folder.startsWith(baseFolder) ? folder.slice(baseFolder.length) : "";
        return /^[._-]./.test(rest) ? rest.slice(1) : folder;
      }
    }
  }
  return pane?.branch || null;
}

/** Collect all live local non-team descendants reachable from root addresses. */

export function collectSubDescendants(rootAddrs, allTerminals = []) {
  const roots = new Set((rootAddrs ?? []).filter(Boolean));
  if (!roots.size) return [];
  const childrenByParent = new Map();
  for (const term of allTerminals ?? []) {
    if (!term || term.state !== "live" || !term.parent || term.address?.includes("/")) continue;
    if (!childrenByParent.has(term.parent)) childrenByParent.set(term.parent, []);
    childrenByParent.get(term.parent).push(term);
  }
  const out = [];
  const seen = new Set(roots);
  const queue = [...roots];
  while (queue.length) {
    const cur = queue.shift();
    for (const child of childrenByParent.get(cur) ?? []) {
      if (seen.has(child.address)) continue;
      seen.add(child.address);
      if (!child.labels?.["hc.team.run"]) out.push(child);
      queue.push(child.address);
    }
  }
  return out;
}

/**
 * Live operations map for one PO: a framed region per hc-team run (structure from the preset,
 * color from terminals and events.jsonl slices), plus a SUB-AGENTS · DIRECT region for the PO's
 * own child agents, servers and scripts. Reads only what it is given; `now` dates the "정체?" check.
 */

export function parentRunsToFlowGraph({ parent, parentTerm = null, runs = [], subAgents = [], presetsById = {}, presetsByRun = null, metasByRun = null, liveByAddr = null, probedModels = null, serversByTerminal = null, worktreesByCwd = null, paneByTerm = null, tabById = null, sliceBoards = null, endedHumanItems = [], now = Date.now() } = {}) {
  const nodes = [], edges = [], groups = [], lanes = [], dock = [], humanItems = [];
  const summary = { working: 0, need: 0, humanItems: 0, fixing: 0, idle: 0, done: 0, runs: runs.length, subAgents: subAgents.length, roles: 0 };
  const poHarness = mergeProbedHarness(describeTerminalHarness(parentTerm), parent ? lookup(probedModels, parent) : null);
  const poCwd = parentTerm?.foreground?.cwd || parentTerm?.cwd || null;
  const poPane = parent ? lookup(paneByTerm, parent) : null;
  const poWorktree = inferWorktreeLabel(poCwd, null, worktreesByCwd, poPane);
  const po = {
    id: FLOW_PO, w: 172, h: 54, band: 0, rank: 0,
    data: {
      kind: "po", address: parent ?? null, alive: Boolean(parentTerm), status: parentTerm ? termStatus(parentTerm.status) : "idle",
      name: terminalDisplayName(parentTerm, { paneByTerm, tabById }) || parentTerm?.name || parentTerm?.program?.name || "", program: parentTerm?.program?.name ?? "",
      harness: poHarness, turn: parentTerm?.turn ?? null, worktree: poWorktree, cwd: poCwd, needs: 0, orphanedNeeds: [],
    },
  };
  nodes.push(po);
  const attention = run => {
    const board = lookup(sliceBoards, run.runId);
    if ((board?.counts?.needsHuman ?? 0) > 0 || (board?.humanItems?.length ?? 0) > 0 || run.roles.some(r => r.status === "blocked")) return 0;
    if (run.roles.some(r => r.status === "working")) return 1;
    return 2;
  };
  const ordered = [...runs].sort((a, b) => attention(a) - attention(b) || String(a.runId).localeCompare(String(b.runId)));
  for (const run of ordered) {
    const runId = run.runId;
    const gid = `run:${runId}`;
    const runPreset = lookup(presetsByRun, runId) ?? lookup(presetsById, run.presetId);
    const runMeta = lookup(metasByRun, runId);
    const templates = (runPreset?.roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
    const inferred = templates.length === 0;
    const rg = presetRoleGraph(templates);
    const paired = inferred ? { chains: [], chainOf: new Map() } : derivePairedChains(templates);
    const peerBundles = inferred ? { bundles: [], bundleOf: new Map() } : derivePeerBundles(templates);
    groups.push({
      id: gid,
      label: `${String(run.presetId || "team").toUpperCase()} · #${String(runId).toUpperCase()}${inferred ? " · INFERRED" : ""}`,
      data: { runId, presetId: run.presetId ?? null, inferred, cwd: run.cwd ?? null },
    });
    edges.push({ id: `${runId}:stem`, from: FLOW_PO, to: gid, route: "h", rank: false, data: { kind: "stem", emphasis: "quiet" } });
    const board = lookup(sliceBoards, runId);
    const slices = board?.slices ?? [];
    const sliceById = new Map(slices.map(sl => [sl.id, sl]));
    const roleAddrById = new Map((run.roles ?? []).map(r => [r.id, r.address]));
    for (const item of board?.humanItems ?? []) {
      humanItems.push({
        ...item,
        runId,
        presetId: run.presetId ?? null,
        ownerAddress: (item.from && roleAddrById.get(item.from)) || parent || null,
      });
      summary.humanItems++;
      summary.need++;
      po.data.needs++;
    }
    const instances = run.roles.map((entry, index) => {
      const { template, ord } = inferred ? { template: null, ord: 1 } : templateFor(templates, entry.id);
      const tIndex = template ? templates.indexOf(template) : templates.length;
      return { entry, template, ord, tIndex, index, nodeId: `${runId}/${entry.id}` };
    }).sort((a, b) => a.tIndex - b.tIndex || a.ord - b.ord || a.index - b.index);
    const byRole = new Map(instances.map(inst => [inst.entry.id, inst]));
    const ofTemplate = tid => instances.filter(inst => inst.template?.id === tid);
    const liveIds = new Set(run.roles.map(r => r.id));

    // Map both paired chain instances and standalone scalable band-0 roles into unified #k left-tab lanes.
    const laneIdOfInst = new Map();
    const laneColOfInst = new Map();
    const laneEntriesByRoot = new Map();
    const lastLaneByRoot = new Map();
    if (!inferred) {
      for (const ch of paired.chains) {
        const ordSet = new Set();
        for (const tid of ch.memberIds) {
          for (const inst of ofTemplate(tid)) ordSet.add(inst.ord);
        }
        const ords = [...ordSet].sort((a, b) => a - b);
        const entries = [];
        for (const ord of ords) {
          const laneId = `${runId}/${ch.rootId}#${ord}`;
          lanes.push({ id: laneId, label: `#${ord}`, stack: false, data: { label: `#${ord}`, runId, rootId: ch.rootId, ord } });
          lastLaneByRoot.set(ch.rootId, laneId);
          // Match naming style of existing ord=1 instance ("fixer" vs "fixer-1").
          const usesBareOrd1 = ord === 1 && ch.memberIds.some(tid => byRole.has(tid));
          for (const m of ch.members) {
            const tid = m.id;
            const inst = ofTemplate(tid).find(x => x.ord === ord) ?? null;
            if (inst) {
              laneIdOfInst.set(inst.nodeId, laneId);
              laneColOfInst.set(inst.nodeId, m.laneCol);
              entries.push({ kind: "live", inst, laneId, laneCol: m.laneCol });
            } else {
              const expectedId = ord === 1 && usesBareOrd1 ? tid : `${tid}-${ord}`;
              // When another ordinal of this template is already live, bare ID triggers scale-out in CLI; send `<tid>-1` explicitly.
              const launchRoleId = ord === 1 && ofTemplate(tid).length > 0 ? `${tid}-1` : expectedId;
              entries.push({ kind: "vacant", laneId, laneCol: m.laneCol, ord, tid, expectedId, launchRoleId, rootId: ch.rootId, template: rg.byId.get(tid) ?? null });
            }
          }
        }
        laneEntriesByRoot.set(ch.rootId, entries);
      }
      for (const pb of peerBundles.bundles) {
        const ordSet = new Set();
        for (const tid of pb.memberIds) {
          for (const inst of ofTemplate(tid)) ordSet.add(inst.ord);
        }
        const ords = [...ordSet].sort((a, b) => a - b);
        const entries = [];
        for (const ord of ords) {
          const laneId = `${runId}/bundle:${pb.bundleId}#${ord}`;
          lanes.push({ id: laneId, kind: "bundle", label: `#${ord}`, stack: false, data: { label: `#${ord}`, kind: "bundle", runId, bundle: pb.bundleId, rootId: pb.rootId, ord } });
          lastLaneByRoot.set(pb.rootId, laneId);
          const usesBareOrd1 = ord === 1 && pb.memberIds.some(tid => byRole.has(tid));
          for (const tid of pb.memberIds) {
            const inst = ofTemplate(tid).find(x => x.ord === ord) ?? null;
            if (inst) {
              laneIdOfInst.set(inst.nodeId, laneId);
              laneColOfInst.set(inst.nodeId, 0);
              entries.push({ kind: "live", inst, laneId, laneCol: 0 });
            } else {
              const tpl = rg.byId.get(tid) ?? null;
              // Optional bundle members that have never launched in this run stay hidden unless at least one ordinal is live.
              if (tpl?.default === false && ofTemplate(tid).length === 0) continue;
              const expectedId = ord === 1 && usesBareOrd1 ? tid : `${tid}-${ord}`;
              const launchRoleId = ord === 1 && ofTemplate(tid).length > 0 ? `${tid}-1` : expectedId;
              entries.push({ kind: "vacant", laneId, laneCol: 0, ord, tid, expectedId, launchRoleId, rootId: pb.rootId, template: tpl });
            }
          }
        }
        laneEntriesByRoot.set(pb.rootId, entries);
      }
      for (const role of templates) {
        if (!role.scalable || role.verify || paired.chainOf.has(role.id) || peerBundles.bundleOf.has(role.id)) continue;
        const liveInsts = ofTemplate(role.id);
        if (!liveInsts.length) continue;
        const entries = [];
        for (const inst of liveInsts) {
          const laneId = `${runId}/${role.id}#${inst.ord}`;
          lanes.push({ id: laneId, label: `#${inst.ord}`, stack: false, data: { label: `#${inst.ord}`, runId, rootId: role.id, ord: inst.ord } });
          lastLaneByRoot.set(role.id, laneId);
          laneIdOfInst.set(inst.nodeId, laneId);
          laneColOfInst.set(inst.nodeId, 0);
          entries.push({ kind: "live", inst, laneId, laneCol: 0 });
        }
        laneEntriesByRoot.set(role.id, entries);
      }
    }

    const edgeIds = new Set();
    const structural = (kind, a, b, { route = null } = {}) => {
      const eid = `${runId}:${kind}:${a.entry.id}>${b.entry.id}`;
      if (edgeIds.has(eid)) return;
      edgeIds.add(eid);
      const sameLane = Boolean(laneIdOfInst.get(a.nodeId) && laneIdOfInst.get(a.nodeId) === laneIdOfInst.get(b.nodeId));
      const finalRoute = sameLane ? null : route;
      edges.push({
        id: eid, from: a.nodeId, to: b.nodeId,
        rank: kind === "take" && !sameLane,
        ...(finalRoute ? { route: finalRoute } : {}),
        data: { kind },
      });
    };
    if (!inferred) {
      for (const inst of instances) {
        if (!inst.template || inst.template.verify) continue;
        for (const up of rg.upstreamOf(inst.template.id)) {
          for (const a of ofTemplate(up)) {
            if (inst.template.paired && a.ord !== inst.ord) continue;
            structural("take", a, inst);
          }
        }
      }
      for (const inst of instances) {
        if (!inst.template?.verify) continue;
        for (const target of rg.reviewedBy(inst.template)) {
          const targetSpec = rg.byId.get(target);
          const srcs = ofTemplate(target);
          // Scalable targets always route via the right collector rail (even at n=1) so wires never pierce the scale stub below.
          const useRail = !inst.template.paired && (Boolean(targetSpec?.scalable) || srcs.length >= 2);
          for (const a of srcs) {
            if (inst.template.paired && a.ord !== inst.ord) continue;
            structural("rev", a, inst, { route: useRail ? "rail" : null });
          }
        }
      }
    }
    // Live slice traffic: which edge carries which slice right now.
    const traffic = new Map();
    const dynamicEdges = [];
    const carry = (fromId, toId, item, { create = true } = {}) => {
      const from = fromId === FLOW_PO ? FLOW_PO : byRole.get(fromId)?.nodeId;
      const to = byRole.get(toId)?.nodeId;
      if (!from || !to || from === to) return;
      let eid = fromId === FLOW_PO ? null : [`${runId}:take:${fromId}>${toId}`, `${runId}:rev:${fromId}>${toId}`].find(id => edgeIds.has(id));
      if (!eid) {
        if (!create) return;
        eid = fromId === FLOW_PO ? `${runId}:po>${toId}` : `${runId}:ev:${fromId}>${toId}`;
        if (!edgeIds.has(eid)) {
          edgeIds.add(eid);
          dynamicEdges.push({ id: eid, from, to, rank: false, data: { kind: "event" } });
        }
      }
      if (!traffic.has(eid)) traffic.set(eid, []);
      traffic.get(eid).push(item);
    };
    const owned = new Map();
    const reviewing = new Map();
    const reviewedHistory = new Map();
    const stalledRoles = new Set();
    for (const sl of slices) {
      if (!owned.has(sl.owner)) owned.set(sl.owner, []);
      owned.get(sl.owner).push(sl);
      for (const check of sl.checks ?? []) {
        if (!reviewedHistory.has(check.id)) reviewedHistory.set(check.id, []);
        reviewedHistory.get(check.id).push({ slice: sl, check });
      }
      if (sl.phase === "needs-human" && !byRole.has(sl.owner)) {
        po.data.orphanedNeeds.push({ runId, slice: sl });
        po.data.needs++;
        summary.need++;
        continue;
      }
      if (sl.phase === "done" || sl.phase === "needs-human") continue;
      const up = sl.upstream ? sliceById.get(sl.upstream) : null;
      const quiet = typeof sl.updatedAt === "number" && now - sl.updatedAt > STALL_MS;
      const idle = roleId => {
        const st = byRole.get(roleId)?.entry.status;
        return st !== "working" && st !== "blocked";
      };
      if (sl.phase === "active") {
        if (up?.owner) carry(up.owner, sl.owner, { rank: EDGE_RANK.active, emphasis: "live", arrow: "to", text: `${up.id}${up.phase === "done" ? " ✓" : ""} → ${sl.id}` });
        else carry(FLOW_PO, sl.owner, { rank: EDGE_RANK.active, emphasis: "live", arrow: "to", text: sl.id });
      } else if (sl.phase === "queued") {
        if (up?.owner) carry(up.owner, sl.owner, { rank: EDGE_RANK.queued, emphasis: "soft", arrow: "to", text: null }, { create: false });
      } else if (sl.phase === "reviewing") {
        for (const check of sl.checks ?? []) {
          if (check.verdict) continue;
          carry(sl.owner, check.id, { rank: EDGE_RANK.review, emphasis: "live", arrow: "to", text: `${sliceTag(sl)} · 검토 중` });
          if (!reviewing.has(check.id)) reviewing.set(check.id, []);
          reviewing.get(check.id).push(sl);
          if (quiet && idle(check.id)) stalledRoles.add(check.id);
        }
      } else if (sl.phase === "fixing") {
        for (const check of (sl.checks ?? []).filter(c => c.verdict === "fail")) {
          carry(sl.owner, check.id, { rank: EDGE_RANK.fail, emphasis: "fail", arrow: "from", text: `${sl.id} ✗ r${sl.round}` });
        }
        if (quiet && idle(sl.owner)) stalledRoles.add(sl.owner);
      }
    }
    edges.push(...dynamicEdges);
    for (const edge of edges) {
      const items = traffic.get(edge.id);
      if (!items?.length) continue;
      items.sort((a, b) => a.rank - b.rank);
      const top = items[0];
      const more = items.slice(1).filter(item => item.text).length;
      edge.data = { ...edge.data, emphasis: top.emphasis, arrow: top.arrow, priority: top.rank,
        label: top.text ? `${top.text}${more ? ` +${more}` : ""}` : null };
    }

    const isStructuredTemplate = tid => Boolean(
      rg.upstreamOf(tid).length > 0 || rg.downstreamOf(tid).length > 0
      || rg.reviewersOf(tid).length > 0 || paired.chainOf.has(tid) || peerBundles.bundleOf.has(tid) || rg.byId.get(tid)?.verify,
    );
    const hasStructuredRoles = !inferred && instances.some(inst => inst.template && isStructuredTemplate(inst.template.id));
    const emitInstanceNode = (inst, laneId = null, laneCol = 0) => {
      const { entry, template } = inst;
      const liveTerm = lookup(liveByAddr, entry.address) ?? null;
      const mine = owned.get(entry.id) ?? [];
      const open = mine.filter(sl => sl.phase !== "done")
        .sort((a, b) => (PHASE_PRIORITY[a.phase] ?? 9) - (PHASE_PRIORITY[b.phase] ?? 9));
      const current = open[0] ?? null;
      const needs = open.some(sl => sl.phase === "needs-human") || entry.status === "blocked";
      const fixing = open.some(sl => sl.phase === "fixing");
      const status = needs ? "blocked" : termStatus(entry.status);
      const reviewingList = reviewing.get(entry.id) ?? [];
      const reviewingNow = reviewingList[0] ?? null;
      const revHist = reviewedHistory.get(entry.id) ?? [];
      const stalled = stalledRoles.has(entry.id);
      const awaitingPo = open.some(sl => sl.phase === "awaiting-po");
      const phase = needs ? "확인 필요" : stalled ? "정체?" : fixing ? "수정 중" : awaitingPo ? "검토자 대기" : status === "working" ? (reviewingNow ? "검토 중" : "작업 중") : null;
      const instCommand = runMeta?.instanceCommands?.[entry.id] ?? null;
      const harness = mergeProbedHarness(
        instCommand ? describeRoleCommand(instCommand, null) : template ? describeRoleCommand(template.command, template.routeError) : describeTerminalHarness(liveTerm ?? entry),
        lookup(probedModels, entry.address),
      );
      const isVerifierView = Boolean(template?.verify) || (mine.length === 0 && revHist.length > 0);
      let metric = needs && current?.phase === "needs-human" ? "⏸ 확인 필요"
        : fixing && current?.failNote ? `✗ ${current.failNote.by}`
          : current ? sliceTag(current)
            : reviewingNow ? `${sliceTag(reviewingNow)}${reviewingList.length > 1 ? ` +${reviewingList.length - 1}` : ""}` : null;
      if (!metric && isVerifierView && revHist.length > 0) {
        const passed = revHist.filter(x => x.check.verdict === "pass").length;
        metric = `✓ ${passed}/${revHist.length}`;
      }
      const segments = isVerifierView && revHist.length > 0
        ? revHist.slice(-12).map(({ check }) => (check.verdict === "pass" ? "done" : check.verdict === "fail" ? "fail" : "live"))
        : mine.slice(-12).map(sl => segmentOf(sl.phase));
      const activity = roleActivity(entry);
      const roleCwd = liveTerm?.foreground?.cwd || liveTerm?.cwd || null;
      const rolePane = lookup(paneByTerm, entry.address);
      const roleWorktree = inferWorktreeLabel(roleCwd, run.cwd ?? poCwd, worktreesByCwd, rolePane);
      const dedicated = Boolean(template?.verify && template?.paired);
      const sharedN1 = Boolean(template?.verify && !template?.paired && rg.reviewedBy(template).some(t => rg.byId.get(t)?.scalable));
      const isBand1Verify = Boolean(template?.verify && !laneId);
      const isLooseRole = Boolean(hasStructuredRoles && template && !isStructuredTemplate(template.id));
      const band = isBand1Verify ? 1 : isLooseRole ? 2 : 0;
      const alignTargets = isBand1Verify
        ? rg.reviewedBy(template).flatMap(t => ofTemplate(t).map(x => x.nodeId))
        : [];
      nodes.push({
        id: inst.nodeId, group: gid, w: 228, h: 94,
        band,
        ...(laneId ? { lane: laneId, laneCol } : {}),
        ...(isBand1Verify ? { alignTo: alignTargets } : {}),
        data: {
          kind: "role", runId, roleId: entry.id, address: entry.address, entry, template, harness, status, phase, needs, fixing,
          activity, metric, stalled, slice: current ?? reviewingNow, slices: mine, turn: liveTerm?.turn ?? null,
          worktree: roleWorktree, cwd: roleCwd, pairedAnchor: pairAnchorOf(template), dedicated, sharedN1,
          segments,
        },
      });
      summary.roles++;
      if (needs) summary.need++;
      else if (fixing) summary.fixing++;
      else if (status === "working") summary.working++;
      else if (status === "done") summary.done++;
      else summary.idle++;
      if (needs) {
        po.data.needs++;
        const reason = current?.phase === "needs-human"
          ? (current.blockedReason === "round-cap" ? "라운드 상한 도달" : current.blockedReason || "검토자 없음 — 사람 확인")
          : activity ?? "blocked";
        dock.push({ id: inst.nodeId, status: "blocked", title: entry.id, tag: `#${runId}`, text: reason, rank: 0 });
      } else if (stalled) {
        dock.push({ id: inst.nodeId, status: "blocked", title: entry.id, tag: `#${runId}`, text: "정체? (2분+ 무응답)", rank: 0.5 });
      } else if (fixing) {
        dock.push({ id: inst.nodeId, status: termStatus(entry.status) === "working" ? "working" : "error", title: entry.id, tag: `#${runId}`,
          text: current?.failNote ? `✗ ${current.failNote.by}${current.failNote.summary ? ` "${current.failNote.summary}"` : ""}` : "수정 중", rank: 1 });
      } else if (status === "working") {
        dock.push({ id: inst.nodeId, status, title: entry.id, tag: `#${runId}`, text: activity ?? phase ?? "", rank: 2 });
      }
    };

    // Emit lane-grouped scalable/paired instances (including vacant slots) in template order, then standalone instances.
    const emittedInsts = new Set();
    const emittedRoots = new Set();
    for (const inst of instances) {
      if (emittedInsts.has(inst.nodeId)) continue;
      const laneId = laneIdOfInst.get(inst.nodeId);
      if (laneId && inst.template) {
        const rootId = paired.chainOf.get(inst.template.id)?.rootId ?? peerBundles.bundleOf.get(inst.template.id)?.rootId ?? inst.template.id;
        if (!emittedRoots.has(rootId)) {
          emittedRoots.add(rootId);
          for (const item of laneEntriesByRoot.get(rootId) ?? []) {
            if (item.kind === "live") {
              emittedInsts.add(item.inst.nodeId);
              emitInstanceNode(item.inst, item.laneId, item.laneCol ?? 0);
            } else {
              nodes.push({
                id: `${runId}/vacant:${item.expectedId}`, group: gid, w: 228, h: 94, band: 0,
                lane: item.laneId, laneCol: item.laneCol ?? 0,
                data: {
                  kind: "vacant", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
                  roleId: item.expectedId, launchRoleId: item.launchRoleId, template: item.template,
                  ord: item.ord, laneRoot: item.rootId,
                },
              });
            }
          }
        }
        continue;
      }
      emittedInsts.add(inst.nodeId);
      emitInstanceNode(inst, null, 0);
    }

    // Live scale-out stub directly under the last lane, bundle, or scalable instance when below limits.
    if (!inferred && run.roles.length < MAX_TOTAL_ROLES) {
      const seenStubBundles = new Set();
      for (const role of templates) {
        if (!role.scalable || pairAnchorOf(role)) continue;
        const pb = peerBundles.bundleOf.get(role.id) ?? null;
        if (pb) {
          if (seenStubBundles.has(pb.bundleId)) continue;
          seenStubBundles.add(pb.bundleId);
          const allOrds = pb.memberIds.flatMap(tid => roleLiveInstances(rg.byId.get(tid), liveIds).map(x => x.ord));
          const uniqueOrds = [...new Set(allOrds)].sort((a, b) => a - b);
          if (!uniqueOrds.length || uniqueOrds.length >= MAX_ROLE_INSTANCES) continue;
          const nextOrd = uniqueOrds.at(-1) + 1;
          const spawnMembers = pb.memberIds.filter(tid => rg.byId.get(tid)?.default !== false || ofTemplate(tid).length > 0);
          if (run.roles.length + spawnMembers.length > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(pb.rootId);
          if (!attachBelow) continue;
          const nextIds = spawnMembers.map(tid => `${tid}-${nextOrd}`);
          nodes.push({
            id: `${runId}/slot:bundle:${pb.bundleId}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role: rg.byId.get(pb.rootId) ?? role, nextOrd, nextIds, isPair: true,
              count: uniqueOrds.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextIds.join(" · ")}`,
              metric: `${uniqueOrds.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
          continue;
        }
        const live = roleLiveInstances(role, liveIds);
        if (!live.length || live.length >= MAX_ROLE_INSTANCES) continue;
        const nextId = nextScaledRoleId(role, liveIds);
        if (!nextId) continue;
        const nextOrd = Number(nextId.slice(role.id.length + 1));
        const chain = paired.chains.find(ch => ch.rootId === role.id) ?? null;
        if (chain) {
          const spawnMembers = chain.memberIds.filter(tid => tid === role.id || rg.byId.get(tid)?.default !== false || ofTemplate(tid).length > 0);
          if (run.roles.length + spawnMembers.length > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(role.id);
          if (!attachBelow) continue;
          const nextIds = spawnMembers.map(tid => `${tid}-${nextOrd}`);
          nodes.push({
            id: `${runId}/slot:${role.id}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role, nextOrd, nextIds, isPair: nextIds.length > 1,
              count: live.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextIds.join(" · ")}`,
              metric: `${live.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
        } else {
          if (run.roles.length + 1 > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(role.id) ?? ofTemplate(role.id).at(-1)?.nodeId;
          if (!attachBelow) continue;
          nodes.push({
            id: `${runId}/slot:${role.id}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role, nextOrd, nextIds: [nextId], isPair: false,
              count: live.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextId}`,
              metric: `${live.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
        }
      }
    }
    const servers = run.servers ?? [];
    const seenRunSrvUrls = new Set();
    for (const srv of servers) {
      const srvTerm = lookup(liveByAddr, srv.address) ?? null;
      const rawStatus = termStatus(srv.status);
      const srvStatus = rawStatus === "working" || rawStatus === "blocked" ? rawStatus : "listening";
      const srvDetected = lookup(serversByTerminal, srv.address)?.[0] ?? null;
      const srvUrl = srvDetected?.url ?? extractTerminalUrl(srvTerm ?? srv) ?? (servers.length === 1 ? (board?.previewUrl ?? null) : null);
      if (srvUrl) seenRunSrvUrls.add(srvUrl);
      const srvHarness = describeTerminalHarness(srvTerm ?? srv);
      nodes.push({
        id: `${runId}/server:${srv.id}`, group: gid, w: 212, h: 76, band: 3,
        data: {
          kind: "server", runId, serverId: srv.id, address: srv.address, entry: srv,
          harness: srvHarness, status: srvStatus, url: srvUrl, port: srvDetected?.port ?? null,
        },
      });
    }
    // Listening servers spawned inside a live role terminal (e.g. background dev server inside agent PTY).
    for (const inst of instances) {
      const roleSrvs = lookup(serversByTerminal, inst.entry.address) ?? [];
      roleSrvs.forEach((srv, idx) => {
        if (!srv?.url || seenRunSrvUrls.has(srv.url)) return;
        seenRunSrvUrls.add(srv.url);
        nodes.push({
          id: `${runId}/server:${inst.entry.id}-${idx}`, group: gid, w: 212, h: 76, band: 3,
          alignTo: [inst.nodeId],
          data: {
            kind: "server", runId, serverId: srv.process || `${inst.entry.id} server`, ownerId: inst.entry.id,
            address: inst.entry.address, entry: inst.entry, harness: null, status: "listening",
            url: srv.url, port: srv.port ?? null, cwd: srv.cwd ?? null,
          },
        });
      });
    }
  }
  // Collect listening servers owned by the PO terminal itself or by direct sub-agents.
  const directServers = [];
  const seenDirectSrvUrls = new Set();
  const pushDirectServer = (ownerAddr, ownerName, srv) => {
    if (!srv?.url || seenDirectSrvUrls.has(srv.url)) return;
    seenDirectSrvUrls.add(srv.url);
    directServers.push({ ownerAddr, ownerName, srv });
  };
  if (parent) {
    for (const srv of lookup(serversByTerminal, parent) ?? []) pushDirectServer(parent, "PO", srv);
  }
  const subUrlByAddr = new Map();
  for (const term of subAgents) {
    const list = lookup(serversByTerminal, term.address) ?? [];
    if (list.length === 1 && !isAgentTerm(term) && list[0]?.url) {
      subUrlByAddr.set(term.address, list[0].url);
      seenDirectSrvUrls.add(list[0].url);
    } else {
      for (const srv of list) pushDirectServer(term.address, term.name || term.address, srv);
    }
  }
  if (subAgents.length || directServers.length) {
    const gid = "sub:direct";
    const hasAgent = subAgents.some(isAgentTerm);
    const hasProc = subAgents.some(t => !isAgentTerm(t)) || directServers.length > 0;
    const groupLabel = hasAgent && hasProc ? "SUB-AGENTS & SERVERS · DIRECT"
      : hasProc ? "SERVERS & PROCESSES · DIRECT" : "SUB-AGENTS · DIRECT";
    groups.push({ id: gid, label: groupLabel, data: { kind: "sub", serverCount: directServers.length } });
    edges.push({ id: "sub:stem", from: FLOW_PO, to: gid, route: "h", rank: false, data: { kind: "stem", emphasis: "quiet" } });
    for (const term of subAgents) {
      const isAgent = isAgentTerm(term);
      const rawStatus = termStatus(term.status);
      const status = !isAgent && rawStatus === "idle" ? "listening" : rawStatus;
      const url = subUrlByAddr.get(term.address) ?? extractTerminalUrl(term);
      const harness = mergeProbedHarness(describeTerminalHarness(term), lookup(probedModels, term.address));
      const subPane = lookup(paneByTerm, term.address);
      const rawTitle = liveTitle(term, subPane) || (typeof term.title === "string" && term.title.trim() ? term.title.trim() : null);
      const title = (!isAgent && url) ? url.replace(/^https?:\/\//, "") : rawTitle;
      const name = terminalDisplayName(term, { paneByTerm, tabById }) || term.name || term.program?.name || harness?.name || term.address;
      const subCwd = term.foreground?.cwd || term.cwd || null;
      const subWorktree = inferWorktreeLabel(subCwd, poCwd, worktreesByCwd, subPane);
      nodes.push({
        id: `sub/${term.address}`, group: gid, w: 228, h: 85, band: isAgent ? 0 : 1,
        data: {
          kind: "sub", isAgent, address: term.address, name, program: term.program?.name ?? "", programKey: term.program?.key ?? "",
          harness, url, status, title, cwd: subCwd, worktree: subWorktree, turn: term.turn ?? null,
        },
      });
      summary.roles++;
      if (rawStatus === "working") summary.working++;
      else if (rawStatus === "blocked") { summary.need++; po.data.needs++; }
      else if (rawStatus === "done") summary.done++;
      else summary.idle++;
      if (rawStatus === "blocked" || rawStatus === "working") {
        dock.push({ id: `sub/${term.address}`, status: rawStatus, title: name, tag: isAgent ? "direct" : "proc", text: title ?? "", rank: rawStatus === "blocked" ? 0 : 2 });
      }
    }
    directServers.forEach(({ ownerAddr, ownerName, srv }, idx) => {
      nodes.push({
        id: `sub/srv:${ownerAddr}:${srv.port ?? idx}`, group: gid, w: 212, h: 76, band: subAgents.some(isAgentTerm) ? 1 : 0,
        data: {
          kind: "server", runId: null, serverId: srv.process || (srv.port ? `:${srv.port}` : "server"),
          ownerId: ownerName, address: ownerAddr, entry: null, harness: null, status: "listening",
          url: srv.url, port: srv.port ?? null, cwd: srv.cwd ?? null,
        },
      });
    });
    summary.subAgents = subAgents.length + directServers.length;
  }
  const liveRunIdSet = new Set(ordered.map(r => r.runId));
  for (const item of endedHumanItems ?? []) {
    if (!item || item.resolved || liveRunIdSet.has(item.runId)) continue;
    humanItems.push({
      ...item,
      ended: true,
      ownerAddress: parent || null,
    });
    summary.humanItems++;
    summary.need++;
    po.data.needs++;
  }
  dock.sort((a, b) => a.rank - b.rank);
  return { nodes, edges, groups, lanes, dock: dock.map(({ rank: _rank, ...row }) => row), humanItems, summary, errors: [] };
}

export const HUMAN_CATEGORY_META = {
  auth: { label: "로그인", glyph: "🔐" },
  secret: { label: "시크릿", glyph: "🔑" },
  permission: { label: "권한", glyph: "🛡" },
  decision: { label: "결정", glyph: "⚖" },
  verify: { label: "검증", glyph: "👁" },
  other: { label: "확인", glyph: "📌" },
};

export const HUMAN_CATEGORIES = new Set(Object.keys(HUMAN_CATEGORY_META));

export const PO_GUIDANCE_KINDS = new Set(["handoff", "review", "result", "ask"]);

export const normalizeHumanOptions = raw => {
  if (!Array.isArray(raw)) return [];
  const out = [];
  raw.forEach((entry, idx) => {
    if (!entry || typeof entry !== "object") return;
    const label = typeof entry.label === "string" ? entry.label.trim() : "";
    if (!label) return;
    const id = typeof entry.id === "string" && entry.id.trim() ? entry.id.trim() : String.fromCharCode(65 + (idx % 26));
    const detail = typeof entry.detail === "string" && entry.detail.trim() ? entry.detail.trim() : null;
    out.push({ id, label, ...(detail ? { detail } : {}) });
  });
  return out;
};

export const PHASE_PRIORITY = {
  "needs-human": 0,
  fixing: 1,
  "awaiting-po": 2,
  reviewing: 3,
  active: 4,
  queued: 5,
  done: 6,
};

export function describeRoleCommand(command, routeError) {
  const executable = command?.[0];
  if (routeError || !executable) return {
    executable: "", name: "Unresolved", icon: null, model: "", error: routeError || "Role command is unavailable.",
  };
  const basename = executable.split(/[\\/]/).pop();
  const harness = {
    claude: ["Claude", "claude"], codex: ["Codex", "codex"], pi: ["Pi", "pi"],
    "pi-bolt": ["Pi-Bolt", "pi"],
    agy: ["Antigravity", "antigravity"],
  };
  const [name, icon] = Object.hasOwn(harness, basename) ? harness[basename] : [basename, null];
  const model = [];
  for (let i = 1; i < command.length; i++) {
    const arg = command[i];
    if (/^(?:--(?:provider|model|thinking|effort)|-m)$/.test(arg) && command[i + 1]) model.push(command[++i]);
    else if (/^--(?:provider|model|thinking|effort)=/.test(arg)) model.push(arg.slice(arg.indexOf("=") + 1));
    else if (arg.startsWith("model_reasoning_effort=")) model.push(arg.slice(arg.indexOf("=") + 1).replace(/["']/g, ""));
  }
  return { executable, name, icon, model: model.join(" · ") };
}
