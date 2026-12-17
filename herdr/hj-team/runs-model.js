// hj-team pure domain model: runs.
import { liveTitle, parseLast, parseTask } from "./flow-model.js";
import {
  HUMAN_CATEGORIES,
  PHASE_PRIORITY,
  PO_GUIDANCE_KINDS,
  normalizeHumanOptions,
} from "./live-model.js";

export function deriveHumanItems(events = []) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event !== "object") continue;
    if (event.kind === "human-need" && typeof event.humanId === "string" && /^H[1-9]\d*$/.test(event.humanId)) {
      const sliceVal = typeof event.slice === "string" && /^S[1-9]\d*$/.test(event.slice) ? event.slice : null;
      const opts = normalizeHumanOptions(event.options);
      const existing = map.get(event.humanId);
      if (existing && !existing.resolved) {
        if (sliceVal && !existing.slices.includes(sliceVal)) existing.slices.push(sliceVal);
        if (!existing.slice && sliceVal) existing.slice = sliceVal;
        if (event.summary) existing.summary = event.summary;
        if (HUMAN_CATEGORIES.has(event.category) && (event.category !== "other" || existing.category === "other")) {
          existing.category = event.category;
        }
        if (event.context) existing.context = event.context;
        if (opts.length) existing.options = opts;
        if (event.recommend) existing.recommend = event.recommend;
        if (event.resume) existing.resume = event.resume;
        if (event.resumeFile) existing.resumeFile = event.resumeFile;
        if (event.action) existing.action = event.action;
        if (event.impact) existing.impact = event.impact;
        if (event.url) existing.url = event.url;
        if (event.artifact) existing.artifact = event.artifact;
        if (event.link) existing.link = event.link;
        if (Number.isInteger(event.importance)) existing.importance = event.importance;
        if (event.dedupeKey) existing.dedupeKey = event.dedupeKey;
        existing.updatedAt = event.ts ?? existing.updatedAt;
      } else {
        map.set(event.humanId, {
          id: event.humanId,
          category: HUMAN_CATEGORIES.has(event.category) ? event.category : "other",
          importance: Number.isInteger(event.importance) ? event.importance : null,
          summary: event.summary ?? "",
          context: event.context ?? null,
          options: opts,
          recommend: event.recommend ?? null,
          resume: event.resume ?? null,
          resumeFile: event.resumeFile ?? null,
          action: event.action ?? null,
          impact: event.impact ?? null,
          from: event.from ?? null,
          slice: sliceVal,
          slices: sliceVal ? [sliceVal] : [],
          dedupeKey: typeof event.dedupeKey === "string" && event.dedupeKey.trim() ? event.dedupeKey.trim() : null,
          url: event.url ?? null,
          artifact: event.artifact ?? null,
          ...(event.link ? { link: event.link } : {}),
          createdAt: event.ts ?? null,
          updatedAt: event.ts ?? null,
          resolved: false,
          dismissed: false,
          resolvedAt: null,
          resolvedBy: null,
          choice: null,
          resolution: null,
        });
      }
      continue;
    }
    if (event.kind === "human-resolve" && typeof event.humanId === "string") {
      const item = map.get(event.humanId);
      if (item && !item.resolved) {
        item.resolved = true;
        item.dismissed = Boolean(event.dismissed);
        item.resolvedAt = event.ts ?? null;
        item.resolvedBy = event.from ?? "human";
        item.choice = typeof event.choice === "string" && event.choice.trim() ? event.choice.trim() : null;
        item.resolution = event.summary ?? null;
        item.updatedAt = event.ts ?? item.updatedAt;
      }
    }
  }
  return [...map.values()];
}

function eventRecipients(to) {
  return String(to ?? "").split(",").map(id => id.trim()).filter(Boolean);
}

export function eventMatchesRole(event, roleId) {
  return Boolean(roleId) && (event.from === roleId || eventRecipients(event.to).includes(roleId));
}

export function deriveSliceBoard(jsonlText, maxVisibleOrOpts = 3, extraOpts = {}) {
  const opts = maxVisibleOrOpts && typeof maxVisibleOrOpts === "object"
    ? maxVisibleOrOpts
    : { maxVisible: maxVisibleOrOpts, ...extraOpts };
  const maxVisible = Number.isFinite(opts.maxVisible) ? opts.maxVisible : 3;
  const hasParent = opts.hasParent ?? null;
  const map = new Map();
  const touched = new Map();
  const recentEvents = [];
  const parsedEvents = [];
  let latestPreviewUrl = null;
  for (const line of String(jsonlText ?? "").split("\n")) {
    if (!line.trim()) continue;
    let event;
    try { event = JSON.parse(line); } catch { continue; }
    if (event?.kind === "human-delivery") continue;
    parsedEvents.push(event);
    if (event && typeof event === "object" && event.kind) {
      const ev = {
        ts: event.ts ?? null, from: event.from ?? "", to: event.to ?? "", kind: event.kind,
        slice: event.slice ?? null, round: event.round ?? null, verdict: event.verdict ?? null,
        settled: Boolean(event.settled), summary: event.summary ?? "",
      };
      const prev = recentEvents.at(-1);
      if (prev && ev.ts && prev.ts === ev.ts && prev.from === ev.from && prev.kind === ev.kind
        && prev.slice === ev.slice && prev.round === ev.round && prev.verdict === ev.verdict && ev.to) {
        prev.to = [...new Set([...eventRecipients(prev.to), ...eventRecipients(ev.to)])].join(",");
      } else {
        recentEvents.push(ev);
      }
    }
    if (event?.kind !== "human-need" && typeof event?.url === "string" && event.url) latestPreviewUrl = event.url;
    if (event?.kind === "human-need" || event?.kind === "human-resolve" || event?.kind === "decision") continue;
    if (typeof event?.slice !== "string" || !/^S[1-9]\d*$/.test(event.slice)) continue;
    const id = event.slice;
    const at = Date.parse(event.ts);
    if (Number.isFinite(at) && at > (touched.get(id) ?? -Infinity)) touched.set(id, at);
    let slice = map.get(id);
    if (event.kind === "close" && slice) {
      if (!slice.closed) {
        slice.closed = true;
        slice.outcome = "closed";
        slice.closeReason = event.summary ?? null;
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = "settled";
      }
      continue;
    }
    if (slice?.closed) continue;
    if (event.kind === "handoff" && event.from === "parent") {
      if (!slice) {
        slice = {
          id,
          owner: event.to ?? "",
          summary: event.summary ?? "",
          accept: event.accept ?? "",
          upstream: event.upstream ?? null,
          input: event.input ?? null,
          auto: Boolean(event.auto),
          state: event.queued ? "queued" : "active",
          phase: event.queued ? "queued" : "active",
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          closeReason: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          url: null,
          diff: null,
          stat: null,
          artifact: event.artifact ?? null,
          nextAccept: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
        };
        map.set(id, slice);
      } else if (event.dequeued) {
        slice.state = "active";
      } else {
        if (!event.auto) {
          slice.roundsSincePo = 0;
          slice.blocked = false;
          slice.blockedReason = null;
          slice.needsOperator = false;
        }
        if (event.accept) slice.accept = event.accept;
      }
      continue;
    }
    if (event.from === "parent" && !event.auto && PO_GUIDANCE_KINDS.has(event.kind) && slice) {
      slice.roundsSincePo = 0;
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      continue;
    }
    if (event.kind === "blocked" && slice) {
      slice.blocked = true;
      slice.blockedReason = event.reason ?? event.summary ?? "blocked";
      continue;
    }
    if (event.kind === "ready") {
      if (!slice) {
        slice = {
          id,
          owner: event.from ?? "",
          summary: event.summary ?? "",
          accept: event.accept ?? "",
          upstream: null,
          input: null,
          auto: false,
          state: "ready",
          phase: "reviewing",
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          closeReason: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          url: null,
          diff: null,
          stat: null,
          artifact: null,
          nextAccept: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
        };
        map.set(id, slice);
      }
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : Math.max(1, slice.round);
      if (r > slice.round) {
        slice.round = r;
        slice.roundsSincePo++;
        slice.verifiers = [];
        slice.verdicts = {};
        slice.state = "ready";
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
      }
      if (event.url !== undefined) slice.url = event.url;
      if (event.diff) slice.diff = event.diff;
      if (event.stat) slice.stat = event.stat;
      if (event.artifact) slice.artifact = event.artifact;
      if (event.nextAccept) slice.nextAccept = event.nextAccept;
      if (event.needsOperator) slice.needsOperator = true;
      if (Array.isArray(event.missingReviewers) && event.missingReviewers.length) {
        slice.missingReviewers = [...event.missingReviewers];
      }
      if (event.handedOff) {
        slice.handedOff = true;
        slice.closed = true;
        slice.outcome = slice.outcome ?? "delivered";
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = "settled";
        slice.settledRound = Math.max(slice.settledRound, r);
      }
      slice.large = Boolean(event.large);
      for (const id of eventRecipients(event.to)) {
        if (id !== "parent" && !slice.verifiers.includes(id)) slice.verifiers.push(id);
      }
      continue;
    }
    if ((event.verdict === "pass" || event.verdict === "fail") && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      if (r === slice.round) {
        slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? "" };
      }
      continue;
    }
    if (event.settled === true && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      slice.settledRound = Math.max(slice.settledRound, r);
      if (slice.settledRound >= slice.round && slice.round > 0) {
        slice.state = "settled";
        const vals = Object.values(event.verdicts ?? {});
        if (vals.length > 0 && vals.every(v => v === "pass")) {
          slice.closed = true;
          slice.outcome = "passed";
        }
      }
    }
  }
  const all = [...map.values()];
  for (const s of all) {
    const verdictList = Object.values(s.verdicts);
    const anyFail = verdictList.some(v => v.verdict === "fail");
    if (s.closed || s.handedOff) s.phase = "done";
    else if (s.blocked) s.phase = "needs-human";
    else if (s.state === "settled") s.phase = anyFail ? "fixing" : "done";
    else if (s.state === "ready") {
      if (anyFail) s.phase = "fixing";
      else if (s.verifiers.length > 0) s.phase = "reviewing";
      else if (s.missingReviewers.length > 0) s.phase = "awaiting-po";
      else if (s.needsOperator || hasParent === false) s.phase = "needs-human";
      else s.phase = "done";
    } else if (s.state === "active") s.phase = "active";
    else s.phase = "queued";
  }
  const allHumanItems = deriveHumanItems(parsedEvents);
  const humanItems = allHumanItems.filter(item => !item.resolved);
  const resolvedHumanCount = allHumanItems.length - humanItems.length;
  const linkedDecisionHumans = new Set();
  let explicitDecisionCount = 0;
  for (const event of parsedEvents) {
    if (event?.kind === "decision" && typeof event.decisionId === "string" && /^D[1-9]\d*$/.test(event.decisionId)) {
      const imp = Number.isInteger(event.importance) ? event.importance : 3;
      if (imp < 3) continue;
      explicitDecisionCount++;
      if (typeof event.humanId === "string" && /^H[1-9]\d*$/.test(event.humanId)) linkedDecisionHumans.add(event.humanId);
    }
  }
  const humanDecisionCount = allHumanItems.filter(item => {
    if (linkedDecisionHumans.has(item.id) && item.dismissed) return false;
    if (item.link || item.category !== "decision") return false;
    if (Number.isInteger(item.importance) && item.importance < 3) return false;
    return true;
  }).length;
  const decisionCount = explicitDecisionCount + humanDecisionCount;
  const lineageCache = new Map();
  const lineageLabel = slice => {
    if (lineageCache.has(slice.id)) return lineageCache.get(slice.id);
    const parts = [];
    const seen = new Set();
    let cur = slice;
    while (cur && !seen.has(cur.id)) {
      seen.add(cur.id);
      parts.unshift(cur === slice ? cur.id : `${cur.id}${cur.phase === "done" && cur.outcome !== "closed" ? " ✓" : ""}`);
      cur = cur.upstream ? map.get(cur.upstream) : null;
    }
    const label = parts.join(" › ");
    lineageCache.set(slice.id, label);
    return label;
  };
  const slices = all.map(s => {
    const checks = s.verifiers.map(v => ({ id: v, verdict: s.verdicts[v]?.verdict ?? null, summary: s.verdicts[v]?.summary ?? "" }));
    const failures = s.closed ? [] : checks.filter(c => c.verdict === "fail");
    const [failCheck] = failures;
    return {
      id: s.id,
      owner: s.owner,
      summary: s.summary,
      accept: s.accept || "",
      nextAccept: s.nextAccept ?? null,
      updatedAt: touched.get(s.id) ?? null,
      upstream: s.upstream,
      lineage: lineageLabel(s),
      state: s.state,
      phase: s.phase,
      outcome: s.outcome ?? null,
      closeReason: s.closeReason ?? null,
      missingReviewers: s.missingReviewers ?? [],
      round: s.round,
      url: s.url,
      diff: s.diff,
      stat: s.stat ?? null,
      artifact: s.artifact ?? s.input ?? null,
      blockedReason: s.blockedReason,
      large: s.large,
      verdicts: Object.fromEntries(Object.entries(s.verdicts).map(([k, v]) => [k, v.verdict])),
      checks,
      failNote: failCheck ? { by: failCheck.id, summary: failCheck.summary, failCount: failures.length } : null,
    };
  });
  const openRaw = slices.filter(s => s.phase !== "done");
  const openSorted = [...openRaw].sort((a, b) => (PHASE_PRIORITY[a.phase] ?? 9) - (PHASE_PRIORITY[b.phase] ?? 9));
  const needsHuman = openSorted.filter(s => s.phase === "needs-human");
  const allInProgress = openSorted.filter(s => s.phase !== "needs-human");
  const inProgress = allInProgress.slice(0, maxVisible);
  const hiddenInProgressCount = Math.max(0, allInProgress.length - inProgress.length);
  const closedCount = slices.filter(s => s.phase === "done" && s.outcome === "closed").length;
  const settledCount = slices.filter(s => s.phase === "done" && s.outcome !== "closed").length;
  const visible = openRaw.slice(0, maxVisible).map(s => ({
    id: s.id,
    owner: s.owner,
    state: s.state,
    round: s.round,
    url: s.url,
    large: s.large,
    checks: s.checks.map(c => ({ id: c.id, verdict: c.verdict })),
  }));
  const hiddenOpenCount = Math.max(0, openRaw.length - visible.length);
  const counts = {
    needsHuman: needsHuman.length,
    humanItems: humanItems.length,
    fixing: allInProgress.filter(s => s.phase === "fixing").length,
    active: allInProgress.filter(s => s.phase === "reviewing" || s.phase === "active" || s.phase === "queued" || s.phase === "awaiting-po").length,
    done: settledCount,
    ...(closedCount > 0 ? { closed: closedCount } : {}),
  };
  return {
    previewUrl: latestPreviewUrl,
    visible,
    hiddenOpenCount,
    settledCount,
    closedCount,
    slices,
    needsHuman,
    humanItems,
    resolvedHumanCount,
    allHumanItems,
    decisionCount,
    inProgress,
    hiddenInProgressCount,
    counts,
    recentEvents: recentEvents.slice(-24),
  };
}

export function groupRunsByParent(runs, liveByAddr = null, sliceBoards = null, allTerminals = [], serversByTerminal = null, decisions = null) {
  const groups = new Map();
  const ensure = parent => {
    const key = parent ?? "__none__";
    if (!groups.has(key)) {
      groups.set(key, {
        key,
        parent,
        runs: [],
        subs: [],
        servers: [],
        cards: [],
        operatorSlices: [],
        get flowRequestCount() { return this.cards.length + this.operatorSlices.length; },
        subCount: 0,
        serverCount: 0,
        roleCount: 0,
        workingCount: 0,
        blockedCount: 0,
        needsHumanCount: 0,
        humanItemsCount: 0,
        fixingCount: 0,
        activeSliceCount: 0,
      });
    }
    return groups.get(key);
  };
  const liveMap = new Map((allTerminals ?? []).filter(t => t?.state === "live").map(t => [t.address, t]));
  const roleToParent = new Map();
  const liveRunIds = new Set();
  for (const run of runs ?? []) {
    liveRunIds.add(run.runId);
    const parent = run.parent ?? null;
    const bucket = ensure(parent);
    bucket.runs.push(run);
    for (const role of run.roles ?? []) {
      bucket.roleCount++;
      if (role.address) roleToParent.set(role.address, parent);
      if (role.status === "working") bucket.workingCount++;
      else if (role.status === "blocked") {
        bucket.blockedCount++;
        bucket.needsHumanCount++;
      }
    }
    const board = sliceBoards instanceof Map ? sliceBoards.get(run.runId) : sliceBoards?.[run.runId];
    if (parent === null) {
      for (const slice of board?.needsHuman ?? []) {
        bucket.operatorSlices.push({
          ...slice, runId: run.runId,
          ownerAddress: run.roles?.find(role => role.id === slice.owner)?.address ?? null,
        });
      }
    }
    if (board?.counts) {
      bucket.needsHumanCount += board.counts.needsHuman ?? 0;
      bucket.fixingCount += board.counts.fixing ?? 0;
      bucket.activeSliceCount += board.counts.active ?? 0;
    }
  }
  const rootOf = addr => {
    let cur = addr;
    const seen = new Set();
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      if (roleToParent.has(cur)) return roleToParent.get(cur);
      const t = liveMap.get(cur);
      if (!t?.parent) return cur;
      cur = t.parent;
    }
    return cur ?? null;
  };
  for (const term of allTerminals ?? []) {
    if (!term || term.state !== "live" || !term.parent || term.address?.includes("/") || term.labels?.["hc.team.run"]) continue;
    const rootParent = rootOf(term.parent);
    const bucket = ensure(rootParent);
    bucket.subs.push(term);
    bucket.subCount++;
    if (term.status === "working") bucket.workingCount++;
    else if (term.status === "blocked") {
      bucket.blockedCount++;
      bucket.needsHumanCount++;
    }
  }
  if (serversByTerminal && typeof serversByTerminal === "object") {
    for (const [addr, list] of Object.entries(serversByTerminal)) {
      if (!Array.isArray(list) || !list.length) continue;
      const ownerTerm = liveMap.get(addr) ?? (liveByAddr instanceof Map ? liveByAddr.get(addr) : null);
      if (!ownerTerm) continue;
      // Attach listening servers owned by a PO, a sub-session, or a team role to the PO's Runs bucket.
      const isAgentOrChild = Boolean(ownerTerm.parent || ownerTerm.program?.agent || groups.has(addr) || roleToParent.has(addr));
      if (!isAgentOrChild) continue;
      const rootParent = rootOf(addr);
      const bucket = ensure(rootParent);
      for (const srv of list) {
        if (!srv?.url || bucket.servers.some(s => s.url === srv.url)) continue;
        bucket.servers.push({ ownerAddr: addr, url: srv.url, port: srv.port ?? null, process: srv.process ?? "", cwd: srv.cwd ?? null });
        bucket.serverCount++;
      }
    }
  }
  if (decisions) {
    const endedWithoutParent = new Set();
    const includeSource = ({ run, parent }) => {
      if (!run || liveRunIds.has(run)) return;
      ensure(parent ?? null);
      // Only --no-parent needs a run ID fallback. Supplying any other ended
      // run as live would bypass the recipient stamp check in cardsForParent.
      if (!parent) endedWithoutParent.add(run);
    };
    for (const card of decisions.cards) {
      includeSource(card.source);
      for (const pointer of card.linkedPointers ?? []) includeSource(pointer);
      if (!card.source.run && card.recipient) {
        const term = liveMap.get(card.recipient.address);
        if (term && decisions.recipientKey(term) === decisions.recipientKey(card.recipient)) ensure(rootOf(term.address));
      }
    }
    for (const bucket of groups.values()) {
      const addresses = [bucket.parent, ...bucket.runs.flatMap(r => r.roles.map(role => role.address)),
        ...bucket.subs.map(term => term.address)];
      const terminalKeys = addresses.map(addr => liveMap.get(addr)).filter(Boolean).map(decisions.recipientKey).filter(Boolean);
      const runIds = bucket.runs.map(run => run.runId);
      if (!bucket.parent) runIds.push(...endedWithoutParent);
      const parentTerm = liveMap.get(bucket.parent) ?? liveByAddr?.get(bucket.parent);
      bucket.cards = decisions.cardsForParent(decisions.cards, {
        parent: bucket.parent, parentKey: decisions.recipientKey(parentTerm), runIds, terminalKeys,
      });
      // An address can be reused after a PO exits. Don't leave an empty group for a stale recipient.
      if (!bucket.cards.length && !bucket.runs.length && !bucket.subs.length && !bucket.servers.length) groups.delete(bucket.key);
      bucket.humanItemsCount = bucket.cards.length;
      bucket.needsHumanCount += bucket.cards.length;
    }
  }
  const hasLive = parent => Boolean(parent && (!liveByAddr || liveByAddr.has(parent)));
  return [...groups.values()].sort((a, b) => {
    const rank = item => (item.parent === null ? 2 : hasLive(item.parent) ? 0 : 1);
    return rank(a) - rank(b);
  });
}

export function buildLaunchNotice({ success, output, stderr, stdout }) {
  const failedLines = [
    ...(output?.roles ?? []).filter(role => !role.sent)
      .map(role => `${role.id}: ${role.reason || "brief not sent"}${role.worktree ? " (worktree)" : ""}`),
    ...(output?.servers ?? []).filter(srv => !srv.ready && srv.reason)
      .map(srv => `${srv.id}: ${srv.reason}${srv.port ? ` (:${srv.port})` : ""}`),
  ];
  if (success) {
    if (!failedLines.length) return null;
    return { title: output?.runId ? `Launch · #${output.runId}` : "Launch warning", lines: failedLines, error: null };
  }
  const error = output?.roles
    ? "No roles were launched successfully."
    : formatValidationError(stderr, stdout);
  return { title: output?.runId ? `Launch · #${output.runId}` : null, lines: failedLines, error };
}

export function groupRuns(allTerminals) {
  const runs = new Map();
  for (const terminal of allTerminals) {
    const labels = terminal.labels;
    const runId = labels?.["hc.team.run"];
    if (terminal.state !== "live" || terminal.address.includes("/") || !runId) continue;
    if (!runs.has(runId)) runs.set(runId, {
      runId, presetId: labels["hc.team.preset"] ?? null, cwd: labels["hc.team.cwd"] ?? null,
      parent: labels["hc.team.parent"] ?? null, roles: [], servers: [],
    });
    const run = runs.get(runId);
    const role = labels["hc.team.role"], server = labels["hc.team.server"];
    const task = parseTask(labels["hc.team.task"]);
    const title = liveTitle(terminal);
    const row = {
      address: terminal.address, status: terminal.status ?? null, last: parseLast(labels["hc.team.last"]),
      ...(task ? { task } : {}),
      ...(title ? { title } : {}),
    };
    if (role) run.roles.push({ id: role, ...row });
    else if (server) run.servers.push({ id: server, ...row });
  }
  return [...runs.values()];
}

export function availableParents(activeSpace, allPanes, allTerminals) {
  if (!activeSpace) return [];
  const tabs = new Set(activeSpace.tabs.map(tab => tab.id));
  const paneByAddress = new Map(allPanes.filter(pane => pane.terminal).map(pane => [pane.terminal, pane]));
  const live = allTerminals.filter(terminal => terminal.state === "live");
  const byAddress = new Map(live.map(terminal => [terminal.address, terminal]));
  // Parked agents without their own layout labels still belong to their parent's space.
  function inSpace(terminal) {
    const seen = new Set();
    while (terminal && !seen.has(terminal.address)) {
      seen.add(terminal.address);
      const pane = paneByAddress.get(terminal.address);
      if (pane) return tabs.has(pane.tab);
      const label = terminal.labels?.["herdr.space"];
      if (label) {
        const slash = terminal.address.indexOf("/");
        return (slash === -1 ? label : terminal.address.slice(0, slash + 1) + label) === activeSpace.id;
      }
      terminal = byAddress.get(terminal.parent);
    }
    return false;
  }
  return live.filter(terminal => terminal.program?.agent && !terminal.program.shell && inSpace(terminal));
}

export function pickFocusedParent(activeSpace, allPanes, allTerminals, focusedInfo) {
  const candidates = availableParents(activeSpace, allPanes, allTerminals);
  const localFocus = !focusedInfo?.space || focusedInfo.space === activeSpace?.id;
  if (localFocus && focusedInfo) {
    const pane = focusedInfo.pane ? allPanes.find(p => p.pane === focusedInfo.pane) : null;
    for (const addr of [focusedInfo.shown, focusedInfo.terminal, focusedInfo.agent, pane?.terminal]) {
      if (addr && candidates.some(terminal => terminal.address === addr)) return addr;
    }
  }
  const activeTab = activeSpace?.tabs?.find(tab => tab.active);
  if (activeTab) {
    const activePane = allPanes.find(p => p.tab === activeTab.id && p.focused);
    if (activePane?.terminal && candidates.some(terminal => terminal.address === activePane.terminal)) {
      return activePane.terminal;
    }
  }
  return null;
}

export function pickDefaultParent(activeSpace, allPanes, allTerminals, focusedInfo, fallback = null) {
  const candidates = availableParents(activeSpace, allPanes, allTerminals);
  return pickFocusedParent(activeSpace, allPanes, allTerminals, focusedInfo)
    || (fallback && candidates.find(terminal => terminal.address === fallback)?.address)
    || candidates[0]?.address || null;
}

export function resolveSpaceCwd(space, allPanes, focusedInfo) {
  if (!space || space.machine || space.id.includes("/")) return null;
  const tab = space.tabs.find(tab => tab.active);
  const panes = tab ? allPanes.filter(pane => pane.tab === tab.id) : [];
  const focusedPane = focusedInfo?.space === space.id && focusedInfo.tab === tab?.id
    ? panes.find(pane => pane.pane === focusedInfo.pane) : null;
  return (focusedPane ?? panes.find(pane => pane.focused))?.cwd
    || panes.find(pane => pane.cwd)?.cwd || space.folder || null;
}

export function formatValidationError(stderr, stdout) {
  for (const output of [stderr, stdout]) {
    try {
      const error = JSON.parse(output)?.error;
      if (!error?.message) continue;
      const issues = Array.isArray(error.issues) ? error.issues : [];
      return [error.message, ...issues.map(issue => `${issue.path || "/"}: ${issue.message}`)].join("\n");
    } catch { /* Non-JSON diagnostics are used below. */ }
  }
  return stderr?.trim() || stdout?.trim() || "hj-team failed without diagnostics.";
}
