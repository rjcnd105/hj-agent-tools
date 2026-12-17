// hj-team pure domain model: flow.

export const MAX_ROLE_INSTANCES = 8;

export const MAX_TOTAL_ROLES = 12;

export const ROLE_CARDINALITIES = [
  { key: "fixed", label: "1 고정", default: true, scalable: false, hint: () => "팀 시작 시 1개 실행. 추가 확장 없음." },
  { key: "one-to-n", label: "1~N", default: true, scalable: true, hint: id => `팀 시작 시 1개 실행. PO가 필요하면 ${id || "worker"}-2, ${id || "worker"}-3… 추가.` },
  { key: "zero-to-one", label: "0~1", default: false, scalable: false, hint: () => "기본으로는 실행 안 함. 필요할 때 1개만 호출." },
  { key: "zero-to-n", label: "0~N", default: false, scalable: true, hint: () => "기본으로는 실행 안 함. 필요할 때 여러 개 호출." },
];

export function roleCardinality(role) {
  const isDefault = role?.default !== false;
  const isScalable = Boolean(role?.scalable);
  return ROLE_CARDINALITIES.find(item => item.default === isDefault && item.scalable === isScalable) ?? ROLE_CARDINALITIES[0];
}

export function pairAnchorOf(role) {
  return role?.paired === true && Array.isArray(role.after) && role.after.length === 1 ? role.after[0] : null;
}

export function pairBundleOf(role) {
  return typeof role?.paired === "string" && role.paired.trim() ? role.paired.trim() : null;
}

export function roleOrdinal(templateId, instanceId) {
  if (!templateId || !instanceId) return null;
  if (instanceId === templateId) return 1;
  if (!instanceId.startsWith(`${templateId}-`)) return null;
  const suffix = instanceId.slice(templateId.length + 1);
  if (!/^[1-9]\d*$/.test(suffix)) return null;
  return Number(suffix);
}

export function roleLiveInstances(role, liveIds) {
  const out = [];
  for (const id of liveIds) {
    const ord = roleOrdinal(role.id, id);
    if (ord !== null && (ord === 1 || role.scalable)) out.push({ id, ord });
  }
  return out.sort((a, b) => a.ord - b.ord);
}

export function nextScaledRoleId(role, liveIds) {
  const live = roleLiveInstances(role, liveIds);
  if (!live.length) return role.id;
  if (!role.scalable || live.length >= MAX_ROLE_INSTANCES) return null;
  return `${role.id}-${live.at(-1).ord + 1}`;
}

export function parseLast(value) {
  if (typeof value !== "string") return null;
  const [kind, to, ...summary] = value.split("|");
  return kind && to && summary.length ? { kind, to, summary: summary.join("|") } : null;
}

export function parseTask(value) {
  if (typeof value !== "string") return null;
  const [from, kind, ...summary] = value.split("|");
  return from && kind && summary.length ? { from, kind, summary: summary.join("|") } : null;
}

const GENERIC_AGENT_NAME_RE = /^(claude\s*code|claude|codex|pi|antigravity|agy|opencode|terminal|shell)$/i;

function isGenericAgentName(name, prog = "", progKey = "") {
  const s = String(name ?? "").trim();
  if (!s) return true;
  const low = s.toLowerCase();
  if (prog && low === String(prog).toLowerCase()) return true;
  if (progKey && low === String(progKey).toLowerCase()) return true;
  return GENERIC_AGENT_NAME_RE.test(s);
}

// Extract a meaningful live terminal title (e.g. Claude's active task title), ignoring boilerplate
// titles such as program names, paths, addresses, or default "π - <folder>" headers.
export function liveTitle(terminal, pane = null) {
  const check = raw => {
    if (typeof raw !== "string" || !raw.trim()) return null;
    const stripped = raw.replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();
    const cwd = terminal?.foreground?.cwd ?? terminal?.cwd ?? pane?.cwd ?? "";
    const folder = cwd ? cwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop() : "";
    const prog = pane?.program?.name ?? terminal?.program?.name ?? "";
    const key = pane?.program?.key ?? terminal?.program?.key ?? "";
    if (!stripped || stripped === terminal?.address || stripped === pane?.terminal || stripped === terminal?.name) return null;
    if (isGenericAgentName(stripped, prog, key)) return null;
    if (/^[~/]|^[A-Za-z]:\\/.test(raw.replace(/^[^\p{L}\p{N}~/]+/u, "")) || stripped.includes("@")) return null;
    if (folder && (stripped === folder || stripped === `π - ${folder}` || stripped === `- ${folder}` || stripped.endsWith(` - ${folder}`))) return null;
    return stripped;
  };
  return check(pane?.title) ?? check(terminal?.title);
}

/** Build fast pane-by-terminal and tab-by-id lookup maps from Herdr spaces() and panes(). */

export function buildTabLookup(allSpaces = [], allPanes = []) {
  const tabById = new Map();
  for (const sp of allSpaces ?? []) {
    for (const tab of sp?.tabs ?? []) if (tab?.id) tabById.set(tab.id, tab);
  }
  const paneByTerm = new Map();
  for (const pane of allPanes ?? []) {
    if (pane?.terminal) paneByTerm.set(pane.terminal, pane);
  }
  return { tabById, paneByTerm };
}

/**
 * Display name for a terminal matching Herdr's tab bar (hj-tabs): explicit user-given tab name
 * first, then the agent's live task title when tabbed or generically named (e.g. "claudeCode",
 * "antigravity"), falling back to a custom terminal name or program name.
 */

export function terminalDisplayName(terminal, { spaces = null, panes = null, paneByTerm = null, tabById = null } = {}) {
  if (!terminal) return "";
  let pMap = paneByTerm, tMap = tabById;
  if ((!pMap || !tMap) && (spaces || panes)) {
    const built = buildTabLookup(spaces ?? [], panes ?? []);
    pMap ??= built.paneByTerm;
    tMap ??= built.tabById;
  }
  const pane = terminal.address ? pMap?.get(terminal.address) : null;
  const tab = pane?.tab ? tMap?.get(pane.tab) : null;
  const prog = pane?.program?.name ?? terminal.program?.name ?? "";
  const progKey = String(pane?.program?.key ?? terminal.program?.key ?? "").toLowerCase();
  const isAgent = Boolean(pane?.program?.agent || terminal.program?.agent || KNOWN_AGENT_RE.test(progKey || prog));
  if (tab?.named && tab.name && tab.name !== prog && !isGenericAgentName(tab.name, prog, progKey)) {
    return tab.name;
  }
  if (isAgent) {
    const live = liveTitle(terminal, pane);
    if (live && (tab || isGenericAgentName(terminal.name, prog, progKey))) return live;
  }
  if (!isGenericAgentName(terminal.name, prog, progKey)) return terminal.name;
  if (tab?.named && tab.name) return tab.name;
  return terminal.name || prog || "";
}

export function roleActivity(entry) {
  const busy = entry.status === "working" || entry.status === "blocked";
  const incoming = entry.task ? `← ${entry.task.from}: ${entry.task.summary}` : null;
  const outgoing = entry.last ? `${entry.last.kind} → ${entry.last.to}: ${entry.last.summary}` : null;
  if (busy) return incoming ?? entry.title ?? outgoing ?? null;
  return outgoing ?? incoming ?? null;
}

export function findAfterCycle(roles = []) {
  const nonVerify = new Map();
  for (const role of roles) {
    const id = typeof role?.id === "string" ? role.id.trim() : "";
    if (!id || role.verify) continue;
    nonVerify.set(id, Array.isArray(role.after) ? role.after : []);
  }
  const state = new Map();
  const stack = [];
  function dfs(id) {
    state.set(id, 1);
    stack.push(id);
    for (const dep of nonVerify.get(id) ?? []) {
      if (!nonVerify.has(dep)) continue;
      if (state.get(dep) === 1) return [...stack.slice(stack.indexOf(dep)), dep];
      if (!state.get(dep)) {
        const hit = dfs(dep);
        if (hit) return hit;
      }
    }
    stack.pop();
    state.set(id, 2);
    return null;
  }
  for (const id of nonVerify.keys()) {
    if (!state.get(id)) {
      const hit = dfs(id);
      if (hit) return hit;
    }
  }
  return null;
}

export function wouldCreateAfterCycle(roles = [], roleId, targetId) {
  const id = String(roleId ?? "").trim();
  const target = String(targetId ?? "").trim();
  if (!id || !target || id === target) return true;
  const simulated = roles.map(r => {
    const rid = String(r?.id ?? "").trim();
    if (rid !== id) return r;
    const prev = Array.isArray(r.after) ? r.after : [];
    return { ...r, after: prev.includes(target) ? prev : [...prev, target] };
  });
  return Boolean(findAfterCycle(simulated));
}

// Mirrors hj-team's isReportRole: the CLI hands a live report role every finished slice.
export const isReportRole = role => Boolean(role) && !role.verify && (role.route === "report" || String(role.id ?? "").trim() === "reporter");

// Mirrors hj-team's isLooperRole: continuous bottleneck optimizer running alongside the team.
export const isLooperRole = role => Boolean(role) && !role.verify && (role.route === "looper" || String(role.id ?? "").trim() === "looper");

// Mirrors hj-team's defaultWorkflow (the CLI applies it to the launched roles): read-only roles that
// no `after`, review, or bundle connects form the analysis stage, in preset order. New work starts at
// the first (`head`), or the stage follows a read-only pipeline lead; each passes its result to the
// next, and the last returns to the PO, who splits it into slices for the `entry` roles.
export function describeIntake(roles = []) {
  const g = presetRoleGraph(roles);
  const work = g.workRoles.filter(r => !isReportRole(r) && !isLooperRole(r));
  const intake = work.filter(r => {
    const id = r.id.trim();
    return r.readOnly && !r.adhoc && !r.paired && !g.upstreamOf(id).length && !g.downstreamOf(id).length && !g.reviewersOf(id).length;
  }).map(r => r.id.trim());
  const rest = work.filter(r => !intake.includes(r.id.trim()));
  const roots = rest.filter(r => !g.upstreamOf(r.id.trim()).length).map(r => r.id.trim());
  const leads = roots.filter(id => g.byId.get(id)?.readOnly && g.downstreamOf(id).length > 0);
  return {
    intake,
    head: intake.length && !leads.length ? intake[0] : null,
    leads,
    entry: roots,
    afterOf: id => (intake.indexOf(id) > 0 ? [intake[intake.indexOf(id) - 1]] : intake[0] === id ? leads : []),
  };
}

export function describeFlow(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = role => (role?.after ?? []).filter(id => allIds.has(id) && id !== role.id.trim());
  const errors = [];
  const cycle = findAfterCycle(clean);
  if (cycle) errors.push(`순환: ${cycle.join(" → ")}`);
  for (const r of clean) {
    for (const dep of r.after ?? []) {
      const target = byId.get(dep);
      if (target?.verify) errors.push(`${r.id.trim()}: 검토 역할(${dep})은 이어받기/검토 대상이 될 수 없습니다`);
    }
    if (r.paired === true) {
      const afterList = eff(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 짝 역할은 scalable(1~N/0~N)이어야 합니다`);
      if (afterList.length !== 1) errors.push(`${r.id.trim()}: 1:1 짝 역할은 선행/검토 대상을 정확히 1개 지정해야 합니다`);
      else if (!byId.get(afterList[0])?.scalable) errors.push(`${r.id.trim()}: 1:1 짝 대상(${afterList[0]})도 scalable(1~N/0~N)이어야 합니다`);
    } else if (pairBundleOf(r)) {
      const bundle = pairBundleOf(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 묶음(${bundle}) 역할은 scalable(1~N/0~N)이어야 합니다`);
      if (clean.filter(x => pairBundleOf(x) === bundle).length < 2) {
        errors.push(`${r.id.trim()}: 1:1 묶음(${bundle})은 2개 이상 역할이 함께 지정해야 합니다`);
      }
    }
  }
  const workRoles = clean.filter(r => !r.verify && !isReportRole(r) && !isLooperRole(r));
  const reporters = clean.filter(isReportRole).map(r => ({ id: r.id.trim(), default: r.default !== false }));
  const loopers = clean.filter(isLooperRole).map(r => ({ id: r.id.trim(), default: r.default !== false }));
  const reviewersOf = id => {
    const spec = byId.get(id);
    return clean
      .filter(r => r.verify && r.id.trim() !== id)
      .filter(r => {
        const list = eff(r);
        if (isLooperRole(spec)) return list.includes(id);
        return list.length > 0 ? list.includes(id) : !spec?.readOnly;
      })
      .map(r => ({ id: r.id.trim(), default: r.default !== false, paired: Boolean(r.paired) }));
  };
  const takersOf = id => workRoles
    .filter(r => r.id.trim() !== id && eff(r).includes(id))
    .map(r => r.id.trim());
  const hasUpstream = id => eff(byId.get(id)).some(dep => !byId.get(dep)?.verify);
  const chains = [];
  const loose = [];
  const roots = workRoles.filter(r => !hasUpstream(r.id.trim()));
  const visited = new Set();
  const formatStep = (id, revs) => {
    if (!revs.length) return id;
    const spec = byId.get(id);
    const labels = revs.map(r => (r.paired ? `1:1 ${r.id}` : spec?.scalable ? `N:1 ${r.id}` : r.id));
    return `${id} [${labels.join(" · ")}]`;
  };

  function walk(id, steps, pathSet) {
    visited.add(id);
    const spec = byId.get(id);
    const revs = reviewersOf(id);
    const nexts = takersOf(id).filter(n => !pathSet.has(n));
    const arrow = revs.length ? "✓→" : "→";
    const step = { id, default: spec?.default !== false, reviewers: revs, arrow: nexts.length ? arrow : null };
    const nextSteps = [...steps, step];
    if (!nexts.length) {
      if (steps.length > 0 || revs.length > 0) {
        const text = nextSteps.map((s, i) => `${formatStep(s.id, s.reviewers)}${i < nextSteps.length - 1 ? ` ${s.arrow} ` : ""}`).join("");
        chains.push({ text, steps: nextSteps });
      } else {
        loose.push({ id, default: spec?.default !== false });
      }
      return;
    }
    const nextPath = new Set(pathSet);
    nextPath.add(id);
    for (const nxt of nexts) walk(nxt, nextSteps, nextPath);
  }
  for (const r of roots) walk(r.id.trim(), [], new Set());
  for (const r of workRoles) if (!visited.has(r.id.trim())) walk(r.id.trim(), [], new Set());
  const stage = describeIntake(clean);
  const intake = {
    head: stage.head,
    leads: stage.leads,
    steps: stage.intake.map((id, i) => ({ id, default: byId.get(id)?.default !== false, reviewers: [], arrow: i < stage.intake.length - 1 ? "→" : null })),
  };
  return { chains, loose: loose.filter(l => !stage.intake.includes(l.id)), intake, reporters, ...(loopers.length ? { loopers } : {}), errors };
}

export function describeRoleFlowSentence(role, roles = []) {
  const id = String(role?.id ?? "").trim() || "(역할)";
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = r => (r?.after ?? []).filter(x => allIds.has(x) && x !== r.id.trim());
  if (isReportRole(role)) {
    return "끝난 슬라이스(검토 통과 또는 검토 없는 ready)를 자동으로 받아 run 보고서를 갱신하고 링크를 PO에 돌려줍니다.";
  }
  if (isLooperRole(role)) {
    return "런 상태·텔레메트리·체크를 반복 스캔해 병목을 직접 고치고 재발 방지 장치와 SIM 원장을 갱신합니다.";
  }
  if (role?.verify) {
    const targets = eff(role).filter(x => !byId.get(x)?.verify);
    if (role.paired && targets.length === 1) {
      return `${targets[0]}와 1:1 짝: ${targets[0]}-k가 ready하면 짝인 ${id}-k가 diff·프리뷰·산출물을 전담 받아 pass/fail 판정합니다.`;
    }
    if (!targets.length) {
      const hasScalable = clean.some(r => !r.verify && !r.readOnly && r.scalable);
      return hasScalable
        ? "모든 쓰기 역할(인스턴스 전체)을 N:1로 공통 검토해 pass/fail 판정합니다."
        : "모든 쓰기 역할이 ready하면 diff·프리뷰를 자동으로 받아 pass/fail 판정합니다.";
    }
    const anyScalable = targets.some(t => byId.get(t)?.scalable);
    return anyScalable
      ? `${targets.join(", ")}의 모든 인스턴스를 N:1로 공통 검토해 pass/fail 판정합니다.`
      : `${targets.join(", ")}가 ready하면 diff·프리뷰·산출물을 자동으로 받아 pass/fail 판정합니다.`;
  }
  const ups = eff(role).filter(x => !byId.get(x)?.verify);
  if (role?.paired === true && ups.length === 1) {
    return `${ups[0]}와 1:1 짝: ${ups[0]}-k의 결과를 짝인 ${id}-k가 전담 이어받습니다.`;
  }
  const bundle = pairBundleOf(role);
  if (bundle) {
    const peers = clean.filter(r => r.id.trim() !== id && pairBundleOf(r) === bundle).map(r => r.id.trim());
    if (peers.length) {
      return `${bundle} 묶음(${peers.join(", ")})과 선후 없이 1:1 동반 복제되어 같은 번호끼리 협업합니다.`;
    }
  }
  const revs = clean.filter(r => r.verify && r.id.trim() !== id && (() => {
    const list = eff(r);
    return list.length > 0 ? list.includes(id) : !role?.readOnly;
  })()).map(r => r.id.trim());
  const downs = clean.filter(r => !r.verify && !isReportRole(r) && !isLooperRole(r) && r.id.trim() !== id && eff(r).includes(id)).map(r => r.id.trim());
  const stage = describeIntake(clean);
  const at = stage.intake.indexOf(id);
  if (at >= 0) {
    const from = at > 0 ? `${stage.intake[at - 1]} ready → ${id}` : stage.head ? `새 작업 → ${id} (가장 먼저)` : `${stage.leads.join(", ")} ready → ${id}`;
    const next = at < stage.intake.length - 1
      ? `${stage.intake[at + 1]} 이어받기`
      : stage.head ? "PO가 결과를 슬라이스로 나눠 작업 역할에 보냄" : "PO에게 결과 전달";
    return `분석 단계: ${from} → ${next}`;
  }
  if (!ups.length && !revs.length && !downs.length) {
    return stage.head && !role?.verify
      ? `${stage.intake.join(" → ")} 분석 뒤 PO가 나눈 슬라이스를 받아 일합니다`
      : "PO가 보내는 슬라이스를 받아 일합니다 (이어받는 역할 없음)";
  }
  const parts = [];
  if (ups.length) {
    const upParts = ups.map(u => {
      const upRevs = clean.filter(r => r.verify && r.id.trim() !== u && (() => {
        const list = eff(r);
        return list.length > 0 ? list.includes(u) : !byId.get(u)?.readOnly;
      })()).map(r => r.id.trim());
      return upRevs.length ? `${u} (${upRevs.join("·")} 통과)` : `${u} ready`;
    });
    parts.push(`${upParts.join(", ")} → ${id}`);
  } else if (stage.head && stage.entry.includes(id)) {
    parts.push(`${stage.intake.join(" → ")} 분석 → PO 분할 → ${id}`);
  } else {
    parts.push(`PO → ${id}`);
  }
  if (revs.length) parts.push(`${revs.join("·")} 검토`);
  if (downs.length) parts.push(`${downs.join(", ")} 이어받기`);
  return parts.join(" → ");
}

// Flow-diagram adapters: plain { nodes, edges, groups } graphs for herdr/lib/flow-layout.js.
// model.js never imports the lib (the repo's hj-team folder has no copy of it); main.js renders.
export const FLOW_PO = "__po__";

export const STALL_MS = 120000;

export function presetRoleGraph(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = role => (role?.after ?? []).filter(id => allIds.has(id) && id !== role.id.trim());
  const workRoles = clean.filter(r => !r.verify);
  const verifyRoles = clean.filter(r => r.verify);
  const reviewersOf = id => {
    const spec = byId.get(id);
    return verifyRoles.filter(r => {
      const list = eff(r);
      if (isLooperRole(spec)) return list.includes(id);
      return list.length > 0 ? list.includes(id) : !spec?.readOnly;
    }).map(r => r.id.trim());
  };
  const reviewedBy = rev => {
    const list = eff(rev).filter(id => !byId.get(id)?.verify);
    if (list.length > 0) return list;
    return workRoles.filter(w => !w.readOnly && !isLooperRole(w)).map(w => w.id.trim());
  };
  const upstreamOf = id => eff(byId.get(id)).filter(dep => !byId.get(dep)?.verify);
  const downstreamOf = id => workRoles.filter(w => !isReportRole(w) && !isLooperRole(w) && w.id.trim() !== id && upstreamOf(w.id.trim()).includes(id)).map(w => w.id.trim());
  return { clean, byId, workRoles, verifyRoles, reviewersOf, reviewedBy, upstreamOf, downstreamOf };
}

function presetFlowErrors(clean, byId) {
  const errors = [];
  const cycle = findAfterCycle(clean);
  if (cycle) errors.push(`순환 연결: ${cycle.join(" → ")}`);
  for (const r of clean) {
    for (const dep of r.after ?? []) {
      if (byId.get(dep)?.verify) errors.push(`${r.id.trim()}: 검토 역할(${dep})은 선행 대상이 될 수 없습니다`);
    }
    if (r.paired === true) {
      const deps = (r.after ?? []).filter(id => byId.has(id) && id !== r.id.trim());
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 짝 역할은 scalable이어야 합니다`);
      if (deps.length !== 1) errors.push(`${r.id.trim()}: 1:1 짝 역할은 선행/검토 대상을 1개 지정해야 합니다`);
      else if (!byId.get(deps[0])?.scalable) errors.push(`${r.id.trim()}: 1:1 짝 대상(${deps[0]})도 scalable이어야 합니다`);
    } else if (pairBundleOf(r)) {
      const bundle = pairBundleOf(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 묶음(${bundle}) 역할은 scalable이어야 합니다`);
      if (clean.filter(x => pairBundleOf(x) === bundle).length < 2) {
        errors.push(`${r.id.trim()}: 1:1 묶음(${bundle})은 2개 이상 역할이 함께 지정해야 합니다`);
      }
    }
  }
  return errors;
}

export function derivePairedChains(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const validAnchor = r => {
    const a = pairAnchorOf(r);
    if (!a || a === r.id.trim() || !byId.has(a)) return null;
    if (!r.scalable || !byId.get(a)?.scalable) return null;
    return a;
  };
  const childrenByAnchor = new Map();
  const rootCache = new Map();
  const rootOf = id => {
    if (rootCache.has(id)) return rootCache.get(id);
    const seen = new Set();
    let cur = id;
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      const a = validAnchor(byId.get(cur));
      if (!a) break;
      cur = a;
    }
    rootCache.set(id, cur);
    return cur;
  };
  for (const r of clean) {
    const a = validAnchor(r);
    if (!a) continue;
    // Skip cycles in paired links.
    const seen = new Set([r.id.trim()]);
    let cur = a, cyclic = false;
    while (cur) {
      if (seen.has(cur)) { cyclic = true; break; }
      seen.add(cur);
      cur = validAnchor(byId.get(cur));
    }
    if (cyclic) continue;
    if (!childrenByAnchor.has(a)) childrenByAnchor.set(a, []);
    childrenByAnchor.get(a).push(r.id.trim());
  }
  const chains = [];
  const chainOf = new Map();
  for (const r of clean) {
    const id = r.id.trim();
    if (validAnchor(r) || !childrenByAnchor.has(id)) continue;
    // 2D stage assignment: horizontal columns = sequential stages, same column = parallel partners.
    const members = [];
    const visited = new Set();
    const visit = (cur, col) => {
      if (visited.has(cur)) return;
      visited.add(cur);
      members.push({ id: cur, laneCol: col });
      const kids = childrenByAnchor.get(cur) ?? [];
      const verifyKids = kids.filter(k => byId.get(k)?.verify);
      const takeKids = kids.filter(k => !byId.get(k)?.verify);
      for (const k of verifyKids) visit(k, col + 1);
      const nextCol = verifyKids.length > 0 ? col + 2 : col + 1;
      for (const k of takeKids) visit(k, nextCol);
    };
    visit(id, 0);
    if (members.length < 2) continue;
    const memberIds = members.map(m => m.id);
    const colOf = new Map(members.map(m => [m.id, m.laneCol]));
    const chain = { rootId: id, memberIds, members, colOf };
    chains.push(chain);
    members.forEach((m, index) => chainOf.set(m.id, { ...chain, index, laneCol: m.laneCol }));
  }
  return { chains, chainOf, rootOf };
}

export function derivePeerBundles(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byBundle = new Map();
  for (const r of clean) {
    const b = pairBundleOf(r);
    if (!b || !r.scalable) continue;
    if (!byBundle.has(b)) byBundle.set(b, []);
    byBundle.get(b).push(r.id.trim());
  }
  const bundles = [];
  const bundleOf = new Map();
  for (const [bundleId, memberIds] of byBundle.entries()) {
    if (memberIds.length < 2) continue;
    const entry = { bundleId, rootId: memberIds[0], memberIds };
    bundles.push(entry);
    memberIds.forEach((id, index) => bundleOf.set(id, { ...entry, index }));
  }
  return { bundles, bundleOf };
}

/** Launch units in preset order: a flow 1:1 group (paired chain or peer bundle, merged when they share a role) launches as one, every other role alone. */

export function roleLaunchUnits(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const groupOf = new Map();
  const join = ids => {
    const merged = new Set(ids.flatMap(id => [...(groupOf.get(id) ?? [id])]));
    for (const id of merged) groupOf.set(id, merged);
  };
  for (const chain of derivePairedChains(clean).chains) join(chain.memberIds);
  for (const bundle of derivePeerBundles(clean).bundles) join(bundle.memberIds);
  const units = [];
  const placed = new Set();
  for (const role of clean) {
    if (placed.has(role.id.trim())) continue;
    const group = groupOf.get(role.id.trim());
    const members = group ? clean.filter(r => group.has(r.id.trim())) : [role];
    for (const r of members) placed.add(r.id.trim());
    units.push({ ids: members.map(r => r.id.trim()), roles: members });
  }
  return units;
}

/** A preset's static flow: PO pill, work/scalable lanes and peer bundles in `after` columns, shared reviewers below, direct roles last. */

export function presetToFlowGraph(preset) {
  const g = presetRoleGraph(preset?.roles ?? []);
  const errors = presetFlowErrors(g.clean, g.byId);
  const paired = derivePairedChains(g.clean);
  const peerBundles = derivePeerBundles(g.clean);
  const isPipeline = id => g.upstreamOf(id).length > 0 || g.downstreamOf(id).length > 0 || g.reviewersOf(id).length > 0 || paired.chainOf.has(id) || peerBundles.bundleOf.has(id);
  const nodes = [{ id: FLOW_PO, w: 72, h: 32, band: 0, rank: 0, data: { kind: "po" } }];
  const edges = [];
  const lanes = [];
  const seen = new Set([FLOW_PO]);
  const add = (id, node) => {
    if (seen.has(id)) return false;
    seen.add(id);
    nodes.push({ id, ...node });
    return true;
  };
  const stage = describeIntake(g.clean);
  const inStage = new Set(stage.intake);
  const lastStage = stage.head ? stage.intake.at(-1) : null;
  const reporters = g.workRoles.filter(isReportRole);
  const loopers = g.workRoles.filter(isLooperRole);
  const pipeline = g.workRoles.filter(r => !isReportRole(r) && !isLooperRole(r) && !inStage.has(r.id.trim()) && isPipeline(r.id.trim()));
  const loose = g.workRoles.filter(r => !isReportRole(r) && !isLooperRole(r) && !inStage.has(r.id.trim()) && !isPipeline(r.id.trim()));
  const chainByRoot = new Map(paired.chains.map(ch => [ch.rootId, ch]));
  const bundleByRoot = new Map(peerBundles.bundles.map(b => [b.rootId, b]));
  for (const role of pipeline) {
    const id = role.id.trim();
    if (seen.has(id)) continue;
    const ch = chainByRoot.get(id);
    const pb = bundleByRoot.get(id);
    if (pb) {
      const members = pb.memberIds.map(mid => g.byId.get(mid)).filter(Boolean);
      const allOptional = members.every(m => m.default === false);
      const tabLabel = allOptional ? "0~N" : "1~N";
      const laneId = `bundle:${pb.bundleId}`;
      lanes.push({
        id: laneId, kind: "bundle", label: tabLabel, stack: true, stackDashed: allOptional,
        data: { label: tabLabel, kind: "bundle", bundle: pb.bundleId, stackDashed: allOptional },
      });
      for (const mRole of members) {
        const mid = mRole.id.trim();
        add(mid, {
          band: 0, rank: 1, lane: laneId, stack: true,
          data: {
            kind: mRole.verify ? "verify" : (mRole.readOnly ? "artifact" : "work"),
            role: mRole,
            bundle: pb.bundleId,
            dedicated: Boolean(mRole.verify),
            sharedN1: false,
            manyToMany: false,
          },
        });
      }
    } else if (ch) {
      const rootCard = roleCardinality(role);
      lanes.push({
        id: ch.rootId, kind: "dock",
        label: rootCard.label,
        stack: true,
        stackDashed: role.default === false,
        data: { label: rootCard.label, kind: "dock", rootId: ch.rootId, stackDashed: role.default === false },
      });
      for (const m of ch.members) {
        const mRole = g.byId.get(m.id);
        if (!mRole) continue;
        add(m.id, {
          band: 0, rank: 1, lane: ch.rootId, laneCol: m.laneCol, stack: true,
          data: {
            kind: mRole.verify ? "verify" : (mRole.readOnly ? "artifact" : "work"),
            role: mRole,
            laneRoot: ch.rootId,
            dedicated: Boolean(mRole.verify && mRole.paired === true),
            sharedN1: false,
            manyToMany: false,
          },
        });
      }
    } else if (!paired.chainOf.has(id) && !peerBundles.bundleOf.has(id)) {
      if (role.scalable) {
        // Unified visual grammar: every scalable band-0 unit uses the exact same left 1~N / 0~N tab + stacked sheets.
        const card = roleCardinality(role);
        lanes.push({
          id, kind: "dock",
          label: card.label,
          stack: true,
          stackDashed: role.default === false,
          data: { label: card.label, kind: "dock", rootId: id, stackDashed: role.default === false },
        });
        add(id, {
          band: 0, rank: 1, lane: id, laneCol: 0, stack: true,
          data: { kind: role.readOnly ? "artifact" : "work", role, laneRoot: id },
        });
      } else {
        add(id, {
          band: 0, rank: 1,
          data: { kind: role.readOnly ? "artifact" : "work", role },
        });
      }
    }
  }
  // Analysis roles are band-0 stages: PO → head → … → last, whose result the PO splits for the writers.
  for (const id of stage.intake) {
    const role = g.byId.get(id);
    add(id, { band: 0, rank: 1, ...(role.scalable ? { stack: true } : {}), data: { kind: "intake", role } });
  }
  for (const role of g.verifyRoles) {
    const id = role.id.trim();
    if (seen.has(id)) continue;
    const targets = g.reviewedBy(role).filter(t => seen.has(t));
    const anyScalableTarget = targets.some(t => g.byId.get(t)?.scalable);
    add(id, {
      band: 1, alignTo: targets,
      ...(role.scalable ? { stack: true } : {}),
      data: {
        kind: "verify",
        role,
        dedicated: false,
        sharedN1: !role.paired && anyScalableTarget,
        manyToMany: !role.paired && Boolean(role.scalable) && anyScalableTarget,
      },
    });
  }
  for (const role of loose) {
    add(role.id.trim(), {
      band: 2,
      ...(role.scalable ? { stack: true } : {}),
      data: { kind: "loose", role },
    });
  }
  for (const role of reporters) {
    add(role.id.trim(), { band: 2, data: { kind: "report", role } });
  }
  for (const role of loopers) {
    add(role.id.trim(), { band: 2, ...(role.scalable ? { stack: true } : {}), data: { kind: "looper", role } });
  }
  const inPipeline = new Set(pipeline.map(r => r.id.trim()));
  for (const role of pipeline) {
    const id = role.id.trim();
    const ups = g.upstreamOf(id).filter(u => inPipeline.has(u));
    const inBundle = peerBundles.bundleOf.has(id);
    if (!ups.length && lastStage) {
      edges.push({
        id: `split>${lastStage}>${id}`, from: lastStage, to: id,
        data: { kind: "split", label: inBundle ? null : "PO가 나눠 보냄", noPill: inBundle },
      });
    } else if (!ups.length) {
      edges.push({
        id: `po>${id}`, from: FLOW_PO, to: id,
        data: { kind: "dispatch", label: inBundle ? null : "슬라이스", noPill: inBundle },
      });
    }
    for (const down of g.downstreamOf(id).filter(d => inPipeline.has(d))) {
      const gated = g.reviewersOf(id).length > 0;
      const downSpec = g.byId.get(down);
      const label = downSpec?.paired === true
        ? (gated ? "1:1 통과 ✓" : "1:1 즉시")
        : (gated ? "검토 통과 ✓" : "ready 즉시");
      edges.push({
        id: `take>${id}>${down}`, from: id, to: down,
        data: { kind: gated ? "gated" : "takeover", paired: Boolean(downSpec?.paired), label },
      });
    }
  }
  for (const rev of g.verifyRoles) {
    const rid = rev.id.trim();
    for (const target of g.reviewedBy(rev).filter(t => inPipeline.has(t))) {
      const targetSpec = g.byId.get(target);
      const label = rev.paired
        ? "1:1 검토"
        : targetSpec?.scalable ? "N:1 검토" : (targetSpec?.readOnly ? "ready · 산출물" : "ready");
      edges.push({
        id: `rev>${target}>${rid}`, from: target, to: rid,
        data: { kind: "review", paired: Boolean(rev.paired), label },
      });
    }
  }
  stage.intake.forEach((id, i) => {
    if (i === 0 && stage.head) {
      edges.push({ id: `po>${id}`, from: FLOW_PO, to: id, data: { kind: "intake", label: "새 작업 먼저" } });
    }
    for (const from of stage.afterOf(id)) {
      const gated = g.reviewersOf(from).length > 0;
      edges.push({ id: `take>${from}>${id}`, from, to: id, data: { kind: "intake", label: gated ? "검토 통과 ✓" : "ready 즉시" } });
    }
  });
  for (const role of loose) {
    const id = role.id.trim();
    edges.push(lastStage
      ? { id: `split>${lastStage}>${id}`, from: lastStage, to: id, rank: false, data: { kind: "split", label: "PO가 나눠 보냄" } }
      : { id: `manual>${id}`, from: FLOW_PO, to: id, rank: false, data: { kind: "manual", label: "슬라이스" } });
  }
  for (const role of reporters) {
    const id = role.id.trim();
    edges.push({
      id: `report>${id}`, from: FLOW_PO, to: id,
      rank: false, data: { kind: "report", label: "끝난 슬라이스 자동 보고" },
    });
  }
  for (const role of loopers) {
    const id = role.id.trim();
    edges.push({
      id: `looper>${id}`, from: FLOW_PO, to: id,
      rank: false, data: { kind: "looper", label: "상시 병목 측정·최적화 루프" },
    });
  }
  return { nodes, edges, groups: [], lanes, errors };
}

export const lookup = (store, key) => (store instanceof Map ? store.get(key) : store?.[key]);

export const termStatus = status => (status === "working" || status === "blocked" || status === "done" ? status : "idle");

export const segmentOf = phase => ({ done: "done", active: "live", reviewing: "live", fixing: "fail", "needs-human": "need" }[phase] ?? "todo");

export const sliceTag = slice => (slice.round ? `${slice.id} r${slice.round}` : slice.id);

export const EDGE_RANK = { fail: 0, review: 1, active: 2, queued: 3 };

export const SHELL_NAMES = new Set(["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "login"]);

export const RUNTIME_WRAPPERS = new Set(["node", "bun", "deno", "python", "python3", "ruby", "uv", "npx", "bunx"]);

export const KNOWN_AGENT_RE = /^(claude|codex|pi|antigravity|agy)$/i;

export const PROVIDER_TOKEN_RE = /^(openai|anthropic|google|vertex|bedrock|openrouter)$/i;

export const EFFORT_TOKEN_RE = /^(minimal|low|medium|high|xhigh|max)$/i;
