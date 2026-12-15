import { answerCommand, countCards, groupCards, mergeLinked, parseCards, recipientFor, triageKey } from "./decision-card.js";
import { deliveryActionState, recipientKey } from "./agent-delivery.js";
import { createDecisionWatch } from "./decision-watch.js";

const TRIAGE = "hj-inbox.triage";
const HC = "hc-team";
const binaries = new WeakMap();
export function resolveHcTeam({ exec, home }) {
  if (!binaries.has(exec)) {
    const fallback = `${home()}/.local/bin/hc-team`;
    binaries.set(exec, Promise.resolve().then(() => exec("which", [HC], { timeout: 8000 }))
      .then(out => out.code === 0 && out.stdout.trim() || fallback).catch(() => fallback));
  }
  return binaries.get(exec);
}

const reason = error => String(error?.message ?? error).split("\n")[0];
function relevant(dir, path) {
  // Both default stores live under ~/.local; only filter *inside* the store.
  const relative = path.startsWith(dir + "/") ? path.slice(dir.length + 1) : path;
  if (/\.lock(?:\/|$)|\.tmp(?:-[^/]*)?$|(?:^|\/)\.tmp[^/]*$/.test(relative)) return false;
  return !relative.startsWith(".local/") || relative.startsWith(".local/claims/");
}

export function createDecisionInbox({ exec, home, terminals, shared, setShared, watchFolder, checking = () => false,
  delivery, locations, coordinated = false, history = true, onChange = () => {} }) {
  const where = { ...locations };
  const owners = where.ade?.store ? ["ade", HC] : [HC];
  const cache = { ade: { cards: [] }, [HC]: { cards: [], pointers: [] } };
  const writes = new Map(), watches = new Map();
  let cards = [], errors = [], loading, generation = 0, active = false, refreshQueued = false;
  let snoozeAt, expires, cached, triageRaw, burst, watchEpoch = 0, historyLoaded = false;
  const coordinator = coordinated && createDecisionWatch({
    scope: JSON.stringify([where.ade?.store, where.ade?.cli, home()]), shared, setShared,
    lead: cx => { arm(cx); refresh(cx); }, yieldWatch: disarm, invalidate: refresh, syncJournals,
  });
  const owns = () => !coordinator || coordinator.owns();
  const deliveryItem = card => {
    const id = card?.answer?.delivery_id, location = where[card?.owner];
    return id && location ? delivery[card.owner].read(location.store)[id] : undefined;
  };

  // A follower can queue a busy recipient without touching either CLI store.
  // Herdr redraws on journal writes; resume the idle check even if that window
  // has already closed. read() reuses the same object until the journal changes.
  const journals = new Map();
  function syncJournals(cx) {
    for (const [owner, previous] of journals) {
      const location = where[owner];
      const journal = delivery[owner].read(location.store);
      if (previous !== journal) {
        journals.set(owner, journal);
        delivery[owner].sync(location, cx);
      }
    }
  }

  function snapshot(cx) {
    if (cx && coordinator) coordinator.follow(cx);
    const triage = shared(TRIAGE) ?? {};
    const raw = JSON.stringify(triage), now = Date.now();
    if (cached?.cards !== cards || triageRaw !== raw || expires <= now) {
      triageRaw = raw;
      const groups = groupCards(cards, triage, now);
      const next = groups.snoozed[0];
      expires = next && triage[triageKey(next)].until;
      cached = { cards, errors, historyLoaded, triage, groups, counts: countCards(cards, triage, now) };
    }
    if (active && cx && expires !== snoozeAt) {
      const at = snoozeAt = expires;
      if (at) cx.timer.after(at - now, cx => {
        if (active && snoozeAt === at) { snoozeAt = null; onChange(snapshot(cx), cx); }
      });
    }
    return cached;
  }

  function update(card, patch, cx) {
    const { triage } = snapshot(), key = triageKey(card);
    if (Object.keys(patch).every(k => triage[key]?.[k] === patch[k])) return;
    setShared(TRIAGE, { ...triage, [key]: { ...triage[key], ...patch } });
    onChange(snapshot(cx), cx);
  }

  async function command(owner, args) {
    if (checking()) throw new Error("Decision inbox disabled during check");
    if (owner === HC && !where[HC]) {
      const cli = await resolveHcTeam({ exec, home });
      where[HC] ??= { cli, store: HC, protocol: HC };
    }
    const location = where[owner];
    if (!location?.cli) throw new Error("저장소 설정을 확인하세요.");
    const argv = owner === "ade" ? ["--store", location.store, ...args] : args;
    const out = await exec(location.cli, argv, { timeout: 10000 });
    if (out.code !== 0) {
      let message = out.stderr?.trim();
      if (!message && out.stdout) {
        try { message = JSON.parse(out.stdout)?.error?.message; } catch { /* Non-JSON command failure. */ }
      }
      throw new Error(reason(message || `${location.cli}: exit ${out.code}`));
    }
    return out.stdout;
  }

  function sync(cx) {
    if (checking()) return;
    snapshot(cx);
    if (owns()) for (const owner of owners) if (where[owner]) delivery[owner].sync(where[owner], cx);
  }

  async function list(owner, state) {
    const args = owner === "ade" ? ["decision", "list"] : ["human", "list", "--cards"];
    const data = parseCards(await command(owner, [...args, "--state", state, "--json"]));
    if (data.cards.some(c => c.owner !== owner)) throw new Error("Invalid decision owner");
    return data;
  }

  async function readLists(cx, skip, version) {
    const full = history;
    const results = await Promise.allSettled(owners.map(owner => list(owner, full ? "all" : "active")));
    if (version !== generation || history !== full) return snapshot();
    const issues = [];
    results.forEach((result, index) => {
      const owner = owners[index];
      if (result.status === "rejected") { issues.push(`${owner}: ${reason(result.reason)}`); return; }
      const data = cache[owner] = result.value;
      if (data.rejected) issues.push(`${owner}: 잘못된 항목 ${data.rejected}개`);
      if (owns()) {
        delivery[owner].adopt(where[owner], data.cards, cx, skip);
        if (coordinator) journals.set(owner, delivery[owner].read(where[owner].store));
      }
    });
    let merged = mergeLinked(cache.ade.cards, cache[HC]);
    // A dismissed or already completed report may have left the active set
    // before the team saw its receipt. Resolve all such pointers in one read.
    if (!issues.length && !full && where.ade?.store && merged.cards.some(c => c.missing)) {
      try { merged = mergeLinked((await list("ade", "all")).cards, cache[HC]); }
      catch (error) { issues.push(`ade: ${reason(error)}`); }
    }
    if (version !== generation || history !== full) return snapshot();
    if (owns() && merged.mirror.length && !issues.length) {
      try { await command(HC, ["human", "mirror", ...merged.mirror, "--json"]); }
      catch (error) { issues.push(`mirror: ${reason(error)}`); }
    }
    if (version !== generation || history !== full) return snapshot();
    cards = full ? merged.cards : merged.cards.filter(c => c.state === "open" || c.state === "answered");
    errors = issues;
    // Triage changes can redraw the old list while the history request is pending.
    historyLoaded = full && !issues.length;
    // Only a complete projection can retire obsolete read/snooze markers.
    if (owns() && !issues.length && where.ade?.store) {
      const triage = shared(TRIAGE);
      if (triage) {
        const keys = new Set(cards.filter(c => c.state === "open").map(triageKey));
        const keep = Object.entries(triage).filter(([key]) => keys.has(key));
        if (keep.length !== Object.keys(triage).length) setShared(TRIAGE, Object.fromEntries(keep));
      }
    }
    if (owns() && active && rearmAfterLoad) {
      rearmAfterLoad = false;
      const dir = `${home()}/.local/state/hc-team/inbox`;
      if (!watches.has(dir)) {
        watch(dir, cx);
        if (watches.has(dir)) refresh(cx);
      }
    }
    if (coordinator) coordinator.publish();
    const state = snapshot(cx);
    onChange(state, cx);
    return state;
  }

  function setHistory(enabled, cx) {
    if (history === enabled) return;
    history = enabled;
    refresh(cx);
  }

  function load(cx, skip) {
    if (checking()) return Promise.resolve(snapshot());
    if (loading) return loading;
    const pending = readLists(cx, skip, generation).finally(() => { if (loading === pending) loading = null; });
    return loading = pending;
  }

  // A watch event may arrive while the list process still has the old data.
  // Buffer one trailing read instead of dropping it or polling continuously.
  function refresh(cx) {
    if (!active || refreshQueued) return;
    refreshQueued = true;
    const version = generation;
    cx.spawn(async cx => {
      if (loading) await loading;
      if (version !== generation) return;
      refreshQueued = false;
      await load(cx);
    });
  }

  function queueRefresh(cx) {
    if (burst) return;
    const ticket = burst = {};
    cx.timer.after(100, cx => {
      if (ticket !== burst) return;
      burst = null;
      refresh(cx);
    });
  }

  function watch(dir, cx, notices = false) {
    const version = watchEpoch;
    function wait() {
      const watch = watchFolder(dir);
      watches.set(dir, watch);
      return watch;
    }
    function restart(cx) {
      if (version !== watchEpoch) return;
      watches.delete(dir);
      cx.timer.after(30000, cx => {
        if (version !== watchEpoch || checking() || watches.has(dir)) return;
        watch(dir, cx, notices);
        if (!notices) refresh(cx);
      });
    }
    let first;
    try { first = wait(); } catch { restart(cx); return; }
    cx.spawn(async cx => {
      let next = first;
      while (version === watchEpoch) {
        let paths;
        try {
          paths = await next;
          if (version !== watchEpoch || !owns()) return;
          if (!paths.length) { restart(cx); return; }
          next = wait();
        } catch { restart(cx); return; }
        if (notices) {
          for (const owner of owners) if (where[owner]) delivery[owner].syncDecisions(where[owner], cx, undefined, paths);
        } else if (paths.some(path => relevant(dir, path))) queueRefresh(cx);
      }
    });
  }

  let rearmAfterLoad = false;
  function arm(cx) {
    rearmAfterLoad = true;
    if (where.ade?.store) watch(where.ade.store, cx);
    watch(`${home()}/.local/state/hc-team/inbox`, cx);
    watch(delivery[HC].service.noticeFolder(), cx, true);
  }

  function disarm() {
    watchEpoch++;
    journals.clear();
    burst = null;
    for (const watch of watches.values()) watch.cancel();
    watches.clear();
    for (const owner of owners) delivery[owner].stop();
  }

  function start(cx) {
    if (active || checking()) return;
    active = true;
    for (const owner of owners) {
      delivery[owner].onTransition = refresh;
      if (coordinator) delivery[owner].ownsRecovery = owns;
    }
    // Watch before the initial read. Changes racing the read schedule one
    // trailing refresh, rather than running both CLIs twice on every mount.
    if (coordinator) coordinator.start(cx);
    else arm(cx);
    refresh(cx);
  }

  function stop() {
    active = refreshQueued = false;
    generation++;
    loading = snoozeAt = null;
    disarm();
    if (coordinator) coordinator.stop();
  }

  function save(card, input, cx, form = false) {
    if (writes.has(card.key)) return writes.get(card.key);
    const version = generation;
    const pending = (async () => {
      const { owner, args } = form
        ? { owner: "ade", args: ["decision", "deliver-form", card.report.id, "--json"] }
        : answerCommand(card, input);
      const result = JSON.parse(await command(owner, args));
      const id = result.delivery_id;
      if (version !== generation) return result;
      if (!result.already && !input.dismiss && id) {
        const recipient = input.recipient ?? recipientFor(card, terminals())?.recipient;
        if (recipient) delivery[owner].send(where[owner], id, recipient,
          recipientKey(recipient) === recipientKey(card.recipient), cx);
      }
      if (loading) await loading;
      if (version === generation) await load(cx, new Set([id]));
      return result;
    })().finally(() => writes.delete(card.key));
    writes.set(card.key, pending);
    return pending;
  }

  async function retry(card, recipient, cx) {
    if (writes.has(card.key)) return writes.get(card.key);
    const { choice, text, delivery_id: id } = card.answer;
    const { owner } = card;
    if (!recipientKey(recipient) || !id || card.state !== "answered") throw new Error("받을 에이전트를 선택하세요.");
    const action = deliveryActionState(card, terminals(), deliveryItem(card));
    if (action.retry === "resend") return save(card, { choice, text, replace: id, recipient }, cx);
    if (action.retry !== "select") throw new Error(action.reason || "이미 전달 중이거나 완료된 답변입니다.");
    const original = recipientKey(recipient) === recipientKey(card.recipient);
    const pending = delivery[owner].sendAndWait(where[owner], id, recipient, original, cx, card.answer.delivery)
      .then(() => ({ already: false, delivery_id: id }))
      .finally(() => writes.delete(card.key));
    writes.set(card.key, pending);
    return pending;
  }

  return { start, stop, sync, snapshot, load, retry, deliveryItem, setHistory,
    answer: (card, input, cx) => save(card, input, cx),
    dismiss: (card, cx) => save(card, { dismiss: true }, cx),
    deliverForm: (card, cx, recipient) => save(card, { recipient }, cx, true),
    snooze: (card, until, cx) => update(card, { until }, cx),
    markSeen: (card, cx) => update(card, { seen: true }, cx),
  };
}
