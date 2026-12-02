#!/usr/bin/env node
// Ultra-low-latency local Broker Daemon for hc-team (`hc-teamd` / `hc-team broker`).
// Stack:
// - Transport: Unix Domain Socket (~/.local/state/hc-team/broker.sock)
// - Wire Protocol: Binary 4-byte u32be length-prefixed frames (auto-detects NDJSON fallback)
// - Storage & Queue: Native Node 26 `node:sqlite` (SQLite 3.54 WAL + mmap + NORMAL sync)
//   - Priority Deduplicating Message Queue (P0 critical / P1 actionable / P2 coalesced PO / P3 peer mailbox)
//   - Atomic Work-Stealing DAG Queue (dependsOn + disjoint Write-Set enforcement inside IMMEDIATE txn)
// - Real-Time Event Bus: Pub/Sub push frames + live `hc events --json` terminal mirror (zero polling!)

import { spawn } from 'node:child_process';
import { createServer, createConnection } from 'node:net';
import { chmodSync, mkdirSync, statSync, unlinkSync, existsSync } from 'node:fs';
import { appendFile, stat } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import {
  blackboardViews,
  coalesceInboxItems,
  formatPoDigest,
  loadBlackboard,
  scopesOverlap,
} from './blackboard.mjs';

export const DEFAULT_STATE_DIR = join(homedir(), '.local/state/hc-team');
export const DEFAULT_SOCKET_PATH = join(DEFAULT_STATE_DIR, 'broker.sock');
export const DEFAULT_DB_PATH = join(DEFAULT_STATE_DIR, 'broker.db');
export const MAX_FRAME_BYTES = 4 * 1024 * 1024;
const MAX_SUB_OUTBUF_BYTES = 4 * 1024 * 1024;

function isValidRunId(runId) {
  return typeof runId === 'string' && /^[a-zA-Z0-9_-]{1,64}$/.test(runId);
}

function ensurePrivateDirSync(dir) {
  mkdirSync(dir, { recursive: true });
  try {
    const st = statSync(dir);
    // Never chmod sticky shared dirs like /tmp
    if ((st.mode & 0o1000) === 0 && (st.mode & 0o077) !== 0) {
      chmodSync(dir, 0o700);
    }
  } catch {}
}

function ensurePrivateFileSync(filePath) {
  if (existsSync(filePath)) {
    chmodSync(filePath, 0o600);
  }
}

// ---------- Binary Length-Prefixed Framing (u32be) + NDJSON Auto-Detect ----------

export function encodeBinaryFrame(obj) {
  const payload = Buffer.from(JSON.stringify(obj), 'utf8');
  const frame = Buffer.allocUnsafe(4 + payload.length);
  frame.writeUInt32BE(payload.length, 0);
  payload.copy(frame, 4);
  return frame;
}

export function createFrameDecoder(onMessage, { maxFrameBytes = MAX_FRAME_BYTES } = {}) {
  let buf = Buffer.alloc(0);
  let mode = null; // 'bin' | 'ndjson'
  return {
    push(chunk) {
      const next = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      if (buf.length + next.length > maxFrameBytes + 4) {
        throw new Error(`Input buffer limit exceeded (>${maxFrameBytes + 4} bytes)`);
      }
      buf = buf.length ? Buffer.concat([buf, next]) : next;
      while (buf.length > 0) {
        if (mode === null) {
          mode = buf[0] === 0x7b || buf[0] === 0x5b || buf[0] === 0x20 || buf[0] === 0x0a || buf[0] === 0x0d || buf[0] === 0x09 ? 'ndjson' : 'bin';
        }
        if (mode === 'bin') {
          if (buf.length < 4) return;
          const len = buf.readUInt32BE(0);
          if (len > maxFrameBytes) throw new Error(`Frame too large: ${len}`);
          if (buf.length < 4 + len) return;
          const slice = buf.subarray(4, 4 + len).toString('utf8');
          buf = buf.subarray(4 + len);
          onMessage(JSON.parse(slice), 'bin');
        } else {
          const nl = buf.indexOf(10);
          if (nl === -1) {
            if (buf.length > maxFrameBytes) throw new Error(`NDJSON line too large: ${buf.length}`);
            return;
          }
          if (nl > maxFrameBytes) throw new Error(`NDJSON line too large: ${nl}`);
          const line = buf.subarray(0, nl).toString('utf8').trim();
          buf = buf.subarray(nl + 1);
          if (line) onMessage(JSON.parse(line), 'ndjson');
        }
      }
    },
    getMode: () => mode ?? 'bin',
  };
}

// ---------- SQLite WAL Store + Priority MQ + Atomic Work-Stealing Queue ----------

export class BrokerStore {
  constructor(dbPath = DEFAULT_DB_PATH) {
    if (dbPath !== ':memory:') ensurePrivateDirSync(dirname(dbPath));
    this.db = new DatabaseSync(dbPath);
    this.db.exec(`
      PRAGMA journal_mode = WAL;
      PRAGMA synchronous = NORMAL;
      PRAGMA temp_store = MEMORY;
      PRAGMA mmap_size = 67108864;
      PRAGMA busy_timeout = 5000;

      CREATE TABLE IF NOT EXISTS mq (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        run_id TEXT NOT NULL,
        topic TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 2,
        target TEXT NOT NULL,
        dedupe_key TEXT,
        status TEXT NOT NULL DEFAULT 'pending',
        payload_json TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
      );
      CREATE INDEX IF NOT EXISTS idx_mq_pull ON mq(run_id, target, status, priority, id);
      CREATE INDEX IF NOT EXISTS idx_mq_dedupe ON mq(run_id, target, status, dedupe_key);

      CREATE TABLE IF NOT EXISTS work_queue (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        run_id TEXT NOT NULL,
        slice_id TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 5,
        depends_on_json TEXT NOT NULL DEFAULT '[]',
        owns_json TEXT NOT NULL DEFAULT '[]',
        tags_json TEXT NOT NULL DEFAULT '[]',
        payload_json TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending',
        owner TEXT,
        lease_until INTEGER,
        gen INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE(run_id, slice_id)
      );
      CREATE INDEX IF NOT EXISTS idx_work_status ON work_queue(run_id, status, priority, id);

      CREATE TABLE IF NOT EXISTS kv_state (
        run_id TEXT NOT NULL,
        ns TEXT NOT NULL,
        key TEXT NOT NULL,
        value_json TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (run_id, ns, key)
      );

      CREATE TABLE IF NOT EXISTS leases (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        run_id TEXT NOT NULL,
        kind TEXT NOT NULL DEFAULT 'file',
        pattern TEXT NOT NULL,
        owner TEXT NOT NULL,
        exclusive INTEGER NOT NULL DEFAULT 1,
        reason TEXT NOT NULL DEFAULT '',
        expires_at INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE(run_id, kind, pattern, owner)
      );
      CREATE INDEX IF NOT EXISTS idx_leases_active ON leases(run_id, kind, expires_at);
    `);

    const cols = this.db.prepare('PRAGMA table_info(work_queue)').all();
    if (!cols.some(c => c.name === 'gen')) {
      this.db.exec('ALTER TABLE work_queue ADD COLUMN gen INTEGER NOT NULL DEFAULT 0;');
    }
    if (dbPath !== ':memory:') {
      try {
        ensurePrivateFileSync(dbPath);
        ensurePrivateFileSync(`${dbPath}-wal`);
        ensurePrivateFileSync(`${dbPath}-shm`);
      } catch {}
    }

    this.stmts = {
      mqFindDedupe: this.db.prepare(
        `SELECT id FROM mq WHERE run_id = ? AND target = ? AND status = 'pending' AND dedupe_key = ? LIMIT 1`,
      ),
      mqUpdateDedupe: this.db.prepare(
        `UPDATE mq SET priority = MIN(priority, ?), topic = ?, payload_json = ?, updated_at = ? WHERE id = ?`,
      ),
      mqInsert: this.db.prepare(
        `INSERT INTO mq(run_id, topic, priority, target, dedupe_key, status, payload_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?)`,
      ),
      mqSelect: this.db.prepare(
        `SELECT id, topic, priority, target, dedupe_key, payload_json, created_at, updated_at FROM mq WHERE run_id = ? AND target = ? AND status = 'pending' ORDER BY priority ASC, id ASC LIMIT ?`,
      ),
      mqAckOne: this.db.prepare(`UPDATE mq SET status = 'delivered', updated_at = ? WHERE id = ? AND status = 'pending'`),
      mqAckAll: this.db.prepare(`UPDATE mq SET status = 'delivered', updated_at = ? WHERE run_id = ? AND target = ? AND status = 'pending'`),
      mqCountPending: this.db.prepare(`SELECT COUNT(*) AS cnt FROM mq WHERE run_id = ? AND target = ? AND status = 'pending'`),

      workInsert: this.db.prepare(`
        INSERT INTO work_queue(run_id, slice_id, priority, depends_on_json, owns_json, tags_json, payload_json, status, owner, lease_until, gen, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', NULL, NULL, 0, ?, ?)
      `),
      workListRun: this.db.prepare(
        `SELECT id, slice_id, priority, depends_on_json, owns_json, tags_json, payload_json, status, owner, lease_until, gen, created_at, updated_at FROM work_queue WHERE run_id = ? ORDER BY priority ASC, id ASC`,
      ),
      workClaim: this.db.prepare(
        `UPDATE work_queue SET status = 'claimed', owner = ?, lease_until = ?, gen = ?, updated_at = ? WHERE id = ? AND status = 'pending'`,
      ),
      workRenew: this.db.prepare(
        `UPDATE work_queue SET lease_until = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND (lease_until IS NULL OR lease_until > ?)`,
      ),
      workRenewGen: this.db.prepare(
        `UPDATE work_queue SET lease_until = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND gen = ? AND (lease_until IS NULL OR lease_until > ?)`,
      ),
      workCompleteOwned: this.db.prepare(
        `UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND (lease_until IS NULL OR lease_until > ?)`,
      ),
      workCompleteOwnedGen: this.db.prepare(
        `UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND gen = ? AND (lease_until IS NULL OR lease_until > ?)`,
      ),
      workCompleteForce: this.db.prepare(
        `UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ?`,
      ),
      workReclaimExpired: this.db.prepare(
        `UPDATE work_queue SET status = 'pending', owner = NULL, lease_until = NULL, updated_at = ? WHERE run_id = ? AND status = 'claimed' AND lease_until IS NOT NULL AND lease_until <= ?`,
      ),
      leaseReap: this.db.prepare(`DELETE FROM leases WHERE run_id = ? AND expires_at <= ?`),
      leaseListKind: this.db.prepare(
        `SELECT id, kind, pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND kind = ? AND expires_at > ? ORDER BY kind ASC, id ASC`,
      ),
      leaseListAll: this.db.prepare(
        `SELECT id, kind, pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND expires_at > ? ORDER BY kind ASC, id ASC`,
      ),
      leaseUpsert: this.db.prepare(`
        INSERT INTO leases(run_id, kind, pattern, owner, exclusive, reason, expires_at, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(run_id, kind, pattern, owner) DO UPDATE SET
          exclusive = excluded.exclusive,
          reason = excluded.reason,
          expires_at = excluded.expires_at,
          updated_at = excluded.updated_at
      `),
      leaseRenew: this.db.prepare(
        `UPDATE leases SET expires_at = ?, updated_at = ? WHERE run_id = ? AND kind = ? AND pattern = ? AND owner = ? AND expires_at > ?`,
      ),
      kvGet: this.db.prepare(`SELECT value_json FROM kv_state WHERE run_id = ? AND ns = ? AND key = ? LIMIT 1`),
      kvPut: this.db.prepare(
        `INSERT INTO kv_state(run_id, ns, key, value_json, updated_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT(run_id, ns, key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at`,
      ),
      kvList: this.db.prepare(`SELECT key, value_json, updated_at FROM kv_state WHERE run_id = ? AND ns = ? ORDER BY key ASC`),
      kvDel: this.db.prepare(`DELETE FROM kv_state WHERE run_id = ? AND ns = ? AND key = ?`),
    };
  }

  enqueue({ runId, topic = 'msg', priority = 2, target = 'parent', dedupeKey = null, payload }) {
    const now = Date.now();
    const json = JSON.stringify(payload ?? {});
    if (dedupeKey) {
      const existing = this.stmts.mqFindDedupe.get(runId, target, dedupeKey);
      if (existing) {
        this.stmts.mqUpdateDedupe.run(priority, topic, json, now, existing.id);
        return { id: existing.id, deduplicated: true, priority, target };
      }
    }
    const info = this.stmts.mqInsert.run(runId, topic, priority, target, dedupeKey, json, now, now);
    return { id: Number(info.lastInsertRowid), deduplicated: false, priority, target };
  }

  pull({ runId, target = 'parent', limit = 50, pop = false, maxBytes = MAX_FRAME_BYTES - 65536 }) {
    const budget = Math.max(4096, Math.min(Number(maxBytes) || (MAX_FRAME_BYTES - 65536), MAX_FRAME_BYTES - 65536));
    if (pop) this.db.exec('BEGIN IMMEDIATE');
    try {
      const rows = this.stmts.mqSelect.all(runId, target, limit);
      const items = [];
      let approxBytes = 256;
      let truncated = false;
      for (const r of rows) {
        const item = {
          id: r.id,
          topic: r.topic,
          priority: r.priority,
          target: r.target,
          dedupeKey: r.dedupe_key,
          payload: JSON.parse(r.payload_json),
          createdAt: r.created_at,
          updatedAt: r.updated_at,
        };
        const itemLen = Buffer.byteLength(JSON.stringify(item), 'utf8') + 2;
        if (approxBytes + itemLen > budget) {
          if (!items.length) throw new Error(`mq item id=${r.id} (${itemLen} bytes) exceeds frame budget; not popped`);
          truncated = true;
          break;
        }
        approxBytes += itemLen;
        items.push(item);
      }
      const result = { items, count: items.length, popped: Boolean(pop), truncated };
      if (Buffer.byteLength(JSON.stringify(result), 'utf8') + 128 > MAX_FRAME_BYTES) {
        throw new Error('mq.pull batch exceeds MAX_FRAME_BYTES; not popped');
      }
      if (pop && items.length) {
        const now = Date.now();
        for (const item of items) this.stmts.mqAckOne.run(now, item.id);
      }
      if (pop) this.db.exec('COMMIT');
      return result;
    } catch (err) {
      if (pop) this.db.exec('ROLLBACK');
      throw err;
    }
  }

  pendingCount(runId, target = 'parent') {
    return Number(this.stmts.mqCountPending.get(runId, target)?.cnt ?? 0);
  }

  // Atomic Work-Stealing DAG Queue:
  // Enqueues a slice with explicit dependsOn + owns Write-Set.
  workEnqueue({ runId, sliceId, priority = 5, dependsOn = [], owns = [], tags = [], payload = {} }) {
    const now = Date.now();
    const info = this.stmts.workInsert.run(
      runId, sliceId, priority,
      JSON.stringify(dependsOn), JSON.stringify(owns), JSON.stringify(tags), JSON.stringify(payload),
      now, now,
    );
    return { id: Number(info.lastInsertRowid), runId, sliceId, priority, status: 'pending' };
  }

  // Atomically claims the highest-priority pending slice whose:
  // 1) dependsOn are all in status 'done'
  // 2) owns Write-Set does NOT overlap with any currently 'claimed' slice (unless isolateWorktree=true)
  // 3) tags match optional worker capability filter
  workClaim({ runId, worker, capabilities = [], isolateWorktree = false, leaseMs = 600_000 }) {
    const now = Date.now();
    this.db.exec('BEGIN IMMEDIATE');
    try {
      this.stmts.workReclaimExpired.run(now, runId, now);
      const rows = this.stmts.workListRun.all(runId);
      const doneSet = new Set(rows.filter(r => r.status === 'done').map(r => r.slice_id));
      const activeOwns = isolateWorktree
        ? []
        : [
          ...rows.filter(r => r.status === 'claimed').flatMap(r => JSON.parse(r.owns_json)),
          ...this.stmts.leaseListKind.all(runId, 'file', now)
            .filter(l => l.exclusive && l.owner !== worker)
            .map(l => l.pattern),
        ];
      const capSet = new Set((capabilities ?? []).map(c => String(c).toLowerCase()));

      let chosen = null;
      let blockedByDeps = 0;
      let blockedByWriteSet = 0;
      for (const r of rows) {
        if (r.status !== 'pending') continue;
        const deps = JSON.parse(r.depends_on_json);
        if (deps.some(d => !doneSet.has(d))) { blockedByDeps++; continue; }
        const tags = JSON.parse(r.tags_json);
        if (capSet.size > 0 && tags.length > 0 && !tags.some(t => capSet.has(String(t).toLowerCase()))) continue;
        const owns = JSON.parse(r.owns_json);
        if (!isolateWorktree && owns.length && activeOwns.length) {
          const overlaps = owns.some(a => activeOwns.some(b => scopesOverlap(a, b)));
          if (overlaps) { blockedByWriteSet++; continue; }
        }
        chosen = r;
        break;
      }

      if (!chosen) {
        this.db.exec('COMMIT');
        return { claimed: false, slice: null, blockedByDeps, blockedByWriteSet };
      }
      const leaseUntil = now + leaseMs;
      const nextGen = (Number(chosen.gen) || 0) + 1;
      const upd = this.stmts.workClaim.run(worker, leaseUntil, nextGen, now, chosen.id);
      if (Number(upd.changes) !== 1) throw new Error(`Concurrent claim conflict on slice ${chosen.slice_id}`);
      this.db.exec('COMMIT');
      return {
        claimed: true,
        slice: {
          id: chosen.id,
          sliceId: chosen.slice_id,
          priority: chosen.priority,
          owner: worker,
          gen: nextGen,
          leaseUntil,
          dependsOn: JSON.parse(chosen.depends_on_json),
          owns: JSON.parse(chosen.owns_json),
          tags: JSON.parse(chosen.tags_json),
          payload: JSON.parse(chosen.payload_json),
        },
      };
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  workRenew({ runId, sliceId, worker, gen = null, leaseMs = 600_000 }) {
    if (!runId || !sliceId || !worker) throw new Error('runId, sliceId, and worker required');
    const now = Date.now();
    const leaseUntil = now + Math.max(1000, Math.min(Number(leaseMs) || 600_000, 86_400_000));
    const upd = Number.isInteger(gen)
      ? this.stmts.workRenewGen.run(leaseUntil, now, runId, sliceId, worker, gen, now)
      : this.stmts.workRenew.run(leaseUntil, now, runId, sliceId, worker, now);
    if (Number(upd.changes) !== 1) {
      throw new Error(`Cannot renew slice ${sliceId}: lease expired, unowned, or generation mismatch for ${worker}`);
    }
    return { renewed: true, runId, sliceId, owner: worker, gen, leaseUntil };
  }

  workComplete({ runId, sliceId, worker = null, owner = null, gen = null, force = false, status = 'done' }) {
    const now = Date.now();
    const who = worker || owner;
    this.db.exec('BEGIN IMMEDIATE');
    try {
      let upd;
      if (force) {
        upd = this.stmts.workCompleteForce.run(status, now, runId, sliceId);
      } else {
        if (!who) throw new Error('worker required for work.complete (or pass force:true)');
        upd = Number.isInteger(gen)
          ? this.stmts.workCompleteOwnedGen.run(status, now, runId, sliceId, who, gen, now)
          : this.stmts.workCompleteOwned.run(status, now, runId, sliceId, who, now);
      }
      if (Number(upd.changes) !== 1) {
        throw new Error(`Conflict completing work slice ${sliceId} in run ${runId}: not actively claimed by caller or lease expired/generation mismatch`);
      }
      const rows = this.stmts.workListRun.all(runId);
      const doneSet = new Set(rows.filter(r => r.status === 'done').map(r => r.slice_id));
      const newlyReady = rows
        .filter(r => r.status === 'pending' && JSON.parse(r.depends_on_json).every(d => doneSet.has(d)))
        .map(r => r.slice_id);
      this.db.exec('COMMIT');
      return { runId, sliceId, status, readyQueue: newlyReady };
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  workList(runId) {
    return this.stmts.workListRun.all(runId).map(r => ({
      sliceId: r.slice_id,
      priority: r.priority,
      status: r.status,
      owner: r.owner,
      gen: Number(r.gen) || 0,
      leaseUntil: r.lease_until ?? null,
      dependsOn: JSON.parse(r.depends_on_json),
      owns: JSON.parse(r.owns_json),
      tags: JSON.parse(r.tags_json),
      payload: JSON.parse(r.payload_json),
    }));
  }

  leaseAcquire({ runId, kind = 'file', pattern, owner, exclusive = true, ttlMs = 300_000, reason = '' }) {
    if (!runId || !pattern || !owner) throw new Error('runId, pattern, and owner required');
    const now = Date.now();
    const ttl = Math.max(1000, Math.min(Number(ttlMs) || 300_000, 7_200_000));
    const expiresAt = now + ttl;
    this.db.exec('BEGIN IMMEDIATE');
    try {
      this.stmts.leaseReap.run(runId, now);
      const conflicts = [];
      for (const l of this.stmts.leaseListKind.all(runId, kind, now)) {
        if (l.owner === owner) continue;
        if (!(exclusive || l.exclusive)) continue;
        const overlaps = kind === 'resource' ? l.pattern === pattern : scopesOverlap(pattern, l.pattern);
        if (overlaps) {
          conflicts.push({ id: l.id, source: 'lease', pattern: l.pattern, owner: l.owner, exclusive: Boolean(l.exclusive), reason: l.reason, expiresAt: l.expires_at, remainingMs: Math.max(0, l.expires_at - now) });
        }
      }
      if (kind === 'file') {
        this.stmts.workReclaimExpired.run(now, runId, now);
        for (const w of this.stmts.workListRun.all(runId)) {
          if (w.status !== 'claimed' || w.owner === owner) continue;
          for (const pat of JSON.parse(w.owns_json)) {
            if (scopesOverlap(pattern, pat)) {
              conflicts.push({ id: w.id, source: 'work_queue', sliceId: w.slice_id, pattern: pat, owner: w.owner, exclusive: true, reason: `claimed slice ${w.slice_id}`, expiresAt: w.lease_until, remainingMs: Math.max(0, (w.lease_until ?? now) - now) });
            }
          }
        }
      }
      if (conflicts.length) {
        this.db.exec('COMMIT');
        return { acquired: false, runId, kind, pattern, owner, conflicts };
      }
      const info = this.stmts.leaseUpsert.run(runId, kind, pattern, owner, exclusive ? 1 : 0, reason, expiresAt, now, now);
      this.db.exec('COMMIT');
      return { acquired: true, id: Number(info.lastInsertRowid), runId, kind, pattern, owner, exclusive: Boolean(exclusive), expiresAt, ttlMs: ttl };
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  leaseRenew({ runId, kind = 'file', pattern, owner, ttlMs = 300_000 }) {
    if (!runId || !pattern || !owner) throw new Error('runId, pattern, and owner required');
    const now = Date.now();
    const ttl = Math.max(1000, Math.min(Number(ttlMs) || 300_000, 7_200_000));
    const expiresAt = now + ttl;
    this.db.exec('BEGIN IMMEDIATE');
    try {
      this.stmts.leaseReap.run(runId, now);
      const upd = this.stmts.leaseRenew.run(expiresAt, now, runId, kind, pattern, owner, now);
      this.db.exec('COMMIT');
      if (Number(upd.changes) !== 1) {
        return { renewed: false, acquired: false, runId, kind, pattern, owner, reason: 'lease not found or already expired' };
      }
      return { renewed: true, acquired: true, runId, kind, pattern, owner, expiresAt, ttlMs: ttl };
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  leaseRelease({ runId, owner, kind = null, pattern = null }) {
    if (!runId || !owner) throw new Error('runId and owner required');
    let sql = 'DELETE FROM leases WHERE run_id = ? AND owner = ?';
    const args = [runId, owner];
    if (kind) { sql += ' AND kind = ?'; args.push(kind); }
    if (pattern) { sql += ' AND pattern = ?'; args.push(pattern); }
    const upd = this.db.prepare(sql).run(...args);
    return { released: Number(upd.changes), runId, owner };
  }

  leaseList(runId, kind = null) {
    const now = Date.now();
    this.stmts.leaseReap.run(runId, now);
    const rows = kind ? this.stmts.leaseListKind.all(runId, kind, now) : this.stmts.leaseListAll.all(runId, now);
    return rows.map(l => ({ id: l.id, kind: l.kind, pattern: l.pattern, owner: l.owner, exclusive: Boolean(l.exclusive), reason: l.reason, expiresAt: l.expires_at, remainingMs: Math.max(0, l.expires_at - now) }));
  }

  leaseCheck({ runId, owner = '', paths = [] }) {
    const now = Date.now();
    this.stmts.leaseReap.run(runId, now);
    const active = this.stmts.leaseListKind.all(runId, 'file', now);
    const conflicts = [];
    for (const p of paths) {
      for (const l of active) {
        if (owner && l.owner === owner) continue;
        if (l.exclusive && scopesOverlap(p, l.pattern)) {
          conflicts.push({ path: p, pattern: l.pattern, owner: l.owner, reason: l.reason, remainingMs: Math.max(0, l.expires_at - now) });
        }
      }
    }
    return { ok: conflicts.length === 0, runId, conflicts };
  }

  kvGet(runId, ns, key) {
    const r = this.stmts.kvGet.get(runId, ns, key);
    return r ? JSON.parse(r.value_json) : null;
  }

  kvPut(runId, ns, key, value) {
    this.stmts.kvPut.run(runId, ns, key, JSON.stringify(value), Date.now());
    return { ok: true, runId, ns, key };
  }

  kvList(runId, ns) {
    return this.stmts.kvList.all(runId, ns).map(r => ({ key: r.key, value: JSON.parse(r.value_json), updatedAt: r.updated_at }));
  }

  kvDel(runId, ns, key) {
    this.stmts.kvDel.run(runId, ns, key);
    return { ok: true, deleted: key };
  }

  close() {
    this.db.close();
  }
}

// ---------- Broker Server (UDS + Pub/Sub + Hot RAM Blackboard + `hc events` Mirror) ----------

export class TeamBrokerServer {
  constructor({
    socketPath = DEFAULT_SOCKET_PATH,
    dbPath = DEFAULT_DB_PATH,
    runsDir = join(DEFAULT_STATE_DIR, 'runs'),
    watchHcEvents = false,
    hcBin = 'hc',
    onPoIdleFlush = null,
    flushDebounceMs = 1500,
  } = {}) {
    this.socketPath = socketPath;
    this.runsDir = runsDir;
    this.watchHcEvents = watchHcEvents;
    this.hcBin = hcBin;
    this.onPoIdleFlush = onPoIdleFlush;
    this.flushDebounceMs = flushDebounceMs;
    this.store = new BrokerStore(dbPath);
    this.subscribers = new Map(); // topic -> Set<{ socket, mode }>
    this.terminals = new Map(); // address -> live terminal state from `hc events --json`
    this.boardCache = new Map(); // runId -> { fileSize, state }
    this.flushTimers = new Map(); // runId -> timeout handle
    this.sockets = new Set(); // active client sockets for clean shutdown
    this.hcChild = null;
    this.server = null;
    this.stats = { startedAt: Date.now(), requests: 0, pushes: 0, cacheHits: 0, hcEvents: 0 };
  }

  publish(topic, data) {
    const subs = this.subscribers.get(topic);
    if (!subs?.size) return 0;
    const msg = { push: topic, ts: Date.now(), data };
    let sent = 0;
    let binBuf = null;
    let ndjsonStr = null;
    for (const sub of subs) {
      if (sub.socket.destroyed || sub.socket.writableLength > MAX_SUB_OUTBUF_BYTES) {
        if (!sub.socket.destroyed) sub.socket.destroy();
        subs.delete(sub);
        continue;
      }
      if (sub.mode === 'bin') {
        binBuf ??= encodeBinaryFrame(msg);
        sub.socket.write(binBuf);
      } else {
        ndjsonStr ??= `${JSON.stringify(msg)}\n`;
        sub.socket.write(ndjsonStr);
      }
      sent++;
      this.stats.pushes++;
    }
    return sent;
  }

  _resolveSafeRunDir(runId) {
    if (!isValidRunId(runId)) throw new Error('invalid runId');
    const base = resolve(this.runsDir);
    const target = resolve(base, runId);
    if (!target.startsWith(`${base}/`)) throw new Error('invalid runId path');
    return target;
  }

  async getHotBoard(runId, { hasParent = true } = {}) {
    const runDir = this._resolveSafeRunDir(runId);
    const evPath = join(runDir, 'events.jsonl');
    const st = await stat(evPath).catch(() => null);
    const fileSize = st?.size ?? 0;
    const cached = this.boardCache.get(runId);
    if (cached && cached.fileSize === fileSize) {
      this.stats.cacheHits++;
      return { state: cached.state, mode: 'ram-hit' };
    }
    const loaded = await loadBlackboard(runDir, { runId, hasParent, persist: true });
    this.boardCache.set(runId, { fileSize, state: loaded.state });
    return { state: loaded.state, mode: loaded.mode };
  }

  startHcEventsBridge() {
    if (!this.watchHcEvents) return;
    try {
      const child = spawn(this.hcBin, ['events', '--json'], { stdio: ['ignore', 'pipe', 'ignore'] });
      this.hcChild = child;
      let buf = '';
      child.stdout.on('data', chunk => {
        buf += chunk.toString('utf8');
        for (let nl; (nl = buf.indexOf('\n')) !== -1;) {
          const line = buf.slice(0, nl).trim();
          buf = buf.slice(nl + 1);
          if (!line) continue;
          try { this.applyHcEventLine(JSON.parse(line)); } catch { /* skip */ }
        }
      });
      child.on('error', () => { this.hcChild = null; });
      child.on('exit', () => { this.hcChild = null; });
    } catch { /* non-fatal if hc absent */ }
  }

  applyHcEventLine(rec) {
    this.stats.hcEvents++;
    if (Array.isArray(rec?.terminals)) {
      this.terminals.clear();
      for (const t of rec.terminals) {
        if (t?.address && t.state !== 'finished' && !t.address.includes('/')) {
          this.terminals.set(t.address, t);
        }
      }
      return;
    }
    if (rec?.method === 'event' && rec.params?.terminal && !rec.params.terminal.includes('/')) {
      const { type, terminal: addr, data } = rec.params;
      if (type === 'created' && data) {
        this.terminals.set(addr, data);
      } else if (type === 'finished' || type === 'removed') {
        this.terminals.delete(addr);
      } else {
        const cur = this.terminals.get(addr);
        if (cur) {
          if (type === 'status') {
            cur.status = data?.status ?? cur.status;
            const st = typeof cur.status === 'string' ? cur.status : cur.status?.state;
            this.publish(`terminal:${addr}:status`, { address: addr, status: st });
            if (st === 'idle' || st === 'done') this.maybeSchedulePoFlushForTerminal(addr);
          } else if (type === 'labels' && data?.labels) {
            cur.labels = data.labels;
          } else if (type === 'turn' && data?.turn != null) {
            cur.turn = data.turn;
          }
        }
      }
    }
  }

  maybeSchedulePoFlushForTerminal(parentAddr) {
    if (!this.onPoIdleFlush) return;
    // Find any run whose parent is parentAddr
    const runIds = new Set();
    for (const t of this.terminals.values()) {
      if (t.labels?.['hc.team.parent'] === parentAddr && t.labels?.['hc.team.run']) {
        runIds.add(t.labels['hc.team.run']);
      }
    }
    for (const runId of runIds) {
      if (this.store.pendingCount(runId, 'parent') <= 0) continue;
      if (this.flushTimers.has(runId)) clearTimeout(this.flushTimers.get(runId));
      this.flushTimers.set(runId, setTimeout(async () => {
        this.flushTimers.delete(runId);
        const cur = this.terminals.get(parentAddr);
        const st = typeof cur?.status === 'string' ? cur.status : cur?.status?.state;
        if (st === 'working') return;
        const pulled = this.store.pull({ runId, target: 'parent', pop: true });
        if (!pulled.items.length) return;
        const { state } = await this.getHotBoard(runId).catch(() => ({ state: null }));
        const slices = state ? blackboardViews(state).slices : [];
        const coalesced = coalesceInboxItems(pulled.items.map(i => i.payload), slices);
        const digest = formatPoDigest(coalesced, { runId });
        if (digest) await this.onPoIdleFlush(runId, parentAddr, digest, coalesced);
      }, this.flushDebounceMs));
    }
  }

  async handleRpc(req, socket, mode) {
    this.stats.requests++;
    const { id, op, params = {} } = req;
    try {
      let data;
      switch (op) {
        case 'ping':
          data = { pong: true, pid: process.pid, uptimeMs: Date.now() - this.stats.startedAt, stats: this.stats };
          break;
        case 'board.get': {
          const { runId, slice, all = false } = params;
          if (!runId) throw new Error('runId required');
          const loaded = await this.getHotBoard(runId);
          const views = blackboardViews(loaded.state);
          data = slice
            ? { runId, mode: loaded.mode, slice: views.slices.find(s => s.id === slice) ?? null, facts: views.facts, waivers: views.waivers }
            : {
              runId,
              mode: loaded.mode,
              eventCount: loaded.state.eventCount,
              openSliceCount: views.slices.filter(s => s.phase !== 'done').length,
              doneSliceCount: views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length,
              slices: all ? views.slices : views.slices.filter(s => s.phase !== 'done'),
              facts: views.facts,
              waivers: views.waivers,
              mqPendingParent: this.store.pendingCount(runId, 'parent'),
              workQueue: this.store.workList(runId),
            };
          break;
        }
        case 'board.report': {
          const { runId, from = 'worker', slice = null, summary = '', requestId = null } = params;
          if (!runId || !summary) throw new Error('runId and summary required');
          const runDir = this._resolveSafeRunDir(runId);
          if (!existsSync(join(runDir, 'meta.json'))) throw new Error(`Unknown run #${runId} (missing meta.json)`);
          if (requestId) {
            const prev = this.store.kvGet(runId, 'report_dedup', String(requestId));
            if (prev) { data = prev; break; }
          }
          const ev = { ts: new Date().toISOString(), from, to: 'board', kind: 'report', summary, ...(slice ? { slice } : {}), ...(requestId ? { requestId } : {}) };
          await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(ev)}\n`, { mode: 0o600 });
          const out = { runId, from, slice, summary, recorded: true, interrupts: 0, event: ev };
          if (requestId) this.store.kvPut(runId, 'report_dedup', String(requestId), out);
          this.store.kvPut(runId, 'last_report', from, ev);
          this.publish(`run:${runId}:report`, ev);
          data = out;
          break;
        }
        case 'mq.push': {
          const res = this.store.enqueue(params);
          this.publish(`run:${params.runId}:mq:${params.target ?? 'parent'}`, { ...res, payload: params.payload });
          data = res;
          break;
        }
        case 'mq.pull':
          data = this.store.pull(params);
          break;
        case 'mq.digest': {
          const { runId, target = 'parent', pop = false } = params;
          const pulled = this.store.pull({ runId, target, pop });
          const loaded = await this.getHotBoard(runId).catch(() => ({ state: null }));
          const slices = loaded.state ? blackboardViews(loaded.state).slices : [];
          const coalesced = coalesceInboxItems(pulled.items.map(i => i.payload), slices);
          data = { runId, popped: pop, ...coalesced, digest: formatPoDigest(coalesced, { runId }) };
          break;
        }
        case 'work.enqueue': {
          data = this.store.workEnqueue(params);
          this.publish(`run:${params.runId}:work`, { event: 'enqueued', ...data });
          break;
        }
        case 'work.claim': {
          data = this.store.workClaim(params);
          if (data.claimed) this.publish(`run:${params.runId}:work`, { event: 'claimed', sliceId: data.slice.sliceId, owner: params.worker });
          break;
        }
        case 'work.renew':
          data = this.store.workRenew(params);
          break;
        case 'work.complete': {
          data = this.store.workComplete(params);
          this.publish(`run:${params.runId}:work`, { event: 'completed', ...data });
          break;
        }
        case 'work.list':
          data = { runId: params.runId, items: this.store.workList(params.runId) };
          break;
        case 'lease.acquire':
          data = this.store.leaseAcquire(params);
          if (data.acquired) this.publish(`run:${params.runId}:lease`, data);
          break;
        case 'lease.renew':
          data = this.store.leaseRenew(params);
          break;
        case 'lease.release':
          data = this.store.leaseRelease(params);
          break;
        case 'lease.list':
          if (!params.runId) throw new Error('runId required');
          data = { runId: params.runId, items: this.store.leaseList(params.runId, params.kind ?? null) };
          break;
        case 'lease.check':
          data = this.store.leaseCheck(params);
          break;
        case 'kv.put':
          data = this.store.kvPut(params.runId, params.ns ?? 'facts', params.key, params.value);
          this.publish(`run:${params.runId}:kv:${params.ns ?? 'facts'}`, { key: params.key, value: params.value });
          break;
        case 'kv.list':
          data = { items: this.store.kvList(params.runId, params.ns ?? 'facts') };
          break;
        case 'kv.del':
          data = this.store.kvDel(params.runId, params.ns ?? 'facts', params.key);
          break;
        case 'terminals.list': {
          const list = [...this.terminals.values()];
          const runId = params.runId;
          const address = params.address;
          const filtered = list.filter(t => (!address || t.address === address) && (!runId || t.labels?.['hc.team.run'] === runId));
          data = {
            source: this.hcChild ? 'hc-events-ram' : 'empty',
            terminals: filtered,
            count: filtered.length,
          };
          break;
        }
        case 'sub': {
          const topic = String(params.topic ?? '');
          if (!topic) throw new Error('topic required');
          if (!this.subscribers.has(topic)) this.subscribers.set(topic, new Set());
          this.subscribers.get(topic).add({ socket, mode });
          data = { subscribed: topic };
          break;
        }
        case 'pub': {
          const delivered = this.publish(String(params.topic ?? ''), params.data);
          data = { delivered };
          break;
        }
        default:
          throw new Error(`Unknown broker op: ${op}`);
      }
      return { id, ok: true, data };
    } catch (err) {
      return { id, ok: false, error: err?.message ?? 'Broker error' };
    }
  }

  async start() {
    ensurePrivateDirSync(dirname(this.socketPath));
    // Guard against clobbering a live Rust hc-teamd holding broker.pid or live socket
    const pidPath = this.socketPath.replace(/\.sock$/, '.pid');
    if (existsSync(pidPath)) {
      try {
        const pid = Number(statSync(pidPath).isFile() ? (await import('node:fs')).readFileSync(pidPath, 'utf8').trim() : 0);
        if (Number.isInteger(pid) && pid > 0 && pid !== process.pid) {
          try { process.kill(pid, 0); throw new Error(`Another broker (pid ${pid}) owns ${this.socketPath}`); } catch (e) { if (e?.code !== 'ESRCH') throw e; }
        }
      } catch (err) {
        if (String(err?.message ?? '').includes('owns ')) throw err;
      }
    }
    if (existsSync(this.socketPath)) {
      const alive = await new Promise(res => {
        const probe = createConnection(this.socketPath);
        const t = setTimeout(() => { probe.destroy(); res(false); }, 500);
        probe.once('connect', () => { clearTimeout(t); probe.destroy(); res(true); });
        probe.once('error', () => { clearTimeout(t); res(false); });
      });
      if (alive) throw new Error(`Another broker is already listening on ${this.socketPath}`);
      try { unlinkSync(this.socketPath); } catch {}
    }
    this.startHcEventsBridge();
    this.server = createServer(socket => {
      this.sockets.add(socket);
      const cleanup = () => {
        this.sockets.delete(socket);
        for (const set of this.subscribers.values()) {
          for (const sub of set) if (sub.socket === socket) set.delete(sub);
        }
      };
      const decoder = createFrameDecoder((msg, mode) => {
        this.handleRpc(msg, socket, mode).then(resp => {
          if (socket.destroyed || socket.writableLength > MAX_SUB_OUTBUF_BYTES) {
            if (!socket.destroyed) socket.destroy();
            return;
          }
          if (mode === 'bin') socket.write(encodeBinaryFrame(resp));
          else socket.write(`${JSON.stringify(resp)}\n`);
        });
      });
      socket.on('data', chunk => {
        try { decoder.push(chunk); } catch { socket.destroy(); }
      });
      socket.on('close', cleanup);
      socket.on('error', cleanup);
    });
    await new Promise((resolvePromise, rejectPromise) => {
      this.server.once('error', rejectPromise);
      this.server.listen(this.socketPath, () => resolvePromise());
    });
    ensurePrivateFileSync(this.socketPath);
    try { this.boundSocketIno = statSync(this.socketPath).ino; } catch { this.boundSocketIno = null; }
    return { socketPath: this.socketPath, pid: process.pid };
  }

  async stop() {
    for (const t of this.flushTimers.values()) clearTimeout(t);
    this.flushTimers.clear();
    if (this.hcChild) { try { this.hcChild.kill(); } catch {} this.hcChild = null; }
    for (const sock of this.sockets) {
      try { sock.destroy(); } catch {}
    }
    this.sockets.clear();
    if (this.server) {
      await new Promise(res => this.server.close(() => res()));
      this.server = null;
    }
    // Unlink ONLY if the socket inode still matches the one this server bound!
    try {
      if (existsSync(this.socketPath)) {
        const curIno = statSync(this.socketPath).ino;
        if (this.boundSocketIno == null || curIno === this.boundSocketIno) {
          unlinkSync(this.socketPath);
        }
      }
    } catch {}
    this.store.close();
  }
}

// ---------- Persistent Binary-Framed Client (for MCP / CLI / Benchmarks) ----------

export class TeamBrokerClient {
  constructor(socketPath = DEFAULT_SOCKET_PATH) {
    this.socketPath = socketPath;
    this.socket = null;
    this.nextId = 1;
    this.pending = new Map();
    this.pushListeners = new Set();
  }

  _syncRef() {
    if (!this.socket || this.socket.destroyed) return;
    if (this.pending.size > 0 || this.pushListeners.size > 0) this.socket.ref();
    else this.socket.unref();
  }

  async connect(timeoutMs = 1500) {
    if (this.socket && !this.socket.destroyed) return;
    await new Promise((resolvePromise, rejectPromise) => {
      const sock = createConnection(this.socketPath);
      const timer = setTimeout(() => { sock.destroy(); rejectPromise(new Error('broker connect timeout')); }, timeoutMs);
      sock.once('connect', () => {
        clearTimeout(timer);
        this.socket = sock;
        const decoder = createFrameDecoder(msg => {
          if (msg.push) {
            for (const fn of this.pushListeners) fn(msg);
            return;
          }
          const entry = this.pending.get(msg.id);
          if (entry) {
            clearTimeout(entry.timer);
            this.pending.delete(msg.id);
            this._syncRef();
            if (msg.ok) entry.resolve(msg.data);
            else {
              const err = new Error(msg.error || 'broker call failed');
              err.afterSend = true;
              err.rpcError = true;
              entry.reject(err);
            }
          }
        });
        sock.on('data', chunk => {
          try { decoder.push(chunk); } catch (err) {
            err.afterSend = true;
            sock.destroy(err);
          }
        });
        sock.on('close', () => {
          for (const [, e] of this.pending) {
            clearTimeout(e.timer);
            const err = new Error('broker socket closed');
            err.afterSend = true;
            e.reject(err);
          }
          this.pending.clear();
          this.socket = null;
        });
        sock.on('error', () => {});
        this._syncRef();
        resolvePromise();
      });
      sock.once('error', err => { clearTimeout(timer); err.afterSend = false; rejectPromise(err); });
    });
  }

  onPush(fn) {
    this.pushListeners.add(fn);
    this._syncRef();
    return () => {
      this.pushListeners.delete(fn);
      this._syncRef();
    };
  }

  async call(op, params = {}, { timeoutMs = 10_000 } = {}) {
    await this.connect();
    const id = this.nextId++;
    return new Promise((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        if (!this.pending.has(id)) return;
        this.pending.delete(id);
        this._syncRef();
        const err = new Error(`broker RPC timeout (${op}, ${timeoutMs}ms)`);
        err.afterSend = true;
        err.timedOut = true;
        rejectPromise(err);
      }, timeoutMs);
      this.pending.set(id, { resolve: resolvePromise, reject: rejectPromise, timer });
      this._syncRef();
      this.socket.write(encodeBinaryFrame({ id, op, params }));
    });
  }

  close() {
    for (const [, e] of this.pending) {
      clearTimeout(e.timer);
      const err = new Error('broker client closed');
      err.afterSend = true;
      e.reject(err);
    }
    this.pending.clear();
    if (this.socket) { this.socket.destroy(); this.socket = null; }
  }
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const socketIdx = args.indexOf('--socket');
  const dbIdx = args.indexOf('--db');
  const socketPath = socketIdx !== -1 ? args[socketIdx + 1] : DEFAULT_SOCKET_PATH;
  const dbPath = dbIdx !== -1 ? args[dbIdx + 1] : DEFAULT_DB_PATH;
  const watchHcEvents = !args.includes('--no-hc');
  const srv = new TeamBrokerServer({ socketPath, dbPath, watchHcEvents });
  const info = await srv.start();
  process.stdout.write(`${JSON.stringify({ status: 'listening', ...info })}\n`);
  const shutdown = async () => { await srv.stop(); process.exit(0); };
  process.on('SIGINT', shutdown);
  process.on('SIGTERM', shutdown);
}
