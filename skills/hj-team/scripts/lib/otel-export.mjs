/**
 * Pure one-shot projection from an hj-team run directory to OTLP/JSON with
 * OpenTelemetry GenAI Semantic Conventions (pinned to v1.42.0-dev).
 *
 * Strictly read-only: never modifies events.jsonl, state.json, or any state file.
 * Single file to update when upstream GenAI semconv stabilizes.
 */
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { collectRunTelemetry } from './telemetry.mjs';

export const GENAI_SEMCONV_VERSION = '1.42.0-dev';

export const SEMCONV_MAP = Object.freeze({
  operationName: 'gen_ai.operation.name',
  agentName: 'gen_ai.agent.name',
  requestModel: 'gen_ai.request.model',
  providerName: 'gen_ai.provider.name',
  inputTokens: 'gen_ai.usage.input_tokens',
  outputTokens: 'gen_ai.usage.output_tokens',
  evalEventName: 'gen_ai.evaluation.result',
  evalName: 'gen_ai.evaluation.name',
  evalScoreLabel: 'gen_ai.evaluation.score.label',
  evalExplanation: 'gen_ai.evaluation.explanation',
  // Non-standard / unstable extensions isolated under hj.* prefix
  cacheReadTokens: 'hj.cache_read_tokens',
  cacheWriteTokens: 'hj.cache_write_tokens',
  thinkingTokens: 'hj.thinking_tokens',
  runId: 'hj.run.id',
  presetId: 'hj.preset.id',
  sliceId: 'hj.slice.id',
  round: 'hj.slice.round',
  outcome: 'hj.slice.outcome',
  semconvVersion: 'hj.semconv.version',
});

function hexId(seed, bytes) {
  return createHash('sha256').update(seed).digest('hex').slice(0, bytes * 2);
}

function isoToUnixNano(iso, fallbackMs = 0) {
  const ms = typeof iso === 'string' ? Date.parse(iso) : NaN;
  const eff = Number.isFinite(ms) ? ms : fallbackMs;
  return String(BigInt(Math.max(0, Math.trunc(eff))) * 1_000_000n);
}

function attr(key, value) {
  if (value === null || value === undefined || value === '') return null;
  if (typeof value === 'boolean') return { key, value: { boolValue: value } };
  if (typeof value === 'number' && Number.isFinite(value)) {
    return Number.isInteger(value)
      ? { key, value: { intValue: String(value) } }
      : { key, value: { doubleValue: value } };
  }
  return { key, value: { stringValue: String(value) } };
}

function compactAttrs(list) {
  return list.filter(Boolean);
}

function inferProvider(harness, model) {
  const m = String(model ?? '').toLowerCase();
  const h = String(harness ?? '').toLowerCase();
  if (m.includes('claude') || m.includes('opus') || m.includes('sonnet') || m.includes('fable') || h === 'claude') return 'anthropic';
  if (m.includes('gpt') || m.includes('codex') || m.includes('o1') || m.includes('o3') || h === 'codex') return 'openai';
  if (m.includes('gemini') || h === 'agy') return 'google';
  return h || null;
}

export async function exportRunOtlpJson(runDir, {
  runId,
  home = homedir(),
  includeUsage = true,
} = {}) {
  const [metaRaw, eventsRaw, sidecarRaw] = await Promise.all([
    readFile(join(runDir, 'meta.json'), 'utf8').catch(() => null),
    readFile(join(runDir, 'events.jsonl'), 'utf8').catch(() => ''),
    readFile(join(runDir, 'telemetry.jsonl'), 'utf8').catch(() => ''),
  ]);
  const meta = metaRaw ? JSON.parse(metaRaw) : {};
  const effectiveRunId = runId || meta.runId || 'unknown';
  const events = eventsRaw
    .split('\n')
    .filter(Boolean)
    .flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const sidecar = sidecarRaw
    .split('\n')
    .filter(Boolean)
    .flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });

  // Latest known model/harness per role from telemetry sidecar + fallback/refresh events
  const roleModel = new Map();
  for (const s of sidecar) {
    if (s.kind === 'launch' && s.role) {
      roleModel.set(s.role, { harness: s.harness ?? null, model: s.model ?? null });
    }
  }
  for (const e of events) {
    if (e.role && (e.toModel || e.model)) {
      const prev = roleModel.get(e.role) ?? {};
      roleModel.set(e.role, {
        harness: e.harness ?? prev.harness ?? null,
        model: e.toModel ?? e.model ?? prev.model ?? null,
      });
    }
  }

  let usageByRole = new Map();
  if (includeUsage) {
    const tel = await collectRunTelemetry(runDir, { home, runId: effectiveRunId, events }).catch(() => null);
    for (const r of tel?.roles ?? []) {
      const prev = usageByRole.get(r.role) ?? { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, thinking: 0, harness: r.harness };
      prev.input += r.inputTokens ?? r.input ?? 0;
      prev.output += r.outputTokens ?? r.output ?? 0;
      prev.cacheRead += r.cacheReadTokens ?? r.cacheRead ?? 0;
      prev.cacheWrite += r.cacheWriteTokens ?? r.cacheWrite ?? 0;
      prev.thinking += r.thinkingTokens ?? r.thinking ?? 0;
      usageByRole.set(r.role, prev);
    }
  }

  const traceId = hexId(`hj-team:trace:${effectiveRunId}`, 16);
  const rootSpanId = hexId(`hj-team:root:${effectiveRunId}`, 8);

  const validTimes = events.map(e => Date.parse(e.ts)).filter(Number.isFinite);
  const runStartMs = Number.isFinite(Date.parse(meta.createdAt))
    ? Date.parse(meta.createdAt)
    : (validTimes.length ? validTimes[0] : 0);
  const runEndMs = validTimes.length ? Math.max(runStartMs, validTimes[validTimes.length - 1]) : runStartMs;

  // Group slice+round executions and attach verifier evaluations as span events
  const roundSpans = new Map();
  const rootEvents = [];

  for (const e of events) {
    const tsMs = Date.parse(e.ts);
    const slice = e.slice;
    const round = Number.isInteger(e.round) ? e.round : 1;
    if (slice) {
      const key = `${slice}:r${round}`;
      let rec = roundSpans.get(key);
      if (!rec) {
        rec = {
          slice,
          round,
          agent: null,
          startMs: Number.isFinite(tsMs) ? tsMs : runStartMs,
          endMs: Number.isFinite(tsMs) ? tsMs : runStartMs,
          outcome: null,
          evalEvents: [],
        };
        roundSpans.set(key, rec);
      }
      if (Number.isFinite(tsMs)) {
        rec.startMs = Math.min(rec.startMs, tsMs);
        rec.endMs = Math.max(rec.endMs, tsMs);
      }
      if (e.kind === 'handoff' && e.to && e.to !== 'parent' && e.to !== 'board') {
        rec.agent = rec.agent || e.to;
      } else if (e.kind === 'ready' && e.from) {
        rec.agent = rec.agent || e.from;
      }
      if (e.verdict === 'pass' || e.verdict === 'fail') {
        rec.evalEvents.push({
          timeUnixNano: isoToUnixNano(e.ts, rec.endMs),
          name: SEMCONV_MAP.evalEventName,
          attributes: compactAttrs([
            attr(SEMCONV_MAP.evalName, e.from || 'verifier'),
            attr(SEMCONV_MAP.evalScoreLabel, e.verdict),
            attr(SEMCONV_MAP.evalExplanation, String(e.summary ?? '').slice(0, 300)),
          ]),
        });
      } else if (e.kind === 'user-reject') {
        rec.evalEvents.push({
          timeUnixNano: isoToUnixNano(e.ts, rec.endMs),
          name: SEMCONV_MAP.evalEventName,
          attributes: compactAttrs([
            attr(SEMCONV_MAP.evalName, 'user-reject'),
            attr(SEMCONV_MAP.evalScoreLabel, 'fail'),
            attr(SEMCONV_MAP.evalExplanation, String(e.summary ?? '').slice(0, 300)),
          ]),
        });
      }
      if (e.settled === true) {
        rec.outcome = e.verdict || e.outcome || 'settled';
      }
    } else if (e.kind === 'user-reject') {
      rootEvents.push({
        timeUnixNano: isoToUnixNano(e.ts, runEndMs),
        name: SEMCONV_MAP.evalEventName,
        attributes: compactAttrs([
          attr(SEMCONV_MAP.evalName, 'user-reject'),
          attr(SEMCONV_MAP.evalScoreLabel, 'fail'),
          attr(SEMCONV_MAP.evalExplanation, String(e.summary ?? '').slice(0, 300)),
        ]),
      });
    }
  }

  const spans = [
    {
      traceId,
      spanId: rootSpanId,
      name: `hj-team.run ${effectiveRunId}`,
      kind: 1, // SPAN_KIND_INTERNAL
      startTimeUnixNano: isoToUnixNano(null, runStartMs),
      endTimeUnixNano: isoToUnixNano(null, runEndMs),
      attributes: compactAttrs([
        attr(SEMCONV_MAP.operationName, 'invoke_agent'),
        attr(SEMCONV_MAP.agentName, 'po'),
        attr(SEMCONV_MAP.runId, effectiveRunId),
        attr(SEMCONV_MAP.presetId, meta.presetId ?? null),
        attr(SEMCONV_MAP.semconvVersion, GENAI_SEMCONV_VERSION),
      ]),
      events: rootEvents,
      status: { code: 1 },
    },
  ];

  // Attach slice/round invoke_agent spans
  for (const [key, rec] of roundSpans) {
    const agent = rec.agent || 'worker';
    const rm = roleModel.get(agent) ?? {};
    const provider = inferProvider(rm.harness, rm.model);
    const hasFail = rec.evalEvents.some(ev =>
      ev.attributes.some(a => a.key === SEMCONV_MAP.evalScoreLabel && a.value?.stringValue === 'fail'));
    spans.push({
      traceId,
      spanId: hexId(`hj-team:span:${effectiveRunId}:${key}`, 8),
      parentSpanId: rootSpanId,
      name: `invoke_agent ${agent} (${rec.slice} r${rec.round})`,
      kind: 1,
      startTimeUnixNano: isoToUnixNano(null, rec.startMs),
      endTimeUnixNano: isoToUnixNano(null, rec.endMs),
      attributes: compactAttrs([
        attr(SEMCONV_MAP.operationName, 'invoke_agent'),
        attr(SEMCONV_MAP.agentName, agent),
        attr(SEMCONV_MAP.requestModel, rm.model ?? null),
        attr(SEMCONV_MAP.providerName, provider),
        attr(SEMCONV_MAP.sliceId, rec.slice),
        attr(SEMCONV_MAP.round, rec.round),
        attr(SEMCONV_MAP.outcome, rec.outcome),
      ]),
      events: rec.evalEvents,
      status: { code: hasFail ? 2 : 1 },
    });
  }

  // Emit per-role token usage summary spans when usage data was matched
  for (const [role, u] of usageByRole) {
    const rm = roleModel.get(role) ?? { harness: u.harness };
    spans.push({
      traceId,
      spanId: hexId(`hj-team:usage:${effectiveRunId}:${role}`, 8),
      parentSpanId: rootSpanId,
      name: `invoke_agent ${role} (usage)`,
      kind: 1,
      startTimeUnixNano: isoToUnixNano(null, runStartMs),
      endTimeUnixNano: isoToUnixNano(null, runEndMs),
      attributes: compactAttrs([
        attr(SEMCONV_MAP.operationName, 'invoke_agent'),
        attr(SEMCONV_MAP.agentName, role),
        attr(SEMCONV_MAP.requestModel, rm.model ?? null),
        attr(SEMCONV_MAP.providerName, inferProvider(rm.harness, rm.model)),
        attr(SEMCONV_MAP.inputTokens, u.input),
        attr(SEMCONV_MAP.outputTokens, u.output),
        attr(SEMCONV_MAP.cacheReadTokens, u.cacheRead),
        attr(SEMCONV_MAP.cacheWriteTokens, u.cacheWrite),
        attr(SEMCONV_MAP.thinkingTokens, u.thinking),
      ]),
      events: [],
      status: { code: 1 },
    });
  }

  return {
    resourceSpans: [
      {
        resource: {
          attributes: compactAttrs([
            attr('service.name', 'hj-team'),
            attr(SEMCONV_MAP.runId, effectiveRunId),
            attr(SEMCONV_MAP.semconvVersion, GENAI_SEMCONV_VERSION),
          ]),
        },
        scopeSpans: [
          {
            scope: { name: 'hj-team.otel-export', version: GENAI_SEMCONV_VERSION },
            spans,
          },
        ],
      },
    ],
  };
}
