import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { exportRunOtlpJson, GENAI_SEMCONV_VERSION, SEMCONV_MAP } from '../skills/hj-team/scripts/lib/otel-export.mjs';

test('exportRunOtlpJson emits valid OTLP/JSON GenAI spans and evaluation events without writing state', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'hj-otel-'));
  try {
    writeFileSync(join(dir, 'meta.json'), JSON.stringify({
      runId: 'ot1234',
      presetId: 'web-feature-squad',
      createdAt: '2026-12-24T01:00:00.000Z',
    }));
    writeFileSync(join(dir, 'telemetry.jsonl'), JSON.stringify({
      kind: 'launch',
      ts: '2026-12-24T01:00:01.000Z',
      runId: 'ot1234',
      role: 'dev-1',
      harness: 'claude',
      model: 'claude-opus-5-6',
    }) + '\n');
    const evs = [
      { ts: '2026-12-24T01:00:02.000Z', from: 'parent', to: 'dev-1', kind: 'handoff', slice: 'S1', round: 1, summary: 'build feature' },
      { ts: '2026-12-24T01:02:00.000Z', from: 'dev-1', to: 'board', kind: 'ready', slice: 'S1', round: 1, summary: 'done' },
      { ts: '2026-12-24T01:03:00.000Z', from: 'reviewer', to: 'dev-1', kind: 'result', slice: 'S1', round: 1, verdict: 'fail', summary: 'edge case' },
      { ts: '2026-12-24T01:04:00.000Z', from: 'reviewer', to: 'dev-1', kind: 'result', slice: 'S1', round: 2, verdict: 'pass', settled: true, summary: 'looks good' },
    ];
    writeFileSync(join(dir, 'events.jsonl'), evs.map(e => JSON.stringify(e)).join('\n') + '\n');

    const beforeFiles = readdirSync(dir).sort().map(f => [f, statSync(join(dir, f)).size]);
    const otlp = await exportRunOtlpJson(dir, { runId: 'ot1234', includeUsage: false });
    const afterFiles = readdirSync(dir).sort().map(f => [f, statSync(join(dir, f)).size]);
    assert.deepStrictEqual(afterFiles, beforeFiles, 'export must not write any files into runDir');

    assert.equal(otlp.resourceSpans.length, 1);
    const spans = otlp.resourceSpans[0].scopeSpans[0].spans;
    assert.equal(spans.length, 3); // root + S1:r1 + S1:r2
    const root = spans[0];
    assert.match(root.traceId, /^[0-9a-f]{32}$/);
    assert.match(root.spanId, /^[0-9a-f]{16}$/);
    const r1 = spans.find(s => s.name.includes('S1 r1'));
    assert.ok(r1);
    assert.equal(r1.parentSpanId, root.spanId);
    const attrMap = Object.fromEntries(r1.attributes.map(a => [a.key, a.value.stringValue ?? a.value.intValue]));
    assert.equal(attrMap[SEMCONV_MAP.operationName], 'invoke_agent');
    assert.equal(attrMap[SEMCONV_MAP.agentName], 'dev-1');
    assert.equal(attrMap[SEMCONV_MAP.requestModel], 'claude-opus-5-6');
    assert.equal(attrMap[SEMCONV_MAP.providerName], 'anthropic');
    assert.equal(r1.events.length, 1);
    assert.equal(r1.events[0].name, SEMCONV_MAP.evalEventName);
    const evMap = Object.fromEntries(r1.events[0].attributes.map(a => [a.key, a.value.stringValue]));
    assert.equal(evMap[SEMCONV_MAP.evalScoreLabel], 'fail');
    assert.equal(otlp.resourceSpans[0].scopeSpans[0].scope.version, GENAI_SEMCONV_VERSION);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
