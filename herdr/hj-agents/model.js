function childrenByParent(allTerminals) {
  const byParent = new Map();
  for (const t of allTerminals ?? []) {
    if (!t?.address || !t.parent) continue;
    if (!byParent.has(t.parent)) byParent.set(t.parent, []);
    byParent.get(t.parent).push(t);
  }
  return byParent;
}

function displayParent(t, liveAddrs) {
  const teamParent = t?.labels?.["hc.team.parent"];
  if (teamParent && teamParent !== t.address && (!liveAddrs || liveAddrs.has(teamParent))) return teamParent;
  return t?.parent || null;
}

/** Live terminals by display parent address (`hc.team.parent` when live, else `t.parent`). Build it once per render and hand it to buildAgentRows. */
export function liveChildren(allTerminals) {
  const liveAddrs = new Set();
  for (const t of allTerminals) if (t?.state === "live" && t.address) liveAddrs.add(t.address);
  const byParent = new Map();
  for (const t of allTerminals) {
    if (t.state !== "live") continue;
    const parent = displayParent(t, liveAddrs);
    if (!parent || parent === t.address) continue;
    if (!byParent.has(parent)) byParent.set(parent, []);
    byParent.get(parent).push(t);
  }
  return byParent;
}

/** Collects all live (or paned) descendants of `rootAddr` in post-order (deepest first). */
export function collectDescendantAddresses(rootAddr, allTerminals = [], allPanes = []) {
  if (!rootAddr) return [];
  const paneTerminals = new Set((allPanes ?? []).map((p) => p?.terminal).filter(Boolean));
  const byParent = childrenByParent(allTerminals);
  const visited = new Set([rootAddr]);
  const out = [];
  function visit(parentAddr) {
    for (const child of byParent.get(parentAddr) ?? []) {
      if (visited.has(child.address)) continue;
      visited.add(child.address);
      visit(child.address);
      if (child.state === "live" || paneTerminals.has(child.address)) out.push(child.address);
    }
  }
  visit(rootAddr);
  return out;
}

/** Plans commands to close `rootAddr` and every live/paned descendant, children before parent.
 *  Uses `pane.close` for paned terminals and `terminal.kill` for paned-less terminals so
 *  sub-tabs and `--outlive-parent` sub-sessions are all closed together. */
export function buildClosePlan(rootAddr, allTerminals = [], allPanes = []) {
  if (!rootAddr) return { descendants: [], commands: [] };
  const byAddress = new Map((allTerminals ?? []).filter((t) => t?.address).map((t) => [t.address, t]));
  const panesByTerminal = new Map();
  for (const p of allPanes ?? []) {
    if (!p?.terminal || !p?.pane) continue;
    if (!panesByTerminal.has(p.terminal)) panesByTerminal.set(p.terminal, []);
    panesByTerminal.get(p.terminal).push(p.pane);
  }
  const descendants = collectDescendantAddresses(rootAddr, allTerminals, allPanes);
  const closedPanes = new Set();
  const commands = [];
  for (const addr of [...descendants, rootAddr]) {
    const matchingPanes = panesByTerminal.get(addr) ?? [];
    if (matchingPanes.length > 0) {
      for (const pane of matchingPanes) {
        if (closedPanes.has(pane)) continue;
        closedPanes.add(pane);
        commands.push({ name: "pane.close", args: { pane } });
      }
    } else if (byAddress.get(addr)?.state === "live") {
      commands.push({ name: "terminal.kill", args: { terminal: addr } });
    }
  }
  return { descendants, commands };
}

/** Walk up displayParent from `ownerAddr` to find the owning live agent terminal, or null. */
export function resolveParentAgent(ownerAddr, allTerminals = [], allAgents = []) {
  if (!ownerAddr) return null;
  const byAddr = new Map((allTerminals ?? []).filter((t) => t?.address).map((t) => [t.address, t]));
  const liveAddrs = new Set((allTerminals ?? []).filter((t) => t?.state === "live" && t.address).map((t) => t.address));
  const agentAddrs = new Set((allAgents ?? []).map((a) => a?.address).filter(Boolean));
  const isLiveAgent = (addr) => {
    const t = byAddr.get(addr);
    if (agentAddrs.has(addr)) return !t || t.state === "live";
    return Boolean(t?.state === "live" && (t.program?.agent || t.status?.app));
  };
  const visited = new Set();
  let cur = ownerAddr;
  while (cur && !visited.has(cur)) {
    visited.add(cur);
    if (isLiveAgent(cur)) return cur;
    const t = byAddr.get(cur);
    cur = t ? displayParent(t, liveAddrs) : null;
  }
  return null;
}

/** Plans how to stop a server row safely (never killing an agent or user shell) and what minimal
 *  notice to deliver to its parent agent, if one owns it. */
export function buildStopServerPlan(target, { agents = [], terminals = [] } = {}) {
  const ownerAddr = target?.ownerAddr ?? null;
  const srv = target?.srv ?? null;
  const ownerTerm = ownerAddr ? (terminals ?? []).find((t) => t?.address === ownerAddr) ?? null : null;
  const ownerIsAgent = Boolean(ownerAddr && (ownerTerm?.program?.agent || ownerTerm?.status?.app || (agents ?? []).some((a) => a?.address === ownerAddr)));
  const parentAgent = resolveParentAgent(ownerAddr, terminals, agents);

  let kill = null;
  let redundantHcSend = false;
  const isRemote = Boolean(ownerAddr?.includes("/"));
  const isDedicatedServerTerm = Boolean(!isRemote && !ownerIsAgent && ownerTerm?.state === "live" && ownerTerm.labels?.["hc.team.server"]);

  if (isDedicatedServerTerm) {
    kill = { kind: "terminal", terminal: ownerAddr };
    // herdr-core emits an exit note to the process parent when a child terminal ends.
    redundantHcSend = Boolean(parentAgent && ownerTerm.parent === parentAgent);
  } else if (!isRemote && Number.isInteger(srv?.pid) && srv.pid > 1) {
    if (!(ownerIsAgent && ownerTerm?.pid === srv.pid)) {
      kill = { kind: "pid", pid: srv.pid, ownerPid: ownerTerm?.pid ?? null };
    }
  }

  const url = shortUrl(srv?.url ?? "");
  const port = Number.isInteger(srv?.port) ? srv.port : null;
  const pid = Number.isInteger(srv?.pid) ? srv.pid : null;
  const where = `${url}${port ? ` (port ${port})` : ""}`;
  const notice = parentAgent && url ? {
    event: "server_stopped",
    url,
    port,
    pid,
    text: `[herdr] 사용자가 서버를 종료했습니다: ${where}. 재실행하지 말고 종료된 상태로 인지하세요.`,
    fallbackText: `[herdr] 서버 종료됨(사용자): ${where}. 재실행·확인 불필요. '확인' 한 단어만 답해 주세요.`,
  } : null;

  return { kill, parentAgent, redundantHcSend, notice };
}

export function buildServerMenuItems(target, { agents = [], terminals = [] } = {}) {
  const srv = target?.srv ?? null;
  const url = shortUrl(srv?.url ?? "");
  if (!url) return [];
  const ownerAddr = target?.ownerAddr ?? null;
  const plan = buildStopServerPlan(target, { agents, terminals });
  const items = [
    { id: "copy-url", label: "Copy URL", icon: "files", action: "copy-url", value: url },
  ];
  if (ownerAddr) {
    items.push({ id: "focus-terminal", label: "Focus terminal", hint: ownerAddr, icon: "terminal", action: "focus-terminal", value: ownerAddr });
  }
  if (plan.kill) {
    items.push({
      id: "stop-server",
      label: "Stop server",
      hint: srv?.port ? `:${srv.port}` : (srv?.pid ? `pid ${srv.pid}` : ""),
      icon: "x",
      separator: true,
      action: "stop-server",
    });
  }
  return items;
}

/** Optimistically remove a stopped server from the cached snapshot so the row clears immediately. */
export function pruneStoppedServer(snap, { pid = null, terminal = null } = {}) {
  const byTerminal = {};
  for (const [addr, rows] of Object.entries(snap?.byTerminal ?? {})) {
    if (terminal && addr === terminal) continue;
    const kept = (rows ?? []).filter((r) => !(pid && r?.pid === pid));
    if (kept.length) byTerminal[addr] = kept;
  }
  const detached = (snap?.detached ?? []).filter((r) => !(pid && r?.pid === pid));
  return { byTerminal, detached };
}

export function buildAgentMenuItems(target, { agents = [], terminals = [], panes = [] } = {}) {
  const address = target?.address;
  if (!address) return [];
  const agent = (agents ?? []).find((a) => a?.address === address) ?? null;
  const term = (terminals ?? []).find((t) => t?.address === address) ?? null;
  const hasPane = (panes ?? []).some((p) => p?.terminal === address);
  const subCount = collectDescendantAddresses(address, terminals, panes).length;
  const items = [
    {
      id: "copy-id",
      label: "Copy ID",
      hint: address,
      icon: "files",
      action: "copy-id",
      value: address,
    },
  ];
  if (target.isSub) {
    if (hasPane) {
      const liveAddrs = new Set((terminals ?? []).filter((t) => t?.state === "live" && t.address).map((t) => t.address));
      const parentAddr = displayParent(term, liveAddrs);
      const parentTerm = parentAddr ? (terminals ?? []).find((t) => t?.address === parentAddr) : null;
      const parentLabel = parentTerm?.name || parentTerm?.address || parentAddr || "parent";
      items.push({
        id: "park",
        label: `Send back to ${parentLabel}`,
        icon: "terminal",
        command: { name: "terminal.park", args: { terminal: address } },
      });
    } else if (term?.state === "live") {
      items.push({
        id: "keep",
        label: "Keep as tab",
        icon: "terminal",
        command: { name: "terminal.keep", args: { terminal: address } },
      });
    }
  } else if (agent || term?.state === "live") {
    const pinned = Boolean(agent?.pinned ?? term?.labels?.["herdr.pinned"]);
    items.push({
      id: "pin",
      label: pinned ? "Unpin" : "Pin to top",
      icon: pinned ? "pin-off" : "pin",
      command: { name: "terminal.pin", args: { terminal: address, pinned: !pinned } },
    });
  }
  items.push({
    id: "close",
    label: "Close",
    hint: subCount > 0 ? `+${subCount} sub` : "",
    icon: "x",
    separator: items.length > 0,
    action: "close",
  });
  return items;
}

function serverRows(servers, ownerKey, ownerAddr, expandedOwners, maxVisible, lead = [], hasNext = false) {
  const limit = expandedOwners.has(ownerKey) ? servers.length : maxVisible;
  const rows = servers.slice(0, limit).map((srv) => ({ kind: "server", ownerKey, ownerAddr, srv }));
  const remaining = servers.length - rows.length;
  if (remaining > 0) rows.push({ kind: "more", ownerKey, remaining });
  return rows.map((row, i) => ({ ...row, lines: [...lead, hasNext || i < rows.length - 1 ? "├" : "└"] }));
}

/** `children`: liveChildren() of every terminal, shared by all agents' rows. */
export function buildAgentRows(agentAddr, children, serversByTerminal, expandedOwners, maxVisible = 3) {
  const rows = [];
  const visited = new Set([agentAddr]);
  function append(ownerAddr, lead) {
    const subs = (children.get(ownerAddr) ?? []).filter((t) => t?.address && !visited.has(t.address));
    rows.push(...serverRows(serversByTerminal[ownerAddr] ?? [], ownerAddr, ownerAddr, expandedOwners, maxVisible, lead, subs.length > 0));
    for (const [i, t] of subs.entries()) {
      visited.add(t.address);
      const last = i === subs.length - 1;
      rows.push({ kind: "sub", t, lines: [...lead, last ? "└" : "├"] });
      append(t.address, [...lead, last ? "" : "│"]);
    }
  }
  append(agentAddr, []);
  return rows;
}

/** `git rev-parse --path-format=absolute --git-dir --git-common-dir --show-toplevel` → the name of the
 *  linked worktree, or null in the repository's own checkout. The name is the folder's without the
 *  repository's before it: worktrunk and Claude put "repo.feature-x" next to "repo". */
export function worktreeName(stdout) {
  const [gitDir, commonDir, top] = (stdout ?? "").split(/\r?\n/);
  if (!gitDir || !commonDir || !top || gitDir === commonDir) return null;
  const base = (path) => path.replace(/\/+$/, "").split("/").pop();
  const folder = base(top);
  // A bare repository's common dir is the repository itself ("repo.git").
  const repo = /\/\.git\/*$/.test(commonDir) ? base(commonDir.replace(/\/\.git\/*$/, "")) : base(commonDir).replace(/\.git$/, "");
  const rest = repo && folder.startsWith(repo) ? folder.slice(repo.length) : "";
  return /^[._-]./.test(rest) ? rest.slice(1) : folder;
}

function directory(path) {
  if (!path) return "";
  const win = /^[A-Za-z]:[\\/]|^\\\\/.test(path);
  return (win ? path.replaceAll("\\", "/").toLowerCase() : path).replace(/\/+$/, "");
}

export function buildShellServerGroups(allTerminals, listedAgentAddrs, spacesList, serversByTerminal, detachedServers, expandedOwners, maxVisible = 3) {
  // A terminal can be rendered under an agent without appearing in agents().
  const listed = new Set(listedAgentAddrs);
  const children = liveChildren(allTerminals);
  for (const addr of listed) {
    for (const t of children.get(addr) ?? []) listed.add(t.address);
  }

  // hj-team scans only this machine. Don't match its folders to remote spaces.
  const spaces = spacesList.filter((s) => !s.machine);
  const byId = new Map(spaces.map((s) => [s.id, s]));
  const longestFirst = (a, b) => b[1].length - a[1].length || b[2] - a[2];
  const folders = spaces.filter((s) => s.folder).map((s) => [s, directory(s.folder), 0]).sort(longestFirst);
  // For detached servers, longest prefix wins; on equal paths, a space's live terminal cwd beats its stale creation folder.
  const detachedFolders = [...folders];
  for (const t of allTerminals) {
    if (t.state !== "live" || t.address.includes("/") || !t.cwd) continue;
    const space = byId.get(t.labels?.["herdr.space"]);
    if (space) detachedFolders.push([space, directory(t.cwd), 1]);
  }
  detachedFolders.sort(longestFirst);
  const spaceFor = (cwd, candidates = folders) => {
    if (!cwd) return null;
    const path = directory(cwd);
    return candidates.find(([, folder]) => path === folder || path.startsWith(`${folder}/`))?.[0] ?? null;
  };

  const groups = new Map();
  const ownersFor = (space) => {
    const key = space?.id ?? null;
    if (!groups.has(key)) groups.set(key, { space, owners: [] });
    return groups.get(key).owners;
  };
  for (const t of allTerminals) {
    const servers = serversByTerminal[t.address];
    if (t.state !== "live" || listed.has(t.address) || !servers?.length) continue;
    const space = byId.get(t.labels?.["herdr.space"]) ?? spaceFor(t.cwd);
    const name = t.name || t.program?.name || t.template || t.address;
    ownersFor(space).push({
      ownerKey: t.address,
      label: name === t.address ? name : `${name} · ${t.address}`,
      rows: serverRows(servers, t.address, t.address, expandedOwners, maxVisible),
    });
  }
  const bySpace = new Map();
  for (const srv of detachedServers) {
    const space = spaceFor(srv.cwd, detachedFolders);
    if (!space) continue;
    if (!bySpace.has(space)) bySpace.set(space, []);
    bySpace.get(space).push(srv);
  }
  for (const [space, servers] of bySpace) {
    const ownerKey = `detached-${space.id}`;
    ownersFor(space).push({
      ownerKey,
      label: "Detached",
      rows: serverRows(servers, ownerKey, null, expandedOwners, maxVisible),
    });
  }

  return [...spaces.map((s) => groups.get(s.id)), groups.get(null)].filter(Boolean);
}

// Space headers, owner labels, and each visible URL or "more" row.
export function countServerRows(shellGroups) {
  return shellGroups.reduce((count, group) =>
    count + 1 + group.owners.reduce((rows, owner) => rows + 1 + owner.rows.length, 0), 0);
}

export function openUrlCommand(platform, url) {
  if (platform === "windows") return { cmd: "cmd", args: ["/c", "start", "", url] };
  return { cmd: platform === "macos" ? "open" : "xdg-open", args: [url] };
}

export function shortUrl(url) {
  // GPUI truncates to the actual space available, not a fixed character count.
  return url.trim();
}
