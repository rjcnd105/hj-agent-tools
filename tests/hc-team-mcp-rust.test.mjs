import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { MCP_TOOLS, toolResult } from '../skills/hc-team/scripts/hc-team-mcp.mjs';
import { createFrameDecoder, encodeBinaryFrame } from '../skills/hc-team/scripts/broker.mjs';

const ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const FAST_RS = join(ROOT, 'skills/hc-team/scripts/hc-team-fast.rs');
const TOOLS_JSON = join(ROOT, 'skills/hc-team/scripts/hc_team_mcp_tools.json');
const HC_TEAM_MJS = join(ROOT, 'skills/hc-team/scripts/hc-team.mjs');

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
    env: { ...process.env, HC_TEAM_FALLBACK_SCRIPT: HC_TEAM_MJS, ...env },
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

describe('hc-team native Rust MCP stdio server', () => {
  let tmp;
  let binPath;

  before(() => {
    tmp = mkdtempSync(join(tmpdir(), 'hc-team-mcp-rust-'));
    binPath = join(tmp, 'hc-team-test');
    execFileSync('rustc', ['--edition', '2021', '-O', FAST_RS, '-o', binPath], {
      cwd: ROOT,
      env: {
        ...process.env,
        HC_TEAM_BUILD_FALLBACK_SCRIPT: HC_TEAM_MJS,
        HC_TEAM_BUILD_NODE_BIN: process.execPath,
      },
      stdio: 'pipe',
    });
  });

  after(() => {
    if (tmp) rmSync(tmp, { recursive: true, force: true });
  });

  it('keeps embedded hc_team_mcp_tools.json strictly identical to MCP_TOOLS', () => {
    const embedded = JSON.parse(readFileSync(TOOLS_JSON, 'utf8'));
    assert.deepStrictEqual(embedded, MCP_TOOLS);
  });

  it('handles initialize, ping, notifications, and tools/list with 0 Node spawns (NDJSON & Content-Length)', async () => {
    const c = spawnMcpClient(binPath, {
      HC_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HC_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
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
      assert.equal(init.result.serverInfo.name, 'hc-team');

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
    const env = { HOME: home, PATH: tmp, HC_TEAM_NODE_BIN: process.execPath, HC_TEAM_NO_LOGIN_SHELL: '1' };
    const args = ['human', 'list', '--cards', '--state', 'all', '--json'];
    const cli = (...argv) => execFileSync(process.execPath, [HC_TEAM_MJS, ...argv], { env, encoding: 'utf8' });
    const list = (argv = args, options = env) => execFileSync(binPath, argv, { env: options, encoding: 'utf8' });
    assert.equal(list(), cli(...args));
    cli('human', 'add', '선택?', '--standalone', '--reason', 'scope', '--json');
    const expected = cli(...args);
    assert.equal(JSON.parse(expected).cards.length, 1);
    const preflight = join(home, 'check-imports.mjs');
    writeFileSync(preflight, `import { registerHooks } from 'node:module';
      registerHooks({ resolve(specifier, context, next) {
        if (/(?:hc-team|runtime|lifecycle)\\.mjs$/.test(specifier)) throw Error('unexpected CLI import: ' + specifier);
        return next(specifier, context);
      }});`);
    assert.equal(list(args, { ...env, NODE_OPTIONS: `--import=${JSON.stringify(preflight)}` }), expected);
    const active = args.map(arg => arg === 'all' ? 'active' : arg);
    assert.equal(list(active, { ...env, NODE_OPTIONS: `--import=${JSON.stringify(preflight)}` }), expected);
    writeFileSync(join(home, '.local/state/hc-team/inbox/index.json'), '{');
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
      HOME: tmp, HC_TEAM_NO_BROKER: '1', HC_TERMINAL_ID: '', HC_TEAM_NODE_BIN: process.execPath,
      PI_SESSION_ID: '', CLAUDE_SESSION_ID: '', CODEX_THREAD_ID: '', PATH: tmp, HC_TEAM_NO_LOGIN_SHELL: '1',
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
      execFileSync(process.execPath, [HC_TEAM_MJS, 'human', 'resolve', 'H1', '해요체', '--run', 'inbox'], { env });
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
      HC_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HC_TEAM_BROKER_SOCKET: sock,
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
      HC_TEAM_NODE_BIN: fakeNode,
      HC_TEAM_BROKER_SOCKET: sock,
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
    writeFileSync(join(tmp, 'hc-team-mcp.mjs'), `
import { readFileSync } from 'node:fs';
const request = JSON.parse(readFileSync(0, 'utf8'));
process.stdout.write(JSON.stringify({ ok: true, data: { flags: process.argv.slice(2), request } }));
`);
    const c = spawnMcpClient(binPath, {
      HC_TEAM_FALLBACK_SCRIPT: join(tmp, 'hc-team.mjs'),
      HC_TEAM_NODE_BIN: process.execPath,
      HC_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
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
    writeFileSync(join(dir, 'hc-team-mcp.mjs'), `
import { readFileSync } from 'node:fs';
const { arguments: args } = JSON.parse(readFileSync(0, 'utf8'));
process.stdout.write(JSON.stringify('data' in args ? { ok: true, data: args.data } : { ok: true }));
`);
    const c = spawnMcpClient(binPath, {
      HC_TEAM_FALLBACK_SCRIPT: join(dir, 'hc-team.mjs'),
      HC_TEAM_NODE_BIN: process.execPath,
      HC_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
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
      HC_TEAM_NODE_BIN: process.execPath,
      HC_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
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
      HC_TEAM_NODE_BIN: fakeNode,
      HC_TEAM_BROKER_SOCKET: sock,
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
      HC_TEAM_NODE_BIN: '/nonexistent/node-must-not-run',
      HC_TEAM_BROKER_SOCKET: join(tmp, 'missing.sock'),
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
});
