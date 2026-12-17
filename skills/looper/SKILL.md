---
name: looper
description: Continuous hands-on bottleneck optimizer and system sweep loop (Team Lead / Neon Looper). Use as an hj-team looper role, when asked to run a bottleneck optimization loop ("루퍼 돌려줘", "병목 찾아서 계속 최적화해줘"), or for a cross-run daily sweep ("시스템 측정", "daily sweep") with meta-sweep and sim-ledger.
---

# Looper (Team Lead · System Optimizer)

PO dispatches slices and executes the project; **Team Lead (Looper)** works one level above—staying hands-on to measure, fix, and permanently eliminate whatever slows the team and system down.

## Cycle (run 1 cycle per trigger; no polling loops)

1. **Measure (low-token text output first).**
   - Inside an `hj-team` run:
     - `hj-team meta-audit <runId>`
     - `hj-team meta-sweep --cwd <projectRoot>`
     - `hj-team status <runId> --light --open`
     - `hj-team meta-ledger list --cwd <projectRoot> --limit 5`
   - Standalone / daily sweep: `hj-team meta-sweep --cwd <repo>` (or `--all` for cross-repo), `hj-team meta-ledger list --cwd <repo> --limit 10`, plus timed runs of key build/test/lint checks.
   - Check recent `revert` rows so reverted ideas are not retried blindly, and resolve any `pending` entry whose after-metrics are now measurable.
   - *Done when*: you have a concrete baseline metric (seconds, rework/re-touch %, chatter %, or repeated defect) naming the #1 bottleneck.

2. **Gate & log intent.**
   - Pick one high-leverage bottleneck backed by real data (slow check/build/test, repeated verifier FAIL cause, post-settle file re-touch, chatter/collision, duplicated helper causing drift).
   - If metrics are healthy (`eventWeightedScore >= 85` and no measurable slow path or repeated defect), stop cleanly and stand by for the next `[wave-tick]` or directive—never manufacture busywork.
   - If the fix needs user authority, external side effects, or irreversible changes, queue a card via `team_human` (`whilePending: "hold"`) and pivot to an independent bottleneck.
   - Before editing, log `hj-team meta-ledger add "<rootCause>" --target "<paths>" --before "<baseline>" --verdict pending` so a `refresh`/`fallback` can resume cleanly.

3. **Fix hands-on & lock out the slow path.**
   - Work in your isolated worktree (`worktree: true`); never touch unrelated dirty work.
   - Keep changes DRY (one authoritative owner/helper) and fix minor reversible errors forward rather than reverting whole units.
   - Make the slow path unreachable again: encode the invariant in a check, lint, script, type, test, or run `fact`/`waive`—not only prose.
   - *Done when*: the targeted check/workload passes cleanly.

4. **Verify delta & record.**
   - Re-measure the **exact same workload** before vs after (do not judge `keep`/`revert` from sliding-window sweep noise alone).
   - Resolve the ledger entry with both measurements: `hj-team meta-ledger resolve <SIM-id> --verdict keep|revert --after "<measured>" --edit "<summary>"`. Revert and log `revert` if the workload did not improve.
   - Inside a run: post routine 1-line progress via `hj-team report "<before -> after + guardrail>" --run <runId>`. For tracked PO slices (`[parent/handoff S<n>]`), close via `hj-team ready S<n> "<before -> after & verification>" --no-preview [--verifiers <role>] --run <runId>` (prefer cross-model `strict-reviewer` when live).
   - Standalone / daily sweep: run `hj-team meta-sweep --cwd <repo> --save` (or `--all --save` for cross-repo) once after landing verified wins to update that scope's delta baseline.

## Wave / Meta Check (on `[wave-tick]` or PO request)

Send one concise meta report to PO via `hj-team send parent "<summary>" --kind result --run <runId>`:
- **Landed**: bottlenecks removed with measured before → after deltas.
- **Current #1**: single biggest remaining drag (including post-settle re-touch churn, not only R1 yield).
- **Meta**: right work? scale writers up/down? refresh heavy-context roles (`context% >= 70%`)? shift approach?
