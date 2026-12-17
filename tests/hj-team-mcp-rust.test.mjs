import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { MCP_TOOLS, toolResult } from '../skills/hj-team/scripts/hj-team-mcp.mjs';
import { createFrameDecoder, encodeBinaryFrame } from '../skills/hj-team/scripts/broker.mjs';

const ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const FAST_RS = join(ROOT, 'skills/hj-team/scripts/hj-team-fast.rs');
const DAEMON_RS = join(ROOT, 'skills/hj-team/scripts/hj-teamd.rs');
const TOOLS_JSON = join(ROOT, 'skills/hj-team/scripts/hj_team_mcp_tools.json');
const HJ_TEAM_MJS = join(ROOT, 'skills/hj-team/scripts/hj-team.mjs');

// [tool data, structuredContent]: MCP clients reject a result whose structuredContent is not an object.
const RESULT_SHAPES = [
  [{ runId: 'abc123', items: [] }, { runId: 'abc123', items: [] }],
  [{}, {}],
  [[{ runId: 'abc123' }], { items: [{ runId: 'abc123' }] }],
  [[], { items: [] }],
  ['{"not":"an object"}', { value: '{"not":"an object"}' }],
  [42, { value: 42 }],
  [false, { value: false }],
  [null, { value: null }],
  [undefined, { value: null }],
];

function startMockBroker(socketPath, handler) {
  return new Promise((resolvePromise, rejectPromise) => {
    const server = createServer(socket => {
      const dec = createFrameDecoder(async msg => {
        try {
          const out = await handler(msg, socket);
          if (out === null) {
            socket.destroy();
            return;
          }
          socket.write(encodeBinaryFrame(out));
        } catch (err) {
          socket.write(encodeBinaryFrame({ id: msg.id ?? 1, ok: false, error: err.message }));
        }
      });
      socket.on('data', chunk => {
        try { dec.push(chunk); } catch { socket.destroy(); }
      });
    });
    server.once('error', rejectPromise);
    server.listen(socketPath, () => resolvePromise(server));
  });
}

function spawnMcpClient(binPath, env = {}) {
  const child = spawn(binPath, ['mcp'], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, HC_TERMINAL_ID: '', HJ_TEAM_FALLBACK_SCRIPT: HJ_TEAM_MJS, ...env },
  });
  let buf = '';
  const waiters = [];
  const messages = [];
  let stderr = '';
  child.stderr.on('data', d => { stderr += d.toString('utf8'); });
  child.stdout.on('data', d => {
    buf += d.toString('utf8');
    while (true) {
      if (buf.startsWith('Content-Length:')) {
        const sep = buf.indexOf('\r\n\r\n');
        if (sep === -1) break;
        const m = /Content-Length:\s*(\d+)/i.exec(buf.slice(0, sep));
        const len = Number(m[1]);
        const bodyBuf = Buffer.from(buf.slice(sep + 4), 'utf8');
        if (bodyBuf.length < len) break;
        const body = bodyBuf.subarray(0, len).toString('utf8');
        buf = bodyBuf.subarray(len).toString('utf8');
        const msg = JSON.parse(body);
        if (waiters.length) waiters.shift()(msg);
        else messages.push(msg);
        continue;
      }
      const nl = buf.indexOf('\n');
      if (nl === -1) break;
      const line = buf.slice(0, nl).trim();
      buf = buf.slice(nl + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      if (waiters.length) waiters.shift()(msg);
      else messages.push(msg);
    }
  });
  return {
    child,
    getStderr: () => stderr,
    send(obj, { contentLength = false } = {}) {
      const payload = JSON.stringify(obj);
      if (contentLength) {
        child.stdin.write(`Content-Length: ${Buffer.byteLength(payload, 'utf8')}\r\n\r\n${payload}`);
      } else {
        child.stdin.write(`${payload}\n`);
      }
    },
    next(timeoutMs = 5000) {
      if (messages.length) return Promise.resolve(messages.shift());
      return new Promise((res, rej) => {
        const t = setTimeout(() => rej(new Error(`Timed out waiting for MCP message. stderr=${stderr}`)), timeoutMs);
        waiters.push(msg => { clearTimeout(t); res(msg); });
      });
    },
    async close() {
      child.stdin.end();
      await new Promise(res => child.once('exit', res));
    },
  };
}

describe('hj-team native Rust MCP stdio server', () => {
  let tmp;
  let binPath;

  it('rechecks worker identity on each report without trusting broker labels', async () => {
    const runId = 'abc123';
    const home = mkdtempSync(join(tmp, 'worker-'));
    const dir = join(home, '.local/state/hj-team/runs', runId);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'meta.json'), JSON.stringify({ runId, parent: 'tpo' }));
    const setRole = role => {
      const terminals = [{ address: 't_worker', state: 'live', labels: { 'hc.team.run': runId, 'hc.team.role': role } }];
      writeFileSync(join(home, 'hc'), `#!/bin/sh\necho '${JSON.stringify({ id: 1, result: { terminals } })}'\n`, { mode: 0o755 });
    };
    setRole('dev');
    const sock = join(tmp, 'worker.sock');
    const writes = [];
    const server = await startMockBroker(sock, msg => {
      if (msg.op === 'board.report') writes.push(msg.params);
      return { id: msg.id, ok: true, data: { source: 'hc-events-ram', terminals: [] } };
    });
    const c = spawnMcpClient(binPath, {
      HOME: home, HC_TERMINAL_ID: 't_worker', HJ_TEAM_BROKER_SOCKET: sock, PATH: home + ':' + process.env.PATH,
    });
    async function report(id, from) {
      c.send({ jsonrpc: '2.0', id, method: 'tools/call', params: { name: 'team_report', arguments: { runId, from, summary: 'test' } } });
      return (await c.next()).result;
    }
    try {
      assert.equal((await report(1, 'parent')).isError, true);
      assert.equal((await report(2, 'dev')).structuredContent.from, 'dev');
      setRole('qa');
      assert.equal((await report(3, 'dev')).isError, true);
      assert.deepEqual(writes, []);
      assert.equal(readFileSync(join(dir, 'events.jsonl'), 'utf8').trim().split('\n').length, 1);
    } finally {
      await c.close();
      server.close();
    }
  });

  before(() => {
    tmp = mkdtempSync(join(tmpdir(), 'hj-team-mcp-rust-'));
    binPath = join(tmp, 'hj-team-test');
    execFileSync('rustc', ['--edition', '2021', '-O', FAST_RS, '-o', binPath], {
      cwd: ROOT,
      env: {
        ...process.env,
        HJ_TEAM_BUILD_FALLBACK_SCRIPT: HJ_TEAM_MJS,
        HJ_TEAM_BUILD_NODE_BIN: process.execPath,
      },
      stdio: 'pipe',
    });
  });

  after(() => {
    if (tmp) rmSync(tmp, { recursive: true, force: true });
  });

  it('keeps embedded hj_team_mcp_tools.json strictly identical to MCP_TOOLS', () => {
    const embedded = JSON.parse(readFileSync(TOOLS_JSON, 'utf8'));
    assert.deepStrictEqual(embedded, MCP_TOOLS);
  });

  it('handles initialize, ping, notifications, and tools/list with 0 Node spawns (NDJSON & Content-Length)', async () => {
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HJ_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
    });
    try {
      c.send({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-03-26' } });
      const init = await c.next();
      assert.equal(init.id, 1);
      assert.equal(init.result.protocolVersion, '2025-03-26');

      // Claude Code negotiates the revision that defines `structuredContent`.
      c.send({ jsonrpc: '2.0', id: 'init-claude', method: 'initialize', params: { protocolVersion: '2025-11-25' } });
      const initClaude = await c.next();
      assert.equal(initClaude.id, 'init-claude');
      assert.equal(initClaude.result.protocolVersion, '2025-11-25');
      assert.equal(init.result.serverInfo.name, 'hj-team');

      // Unsupported future version negotiates back to default 2025-03-26.
      c.send({ jsonrpc: '2.0', id: 'init-2', method: 'initialize', params: { protocolVersion: '9999-01-01' } });
      const init2 = await c.next();
      assert.equal(init2.id, 'init-2');
      assert.equal(init2.result.protocolVersion, '2025-03-26');

      c.send({ jsonrpc: '2.0', method: 'notifications/initialized' });
      c.send({ jsonrpc: '2.0', id: 2, method: 'ping' });
      const pong = await c.next();
      assert.equal(pong.id, 2);
      assert.deepStrictEqual(pong.result, {});

      c.send({ jsonrpc: '2.0', id: 3, method: 'tools/list' });
      const list = await c.next();
      assert.equal(list.id, 3);
      assert.deepStrictEqual(list.result.tools, MCP_TOOLS);

      // Content-Length framing mode switch.
      c.send({ jsonrpc: '2.0', id: 4, method: 'ping' }, { contentLength: true });
      const pongCL = await c.next();
      assert.equal(pongCL.id, 4);
      assert.deepStrictEqual(pongCL.result, {});
    } finally {
      await c.close();
    }
  });

  it('loads the inbox projection directly on warm reads, without bypassing invalidation or CLI filters', () => {
    const home = mkdtempSync(join(tmp, 'cards-'));
    const env = { HOME: home, PATH: tmp, HJ_TEAM_NODE_BIN: process.execPath, HJ_TEAM_NO_LOGIN_SHELL: '1' };
    const args = ['human', 'list', '--cards', '--state', 'all', '--json'];
    const cli = (...argv) => execFileSync(process.execPath, [HJ_TEAM_MJS, ...argv], { env, encoding: 'utf8' });
    const list = (argv = args, options = env) => execFileSync(binPath, argv, { env: options, encoding: 'utf8' });
    assert.equal(list(), cli(...args));
    cli('human', 'add', '선택?', '--standalone', '--reason', 'scope', '--json');
    const expected = cli(...args);
    assert.equal(JSON.parse(expected).cards.length, 1);
    const preflight = join(home, 'check-imports.mjs');
    writeFileSync(preflight, `import { registerHooks } from 'node:module';
      registerHooks({ resolve(specifier, context, next) {
        if (/(?:hj-team|runtime|lifecycle)\\.mjs$/.test(specifier)) throw Error('unexpected CLI import: ' + specifier);
        return next(specifier, context);
      }});`);
    assert.equal(list(args, { ...env, NODE_OPTIONS: `--import=${JSON.stringify(preflight)}` }), expected);
    const active = args.map(arg => arg === 'all' ? 'active' : arg);
    assert.equal(list(active, { ...env, NODE_OPTIONS: `--import=${JSON.stringify(preflight)}` }), expected);
    writeFileSync(join(home, '.local/state/hj-team/inbox/index.json'), '{');
    assert.equal(list(), expected);
    const filtered = [...args, '--run', 'abc123'];
    assert.equal(list(filtered), cli(...filtered));
    assert.deepEqual(JSON.parse(list(filtered)).cards, []);
    cli('human', 'resolve', 'H1', '--dismiss', '--run', 'inbox', '--json');
    assert.deepEqual(JSON.parse(list(active, { ...env, NODE_OPTIONS: `--import=${JSON.stringify(preflight)}` })).cards, []);
    assert.equal(JSON.parse(list()).cards[0].state, 'dismissed');
  });

  it('routes team_human through the real Node fallback and retains caller identity across one-shot processes', async () => {
    const env = {
      HOME: tmp, HJ_TEAM_NO_BROKER: '1', HC_TERMINAL_ID: '', HJ_TEAM_NODE_BIN: process.execPath,
      PI_SESSION_ID: '', CLAUDE_SESSION_ID: '', CODEX_THREAD_ID: '', PATH: tmp, HJ_TEAM_NO_LOGIN_SHELL: '1',
    };
    const c = spawnMcpClient(binPath, env);
    const other = spawnMcpClient(binPath, env);
    const call = async (client, args) => {
      client.send({ jsonrpc: '2.0', id: 42, method: 'tools/call', params: { name: 'team_human', arguments: args } });
      return (await client.next()).result;
    };
    try {
      const ask = { action: 'ask', question: '어떤 말투?', reason: 'preference' };
      const first = await call(c, ask);
      assert.equal(first.isError, false, JSON.stringify(first));
      const id = first.structuredContent.id;
      assert.equal(id, 'inbox.H1');
      assert.equal((await call(c, ask)).structuredContent.merged, true);
      assert.deepEqual((await call(other, { action: 'list' })).structuredContent.items, []);
      assert.equal((await call(other, { action: 'withdraw', id, note: 'wrong session' })).isError, true);
      assert.equal((await call(c, { action: 'get', id })).structuredContent.state, 'open');
      execFileSync(process.execPath, [HJ_TEAM_MJS, 'human', 'resolve', 'H1', '해요체', '--run', 'inbox'], { env });
      const answer = (await call(c, { action: 'get', id })).structuredContent;
      assert.equal(answer.state, 'done');
      assert.equal(answer.answer.text, '해요체');
      assert.equal(answer.answer.delivery.comment.resolved, true);
      const applied = { action: 'applied', id: answer.answer.delivery_id };
      assert.equal((await call(other, applied)).isError, true);
      assert.equal((await call(c, applied)).structuredContent.answer.delivery.applied, true);
      const second = (await call(c, { ...ask, question: 'Another question?' })).structuredContent;
      assert.equal((await call(c, { action: 'withdraw', id: second.id, note: 'obsolete' })).structuredContent.state, 'dismissed');
    } finally {
      await Promise.all([c.close(), other.close()]);
    }
  });

  it('serves broker-native tools directly over UDS without spawning Node', async () => {
    const sock = join(tmp, 'broker-ok.sock');
    const seen = [];
    const server = await startMockBroker(sock, msg => {
      seen.push(msg);
      if (msg.op === 'board.get') return { id: msg.id, ok: true, data: { runId: msg.params.runId, openSliceCount: 1, slices: [] } };
      if (msg.op === 'board.report') return { id: msg.id, ok: true, data: { recorded: true, interrupts: 0, requestId: msg.params.requestId } };
      if (msg.op === 'work.list') return { id: msg.id, ok: true, data: { runId: msg.params.runId, items: [{ sliceId: 'S1', status: 'pending' }] } };
      if (msg.op === 'lease.list') return { id: msg.id, ok: true, data: { runId: msg.params.runId, items: [] } };
      return { id: msg.id, ok: false, error: `unexpected ${msg.op}` };
    });

    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HJ_TEAM_BROKER_SOCKET: sock,
    });
    try {
      c.send({ jsonrpc: '2.0', id: 10, method: 'tools/call', params: { name: 'team_board', arguments: { runId: 'abc123' } } });
      const b = await c.next();
      assert.equal(b.result.isError, false);
      assert.equal(b.result.structuredContent.runId, 'abc123');

      c.send({ jsonrpc: '2.0', id: 11, method: 'tools/call', params: { name: 'team_report', arguments: { runId: 'abc123', from: 'dev', summary: 'hi' } } });
      const r = await c.next();
      assert.equal(r.result.isError, false);
      assert.equal(r.result.structuredContent.recorded, true);
      assert.ok(r.result.structuredContent.requestId.startsWith('mcp-'));

      c.send({ jsonrpc: '2.0', id: 12, method: 'tools/call', params: { name: 'team_work_queue', arguments: { action: 'list', runId: 'abc123' } } });
      const w = await c.next();
      assert.equal(w.result.isError, false);
      assert.equal(w.result.structuredContent.items[0].sliceId, 'S1');

      c.send({ jsonrpc: '2.0', id: 13, method: 'tools/call', params: { name: 'team_lease', arguments: { action: 'list', runId: 'abc123' } } });
      const l = await c.next();
      assert.equal(l.result.isError, false);
      assert.deepStrictEqual(l.result.structuredContent, { runId: 'abc123', items: [] });

      assert.deepStrictEqual(seen.map(m => m.op), ['board.get', 'board.report', 'work.list', 'lease.list']);
    } finally {
      await c.close();
      await new Promise(res => server.close(res));
    }
  });

  it('never retries mutating broker calls via CLI on post-send disconnect (prevents duplicates)', async () => {
    const sock = join(tmp, 'broker-drop.sock');
    const marker = join(tmp, 'cli-should-not-run.txt');
    const fakeNode = join(tmp, 'fake-node.sh');
    writeFileSync(fakeNode, `#!/bin/sh\necho ran > "${marker}"\nexit 0\n`, { mode: 0o755 });

    const server = await startMockBroker(sock, () => null); // Drop connection after receiving frame!
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: fakeNode,
      HJ_TEAM_BROKER_SOCKET: sock,
    });
    try {
      c.send({
        jsonrpc: '2.0',
        id: 20,
        method: 'tools/call',
        params: { name: 'team_report', arguments: { runId: 'abc123', from: 'dev', summary: 'once only' } },
      });
      const resp = await c.next();
      assert.equal(resp.result.isError, true);
      assert.match(resp.result.content[0].text, /Broker error after send on board\.report/);
      assert.throws(() => readFileSync(marker));
    } finally {
      await c.close();
      await new Promise(res => server.close(res));
    }
  });

  it('delegates a tool name unknown to Rust to the Node --call-once handler', async () => {
    writeFileSync(join(tmp, 'hj-team-mcp.mjs'), `
import { readFileSync } from 'node:fs';
const request = JSON.parse(readFileSync(0, 'utf8'));
process.stdout.write(JSON.stringify({ ok: true, data: { flags: process.argv.slice(2), request } }));
`);
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_FALLBACK_SCRIPT: join(tmp, 'hj-team.mjs'),
      HJ_TEAM_NODE_BIN: process.execPath,
      HJ_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
    });
    try {
      const params = { name: 'team_future_tool', arguments: { value: 'forwarded' } };
      c.send({ jsonrpc: '2.0', id: 24, method: 'tools/call', params });
      const resp = await c.next();
      assert.equal(resp.id, 24);
      assert.equal(resp.result.isError, false);
      assert.deepStrictEqual(resp.result.structuredContent, { flags: ['--call-once'], request: params });
    } finally {
      await c.close();
    }
  });

  it('always returns structuredContent as an object equal to the text content', async () => {
    const dir = mkdtempSync(join(tmp, 'shapes-'));
    writeFileSync(join(dir, 'hj-team-mcp.mjs'), `
import { readFileSync } from 'node:fs';
const { arguments: args } = JSON.parse(readFileSync(0, 'utf8'));
process.stdout.write(JSON.stringify('data' in args ? { ok: true, data: args.data } : { ok: true }));
`);
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_FALLBACK_SCRIPT: join(dir, 'hj-team.mjs'),
      HJ_TEAM_NODE_BIN: process.execPath,
      HJ_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
    });
    try {
      for (const [data, expected] of RESULT_SHAPES) {
        c.send({ jsonrpc: '2.0', id: 40, method: 'tools/call', params: { name: 'team_status', arguments: data === undefined ? {} : { data } } });
        const { result } = await c.next();
        assert.equal(result.isError, false);
        assert.deepStrictEqual(result.structuredContent, expected);
        assert.deepStrictEqual(JSON.parse(result.content[0].text), expected);
        assert.deepStrictEqual(toolResult(data), result, 'Node and Rust builders agree');
      }
    } finally {
      await c.close();
    }
  });

  it('returns the unknown-tool error from the real Node handler', async () => {
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: process.execPath,
      HJ_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
    });
    try {
      c.send({ jsonrpc: '2.0', id: 25, method: 'tools/call', params: { name: 'team_does_not_exist' } });
      const resp = await c.next();
      assert.equal(resp.id, 25);
      assert.equal(resp.result.isError, true);
      assert.deepStrictEqual(JSON.parse(resp.result.content[0].text), {
        error: 'Unknown tool: team_does_not_exist',
      });
    } finally {
      await c.close();
    }
  });

  it('falls back to one-shot Node CLI on stale board and preserves caller env & concurrency', async () => {
    const sock = join(tmp, 'broker-stale.sock');
    const server = await startMockBroker(sock, msg => ({ id: msg.id, ok: true, data: { stale: true } }));

    // Stub node script that simulates a 250ms --call-once tool and echoes HC_TERMINAL_ID.
    const fakeNode = join(tmp, 'fake-node-slow.sh');
    writeFileSync(fakeNode, `#!/bin/sh
cat >/dev/null
sleep 0.25
printf '{"ok":true,"data":{"fromFallback":true,"term":"%s"}}\\n' "$HC_TERMINAL_ID"
`, { mode: 0o755 });

    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: fakeNode,
      HJ_TEAM_BROKER_SOCKET: sock,
      HC_TERMINAL_ID: 't-worker-99',
    });
    try {
      // Trigger stale fallback (slow 250ms worker thread) AND immediately send ping.
      c.send({ jsonrpc: '2.0', id: 30, method: 'tools/call', params: { name: 'team_board', arguments: { runId: 'abc123' } } });
      c.send({ jsonrpc: '2.0', id: 31, method: 'ping' });

      const first = await c.next();
      const second = await c.next();
      // Ping MUST overtake the 250ms slow CLI call!
      assert.equal(first.id, 31);
      assert.equal(second.id, 30);
      assert.equal(second.result.isError, false);
      assert.equal(second.result.structuredContent.fromFallback, true);
      assert.equal(second.result.structuredContent.term, 't-worker-99');
    } finally {
      await c.close();
      await new Promise(res => server.close(res));
    }
  });

  it('supports JSON-RPC 2.0 batch arrays (including notifications and empty batch)', async () => {
    const c = spawnMcpClient(binPath, {
      HJ_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HJ_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
    });
    try {
      c.send([]);
      const emptyErr = await c.next();
      assert.equal(emptyErr.error.code, -32600);

      c.send([
        { jsonrpc: '2.0', method: 'notifications/initialized' },
        { jsonrpc: '2.0', id: 'b1', method: 'ping' },
        { jsonrpc: '2.0', id: 'b2', method: 'tools/list' },
      ]);
      const batch = await c.next();
      assert.ok(Array.isArray(batch));
      assert.equal(batch.length, 2);
      assert.equal(batch[0].id, 'b1');
      assert.deepStrictEqual(batch[0].result, {});
      assert.equal(batch[1].id, 'b2');
      assert.equal(batch[1].result.tools.length, MCP_TOOLS.length);

      // Mixed batch with invalid element returns -32600 alongside valid response.
      c.send([
        123,
        { jsonrpc: '2.0', id: 'b3', method: 'ping' },
      ]);
      const mixed = await c.next();
      assert.ok(Array.isArray(mixed));
      assert.equal(mixed.length, 2);
      assert.equal(mixed[0].error.code, -32600);
      assert.equal(mixed[1].id, 'b3');
      assert.deepStrictEqual(mixed[1].result, {});
    } finally {
      await c.close();
    }
  });

  it('enforces kernel LOCAL_PEERPID worker identity in hj-teamd with 0 Node spawns (blocks unset/spoofed HC_TERMINAL_ID)', async () => {
    const daemonBin = join(tmp, 'hj-teamd-test');
    execFileSync('rustc', ['--edition', '2021', '-O', '-lsqlite3', DAEMON_RS, '-o', daemonBin], {
      cwd: ROOT,
      stdio: 'pipe',
    });
    const runId = 'kpid01';
    const home = mkdtempSync(join(tmp, 'kpid-'));
    const runsRoot = join(home, '.local/state/hj-team/runs');
    const dir = join(runsRoot, runId);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'meta.json'), JSON.stringify({ runId, parent: 't_po' }));
    const sock = join(home, 'broker.sock');
    const db = join(home, 'broker.db');
    const evLog = join(home, 'hc-events.log');
    writeFileSync(evLog, '');
    const fakeHc = join(home, 'hc');
    const initTerms = [
      { address: 't_worker', state: 'live', pid: process.pid, labels: { 'hc.team.run': runId, 'hc.team.role': 'dev' } },
      { address: 't_po', state: 'live', pid: 999998, labels: {} },
    ];
    writeFileSync(fakeHc, `#!/usr/bin/env node
const fs = require('node:fs');
if (process.argv[2] === 'events') {
  process.stdout.write(${JSON.stringify(JSON.stringify({ terminals: initTerms }) + '\n')});
  let off = 0;
  setInterval(() => {
    try {
      const st = fs.statSync(${JSON.stringify(evLog)});
      if (st.size > off) {
        const fd = fs.openSync(${JSON.stringify(evLog)}, 'r');
        const b = Buffer.alloc(st.size - off);
        fs.readSync(fd, b, 0, b.length, off);
        fs.closeSync(fd);
        off = st.size;
        process.stdout.write(b);
      }
    } catch {}
  }, 5);
}
`, { mode: 0o755 });

    const daemon = spawn(daemonBin, ['--socket', sock, '--db', db, '--runs-dir', runsRoot, '--hc-bin', fakeHc, '--no-auto-flush'], {
      env: { ...process.env, HOME: home },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    try {
      // Wait deterministically until broker.sock is live AND initial hc snapshot is mirrored in RAM.
      for (let i = 0; i < 120; i++) {
        try {
          const st = JSON.parse(execFileSync(binPath, ['broker-stats', '--json'], {
            env: { ...process.env, HOME: home, HJ_TEAM_BROKER_SOCKET: sock },
            encoding: 'utf8',
            stdio: 'pipe',
          }));
          if (st.hcState === 'connected' && st.terminalsCount >= 2) break;
        } catch {}
        await new Promise(r => setTimeout(r, 25));
      }

      const baseEnv = {
        HOME: home,
        HJ_TEAM_BROKER_SOCKET: sock,
        HJ_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      };
      const c = spawnMcpClient(binPath, { ...baseEnv, HC_TERMINAL_ID: 't_worker' });
      const call = async (client, id, args) => {
        client.send({ jsonrpc: '2.0', id, method: 'tools/call', params: { name: 'team_report', arguments: args } });
        return (await client.next()).result;
      };
      try {
        // 1. Valid worker report + structured kind/tags with 0 Node spawns
        const ok = await call(c, 1, { runId, from: 'dev', summary: 'fast ok', kind: 'user-reject', tags: ['visual-escape'] });
        assert.equal(ok.isError, false, JSON.stringify(ok));
        assert.equal(ok.structuredContent.authVerified, true);
        assert.equal(ok.structuredContent.kind, 'user-reject');
        assert.deepStrictEqual(ok.structuredContent.tags, ['visual-escape']);
        // 2. Worker cannot impersonate parent
        assert.equal((await call(c, 2, { runId, from: 'parent', summary: 'no' })).isError, true);
        // 3. Unset HC_TERMINAL_ID still caught by kernel LOCAL_PEERPID ancestry
        const cUnset = spawnMcpClient(binPath, { ...baseEnv, HC_TERMINAL_ID: '' });
        try {
          assert.equal((await call(cUnset, 3, { runId, from: 'parent', summary: 'bypass' })).isError, true);
        } finally { await cUnset.close(); }
        // 4. Spoofed HC_TERMINAL_ID=t_po rejected with terminal mismatch
        const cSpoof = spawnMcpClient(binPath, { ...baseEnv, HC_TERMINAL_ID: 't_po' });
        try {
          const spoofRes = await call(cSpoof, 4, { runId, from: 'parent', summary: 'spoof' });
          assert.equal(spoofRes.isError, true);
          assert.match(spoofRes.content[0].text, /Terminal identity mismatch/);
        } finally { await cSpoof.close(); }
        // 5. Live hc label change immediately enforces new role
        writeFileSync(evLog, JSON.stringify({
          method: 'event',
          params: { terminal: 't_worker', type: 'labels', data: { labels: { 'hc.team.run': runId, 'hc.team.role': 'qa' } } },
        }) + '\n', { flag: 'a' });
        await new Promise(r => setTimeout(r, 40));
        assert.equal((await call(c, 5, { runId, from: 'dev', summary: 'stale role' })).isError, true);
        assert.equal((await call(c, 6, { runId, from: 'qa', summary: 'new role ok' })).isError, false);
        // 6. Staging terminal (run label without role) blocked
        writeFileSync(evLog, JSON.stringify({
          method: 'event',
          params: { terminal: 't_worker', type: 'labels', data: { labels: { 'hc.team.run': runId } } },
        }) + '\n', { flag: 'a' });
        await new Promise(r => setTimeout(r, 40));
        assert.equal((await call(c, 7, { runId, from: 'qa', summary: 'staging' })).isError, true);
      } finally {
        await c.close();
      }
      const events = readFileSync(join(dir, 'events.jsonl'), 'utf8').trim().split('\n').map(JSON.parse);
      assert.equal(events.length, 2);
      assert.equal(events[0].kind, 'user-reject');
      assert.equal(events[1].from, 'qa');
    } finally {
      daemon.kill('SIGTERM');
      await new Promise(r => setTimeout(r, 80));
    }
  });
});
