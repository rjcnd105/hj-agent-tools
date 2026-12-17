import { createHash } from 'node:crypto';
import { realpathSync } from 'node:fs';
import { cp, mkdir, readdir, stat, writeFile } from 'node:fs/promises';
import { basename, isAbsolute, join, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { scanServers } from '../servers.mjs';
import {
  CliError,
  MAX_ARTIFACT_BYTES,
  MAX_ROLE_INSTANCES,
  MAX_TOTAL_ROLES,
  atomicWrite,
  cwdLabel,
  effAfter,
  exec,
  getPresetsDir,
  isLooperRole,
  isQaRole,
  isReportRole,
  messageOf,
  oneLine,
  overlayPath,
  readJson,
  parentLabel,
  presetLabel,
  roleLabel,
  runLabel,
  serverLabel,
  statFile,
  toolsPath,
  worktreePath,
} from './core.mjs';
import { loadRoutes, presetViews, resolveExecutable } from './presets.mjs';
import { decisionRoutingFor, formatDecisionPolicyLine, HUMAN_POLICY } from './projections.mjs';
import { listOverlayTools, listTerminals, resolveSkillPath } from './runtime.mjs';

function roleOrdinal(templateId, instanceId) {
  if (!templateId || !instanceId) return null;
  if (instanceId === templateId) return 1;
  if (!instanceId.startsWith(`${templateId}-`)) return null;
  const suffix = instanceId.slice(templateId.length + 1);
  return /^[1-9]\d*$/.test(suffix) ? Number(suffix) : null;
}

function pairAnchorOf(role) {
  return role?.paired === true && Array.isArray(role.after) && role.after.length === 1 ? role.after[0] : null;
}

function pairBundleOf(role) {
  return typeof role?.paired === 'string' && role.paired.trim() ? role.paired.trim() : null;
}

function pairedInstanceId(templateId, anchorTemplateId, anchorInstanceId) {
  if (anchorInstanceId === anchorTemplateId) return templateId;
  const ord = roleOrdinal(anchorTemplateId, anchorInstanceId);
  return ord !== null ? `${templateId}-${ord}` : templateId;
}

export function findRoleSpec(preset, id) {
  return preset.roles.find(r => r.id === id)
    ?? preset.roles.find(r => r.scalable && roleOrdinal(r.id, id) !== null && id !== r.id);
}

export function parseRoleSelection(rolesOption, preset, presetIdValue, { allowScaledInstance = false, liveRoleIds = null, seenRoleIds = null, noPair = false } = {}) {
  const presetRoles = preset.roles.filter(role => !role.adhoc);
  if (rolesOption === undefined) {
    return presetRoles.filter(role => role.default).map(role => ({ ...role, templateId: role.id }));
  }
  const byId = new Map(presetRoles.map(role => [role.id, role]));
  const rawTokens = rolesOption.split(',').map(token => token.trim()).filter(Boolean);
  const parsedTokens = [];
  const seenSelectors = new Set();
  for (const rawToken of rawTokens) {
    const match = /^([a-z0-9][a-z0-9_-]{0,23})(?:=([0-9]+))?$/.exec(rawToken);
    if (!match) throw new CliError(`Invalid role selector: ${rawToken}`);
    const [, roleKey, countText] = match;
    if (seenSelectors.has(roleKey)) continue;
    seenSelectors.add(roleKey);
    parsedTokens.push({ roleKey, countText });
  }
  const tokenMap = new Map(parsedTokens.map(tok => [tok.roleKey, tok]));
  const liveSet = liveRoleIds ?? new Set();
  const seenSet = seenRoleIds ?? liveSet;
  const liveOrdinals = templateId => [...liveSet].map(id => roleOrdinal(templateId, id)).filter(n => n !== null);
  const seenInstances = new Set();
  const expanded = [];
  const maxSeenOrdinal = templateId => {
    const ords = [...seenSet, ...expanded.map(r => r.id)].map(id => roleOrdinal(templateId, id)).filter(n => n !== null);
    return ords.length ? Math.max(...ords) : 0;
  };
  // Identify paired roles (directed anchor OR peer bundle) whose partner is also selected in this launch
  // so their ordinals co-expand instead of producing stray mismatched instances.
  const explicitPaired = new Set();
  const deferredPaired = new Set();
  const bundleLeader = new Map();
  const anchorIsSelected = anchorId => {
    let cur = anchorId;
    const visited = new Set();
    while (cur && !visited.has(cur)) {
      visited.add(cur);
      if (tokenMap.has(cur) || parsedTokens.some(tok => roleOrdinal(cur, tok.roleKey) !== null)) return true;
      const spec = byId.get(cur);
      cur = pairAnchorOf(spec);
    }
    return false;
  };
  for (const tok of parsedTokens) {
    const role = byId.get(tok.roleKey);
    const bundle = pairBundleOf(role);
    if (bundle) {
      explicitPaired.add(role.id);
      if (!bundleLeader.has(bundle)) {
        bundleLeader.set(bundle, tok);
      } else {
        const leaderTok = bundleLeader.get(bundle);
        if (tok.countText !== undefined) {
          const leaderCount = leaderTok.countText === undefined ? 1 : Number(leaderTok.countText);
          if (Number(tok.countText) !== leaderCount) {
            throw new CliError(`Paired bundle role ${role.id} must match ${leaderTok.roleKey}'s count (${leaderCount}); omit =${tok.countText} or pass ${role.id}=${leaderCount}`);
          }
        }
        deferredPaired.add(role.id);
      }
      continue;
    }
    const anchorId = pairAnchorOf(role);
    if (!anchorId) continue;
    explicitPaired.add(role.id);
    if (anchorIsSelected(anchorId)) {
      if (tok.countText !== undefined) {
        const anchorTok = tokenMap.get(anchorId);
        const anchorCount = anchorTok ? (anchorTok.countText === undefined ? 1 : Number(anchorTok.countText)) : null;
        if (anchorCount !== null && Number(tok.countText) !== anchorCount) {
          throw new CliError(`Paired role ${role.id} must match ${anchorId}'s count (${anchorCount}); omit =${tok.countText} or pass ${role.id}=${anchorCount}`);
        }
      }
      deferredPaired.add(role.id);
    }
  }
  for (const { roleKey, countText } of parsedTokens) {
    if (deferredPaired.has(roleKey)) continue;
    if (!byId.has(roleKey)) {
      const scaledTemplate = allowScaledInstance && countText === undefined ? findRoleSpec(preset, roleKey) : null;
      if (!scaledTemplate || scaledTemplate.adhoc) throw new CliError(`Unknown role ${roleKey} in preset ${presetIdValue}`);
      const ord = roleOrdinal(scaledTemplate.id, roleKey);
      if (ord === 1 && liveSet.has(scaledTemplate.id)) {
        const nextOrd = maxSeenOrdinal(scaledTemplate.id) + 1;
        throw new CliError(`Role ${scaledTemplate.id} is already live as ordinal 1; use ${scaledTemplate.id}-${nextOrd} or bare ${scaledTemplate.id} to scale out`);
      }
      if (seenInstances.has(roleKey)) throw new CliError(`Duplicate role instance ${roleKey}`);
      const existingLive = liveOrdinals(scaledTemplate.id).length;
      const addingForTemplate = expanded.filter(r => r.templateId === scaledTemplate.id).length;
      if (existingLive + addingForTemplate + 1 > MAX_ROLE_INSTANCES) {
        throw new CliError(`Role ${scaledTemplate.id} reached the maximum of ${MAX_ROLE_INSTANCES} live instances`);
      }
      seenInstances.add(roleKey);
      expanded.push({ ...scaledTemplate, id: roleKey, templateId: scaledTemplate.id, title: `${scaledTemplate.title} #${ord}` });
      continue;
    }
    const role = byId.get(roleKey);
    const count = countText === undefined ? 1 : Number(countText);
    if (!Number.isInteger(count) || count < 1 || count > MAX_ROLE_INSTANCES) {
      throw new CliError(`Invalid count for role ${roleKey}: expected 1..${MAX_ROLE_INSTANCES}`);
    }
    if (count > 1 && !role.scalable) {
      throw new CliError(`Role ${roleKey} is single-instance only (set scalable: true to launch ${count})`);
    }
    const existingLive = liveOrdinals(role.id).length;
    if (allowScaledInstance && role.scalable && existingLive > 0) {
      if (existingLive + count > MAX_ROLE_INSTANCES) {
        throw new CliError(`Role ${role.id} can add at most ${MAX_ROLE_INSTANCES - existingLive} more instance(s) (max ${MAX_ROLE_INSTANCES})`);
      }
      let nextOrd = maxSeenOrdinal(role.id);
      for (let i = 0; i < count; i++) {
        nextOrd++;
        const instanceId = `${role.id}-${nextOrd}`;
        if (byId.has(instanceId) || seenInstances.has(instanceId)) {
          throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
        }
        seenInstances.add(instanceId);
        expanded.push({ ...role, id: instanceId, templateId: role.id, title: `${role.title} #${nextOrd}` });
      }
      continue;
    }
    if (count === 1) {
      if (seenInstances.has(role.id)) throw new CliError(`Duplicate role instance ${role.id}`);
      seenInstances.add(role.id);
      expanded.push({ ...role, templateId: role.id });
    } else {
      for (let i = 1; i <= count; i++) {
        const instanceId = `${role.id}-${i}`;
        if (byId.has(instanceId) || seenInstances.has(instanceId)) {
          throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
        }
        seenInstances.add(instanceId);
        expanded.push({ ...role, id: instanceId, templateId: role.id, title: `${role.title} #${i}` });
      }
    }
  }
  // Co-expand 1:1 paired roles (directed chains and peer bundles) to match partner ordinals.
  const pairedRoles = presetRoles.filter(r => pairAnchorOf(r));
  const bundleRoles = presetRoles.filter(r => pairBundleOf(r));
  const maxPasses = Math.max(1, pairedRoles.length + bundleRoles.length);
  const coExpandRoleFor = (pRole, srcInst, srcTplId) => {
    const shouldCoExpand = explicitPaired.has(pRole.id)
      || (!noPair && (pRole.default || (allowScaledInstance && liveOrdinals(pRole.id).length > 0)));
    if (!shouldCoExpand) return false;
    const instanceId = pairedInstanceId(pRole.id, srcTplId, srcInst.id);
    if (liveSet.has(instanceId) || seenInstances.has(instanceId)) return false;
    if (instanceId !== pRole.id && byId.has(instanceId)) {
      throw new CliError(`Scaled role ID ${instanceId} collides with another role in preset ${presetIdValue}`);
    }
    const existingLive = liveOrdinals(pRole.id).length;
    const addingForTemplate = expanded.filter(r => r.templateId === pRole.id).length;
    if (existingLive + addingForTemplate + 1 > MAX_ROLE_INSTANCES) {
      throw new CliError(`Role ${pRole.id} reached the maximum of ${MAX_ROLE_INSTANCES} live instances`);
    }
    const ord = roleOrdinal(srcTplId, srcInst.id);
    seenInstances.add(instanceId);
    expanded.push({
      ...pRole,
      id: instanceId,
      templateId: pRole.id,
      title: instanceId === pRole.id ? pRole.title : `${pRole.title} #${ord}`,
    });
    return true;
  };
  for (let pass = 0; pass < maxPasses; pass++) {
    let added = false;
    for (const pRole of bundleRoles) {
      const bundle = pairBundleOf(pRole);
      const srcInstances = expanded.filter(r => {
        const tpl = byId.get(r.templateId ?? r.id);
        return tpl && tpl.id !== pRole.id && pairBundleOf(tpl) === bundle;
      });
      for (const src of srcInstances) {
        if (coExpandRoleFor(pRole, src, src.templateId ?? src.id)) added = true;
      }
    }
    for (const pRole of pairedRoles) {
      const anchorId = pairAnchorOf(pRole);
      const anchorInstances = expanded.filter(r => (r.templateId ?? r.id) === anchorId);
      for (const anc of anchorInstances) {
        if (coExpandRoleFor(pRole, anc, anchorId)) added = true;
      }
    }
    if (!added) break;
  }
  if (liveSet.size + expanded.length > MAX_TOTAL_ROLES) {
    throw new CliError(`Too many role instances (${liveSet.size + expanded.length}); maximum is ${MAX_TOTAL_ROLES}`);
  }
  return expanded;
}

function uniqueTerminalName(prefix, id, usedNames) {
  const raw = `${prefix}${id}`;
  if (raw.length <= 32 && !usedNames.has(raw)) {
    usedNames.add(raw);
    return raw;
  }
  const digest = createHash('sha256').update(id).digest('hex');
  for (let n = 0; n < 16; n++) {
    const suffix = n === 0 ? digest.slice(0, 4) : `${digest.slice(0, 3)}${n.toString(16)}`;
    const candidate = `${raw.slice(0, 27)}-${suffix}`;
    if (!usedNames.has(candidate)) {
      usedNames.add(candidate);
      return candidate;
    }
  }
  throw new CliError(`Could not generate unique terminal name for ${id}`);
}

export function planTerminal(row, label, { runId, id, projectRoot, parent, usedNames = new Set() }, extra = {}) {
  const cwd = extra.cwd ?? (label === serverLabel ? resolve(projectRoot, row.cwd) : projectRoot);
  const labels = { [runLabel]: runId, [presetLabel]: id, [label]: row.id, [cwdLabel]: projectRoot };
  if (parent !== null) labels[parentLabel] = parent;
  const name = uniqueTerminalName(`${runId}${label === serverLabel ? '--' : '-'}`, row.id, usedNames);
  const plan = {
    id: row.id, address: null, name, command: null, cwd, labels, reason: row.routeError ?? null,
    ...(extra.worktree ? { worktree: extra.worktree } : {}),
    ...(extra.port ? { port: extra.port } : {}),
    ...(extra.forRole ? { forRole: extra.forRole } : {}),
    ...(extra.extraEnv ? { extraEnv: extra.extraEnv } : {}),
    ...(extra.rawExe ? { rawExe: extra.rawExe } : {}),
  };
  if (plan.reason) return plan;
  const [exe, ...rawArgs] = row.command;
  const args = extra.port ? rawArgs.map(arg => arg.replaceAll('{port}', String(extra.port))) : [...rawArgs];
  const end = args.indexOf('--');
  if (basename(exe) === 'codex' && !args.slice(0, end === -1 ? args.length : end).includes('--no-daemon')) args.unshift('--no-daemon');
  plan.command = [exe, ...args];
  plan.rawExe = exe;
  try { plan.command[0] = resolveExecutable(exe, extra.resolveCwd ?? cwd); } catch (error) { plan.reason = messageOf(error); }
  return plan;
}

// Only opt-in brief entries probe the checkout. Never run a project's scripts at launch.
async function briefTools(tools, cwd) {
  if (!tools.includes('@review-tools') && !tools.includes('@project-checks')) return tools;
  const available = name => {
    try { return resolveExecutable(name, cwd, { skipShellProbe: true }); }
    catch { return null; }
  };
  const file = path => stat(path).then(s => s.isFile(), () => false);
  const review = [], checks = [];
  if (tools.includes('@review-tools')) {
    const rg = available('rg');
    if (rg) review.push('텍스트는 rg -n, 원문은 해당 범위만 읽는다.');
    if (rg && available('ast-grep')) {
      // Respect ignore files, limit traversal and skip the hint on timeout or scan failure.
      const sources = await exec(rg, ['--files', '--max-depth', '4', '-g',
        '*.{js,jsx,mjs,cjs,ts,tsx,mts,cts,rs,go,py,rb,java,kt,cs,c,cpp,h,swift,php}'],
        { cwd, timeout: 1000 }).catch(() => null);
      if (sources?.stdout) {
        const compact = available('jq') ? ` --json=stream | jq -r '"\\(.file):\\(.range.start.line+1)"'` : '';
        review.push(`구조 검색: ast-grep run -p 'fn($A, $B)' <dir>${compact} (직접 호출 예시, 이름·인자 수 조정).`);
      }
    }
    if (await file(join(cwd, '.codegraph/codegraph.db')) && available('codegraph')) {
      review.push('호출 관계: codegraph context --no-code -n 8 <symbol>.');
    }
  }
  if (tools.includes('@project-checks')) {
    const helper = join(getPresetsDir(), '_check.mjs');
    if (await file(helper) && available('node')) {
      checks.push(`긴 검사는 node ${JSON.stringify(helper)} <exe> [args…]로 한 번만 실행. 종료 코드와 로그 경로를 넘기고 실패 구간만 읽는다.`);
    }
    const manifest = join(cwd, 'package.json');
    if (await file(manifest)) {
      const scripts = (await readJson(manifest).catch(() => null))?.scripts;
      const names = ['lint', 'typecheck', 'type-check', 'knip', 'oxlint', 'test'].filter(k => typeof scripts?.[k] === 'string');
      if (names.length) checks.push(`package.json: ${names.join(', ')} 중 변경에 필요한 검사만 선택.`);
    }
  }
  return tools.flatMap(t => t === '@review-tools' ? review : t === '@project-checks' ? checks : [t]);
}

export async function writeBrief(role, plan, snapshot, overlayDir, task, parent = null, { projectRoot = plan.cwd, roleServers = [], preset = null, continuation = null, facts = [], waivers = [] } = {}) {
  const runId = plan.labels[runLabel];
  const list = (label, values) => values.length ? `\n## ${label}\n${values.map(value => `- ${value}`).join('\n')}\n` : '';
  const trimmedTask = task.trim();
  const taskSection = trimmedTask || `Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}. Read this brief and any project overlay files so you are ready, then wait without reporting a missing task.`;
  const resolvedSkills = await Promise.all((role.skills ?? []).map(async name => {
    const skillFile = await resolveSkillPath(name, projectRoot);
    if (!skillFile) process.stderr.write(`Warning: skill "${name}" for role ${role.id} not found in standard skill roots\n`);
    return skillFile ? `${name} -> ${skillFile}` : name;
  }));
  const userToolsFile = toolsPath();
  const hasUserTools = Boolean(await statFile(userToolsFile));
  const overlayScripts = await listOverlayTools(overlayDir);
  const sourceOverlayDir = role.sourcePreset ? overlayPath(projectRoot, role.sourcePreset) : null;
  // A project writes only the docs it has content for, so list the ones that exist.
  const overlayDocs = [
    join(overlayDir, 'shared.md'),
    join(overlayDir, 'roles', `${role.templateId ?? role.id}.md`),
    ...(sourceOverlayDir ? [
      join(sourceOverlayDir, 'shared.md'),
      join(sourceOverlayDir, 'roles', `${role.sourceRole ?? role.id}.md`),
    ] : []),
    join(overlayDir, 'tools/README.md'),
  ];
  const existingDocs = (await Promise.all(overlayDocs.map(async file => await statFile(file).catch(() => false) ? file : null))).filter(Boolean);
  const contextFiles = [
    ...(hasUserTools ? [`${userToolsFile} (global CLI playbook)`] : []),
    ...existingDocs,
    ...overlayScripts.map(file => `${file} (helper script)`),
  ];
  const serverLines = roleServers.map(srv => {
    const urlPart = srv.urls?.length ? srv.urls.join(', ') : (srv.port ? `http://127.0.0.1:${srv.port}` : '(discover via hj-team servers)');
    const portPart = srv.port ? `PORT=${srv.port}, ` : '';
    return `${srv.id}: ${urlPart} (${portPart}cwd=${srv.cwd})`;
  });
  const workspaceMeta = plan.worktree
    ? `Worktree: ${plan.cwd}\nMain checkout: ${projectRoot}\n`
    : `Project: ${plan.cwd}\n`;
  const modeLine = role.readOnly
    ? 'Read-only (inspect/report; do not edit project files).'
    : 'Writable (keep edits within task scope).';
  const residentLine = `Resident until \`hj-team stop ${runId}\`${parent ? ` or parent (${parent}) closes` : ''} — stay alive after reporting.`;
  let continuationSection = '';
  if (continuation) {
    const isRefresh = continuation.mode === 'refresh';
    const cLines = isRefresh
      ? [
        '\n## Clean Context Refresh (from PO)',
        `Fresh \`${role.id}\` session replacing prior context (${continuation.fromLabel === continuation.toLabel ? continuation.toLabel : `${continuation.fromLabel} -> ${continuation.toLabel}`}${continuation.reason ? `; ${continuation.reason}` : ''}). Rely only on this brief, PO context below, and current workspace files.`,
      ]
      : [
        '\n## Continuation (Model Fallback)',
        `Replacing \`${role.id}\` after model limit/fallback (${continuation.fromLabel} -> ${continuation.toLabel}${continuation.reason ? `; ${continuation.reason}` : ''}). Continue from existing workspace edits and artifacts.`,
      ];
    if (continuation.note) cLines.push(`- Note: ${continuation.note}`);
    if (continuation.contextFile) cLines.push(`- Curated context file: ${continuation.contextFile}`);
    if (continuation.curatedContext) {
      cLines.push('', '### Curated Context from PO', continuation.curatedContext, '');
    }
    if (continuation.handoffPath) cLines.push(`- Previous session tail transcript: ${continuation.handoffPath}`);
    if (continuation.dirtyFiles?.length) {
      cLines.push('- Uncommitted workspace changes:');
      for (const line of continuation.dirtyFiles) cLines.push(`  - \`${line}\``);
    }
    if (continuation.activeSlices?.length) {
      cLines.push('- Active slice(s):');
      for (const s of continuation.activeSlices) {
        const failInfo = Object.entries(s.verdicts ?? {}).filter(([, v]) => v?.verdict === 'fail').map(([by, v]) => `${by}: ${v.summary}`).join('; ');
        cLines.push(`  - \`${s.id}\` (${s.phase}${s.round ? ` r${s.round}` : ''}): ${s.summary}${s.accept ? ` | accept: ${s.accept}` : ''}${s.input ? ` | input: ${s.input}` : ''}${failInfo ? ` | fix: ${failInfo}` : ''}`);
      }
    }
    if (continuation.pendingReviews?.length) {
      cLines.push('- Pending review slice(s):');
      for (const s of continuation.pendingReviews) {
        cLines.push(`  - \`${s.id}\` r${s.round} from \`${s.owner}\`: ${s.summary}${s.accept ? ` | accept: ${s.accept}` : ''}${s.url ? ` | preview: ${s.url}` : ''}${s.diff ? ` | diff: ${s.diff}` : ''}${s.artifact ? ` | artifact: ${s.artifact}` : ''} | \`hj-team send ${s.owner} "<verdict + evidence>" --run ${runId} --slice ${s.id} --verdict pass|fail\``);
      }
    }
    if (continuation.queuedSlices?.length) {
      cLines.push(`- Queued behind active slice: ${continuation.queuedSlices.map(s => `${s.id} (${s.summary})`).join(', ')} (auto-dequeued on \`hj-team ready\`).`);
    }
    if (continuation.lastDirective) {
      cLines.push(`- Last directive: ${continuation.lastDirective}`);
    }
    continuationSection = `${cLines.join('\n')}\n`;
  }
  const sliceWorkflow = isLooperRole(role)
    ? [
      '\n## Looper workflow (Team Lead · System Optimizer)',
      `- Follow the \`looper\` skill: run 1 hands-on cycle on launch, \`[wave-tick]\`, or PO directive (stand by if healthy; no polling loops).`,
      `- Low-token scan: \`hj-team meta-audit ${runId}\` · \`hj-team meta-sweep --cwd ${projectRoot}\` · \`hj-team status ${runId} --light --open\` · \`hj-team meta-ledger list --cwd ${projectRoot} --limit 5\`.`,
      `- Record & report: log \`pending\` intent, then \`keep\`/\`revert\` with \`--before\`/\`--after\` via \`hj-team meta-ledger\`; silent progress via \`hj-team report\`, wave/meta findings via \`hj-team send parent --kind result\`.`,
      `- Tracked slices (\`[parent/handoff S<n>]\`): finish via \`hj-team ready S<n> "<before -> after>" --no-preview [--verifiers <role>] --run ${runId}\`.`,
    ].join('\n') + '\n'
    : !role.verify
      ? [
        '\n## Async slice workflow',
        `- \`[parent/handoff S<n>]\` gives one slice + \`accept:\` check${role.after?.length ? ' (+ `input:` from upstream)' : ''}.`,
        ...(role.readOnly
          ? [`- Write your artifact to \`out:\` (outside checkout), then run \`hj-team ready S<n> "<summary>" --artifact <path> --next-accept "<downstream check>" --run ${runId}\`.`]
          : [
            `- Execution: DRY; existing checks first; fix minor errors forward; escalate out-of-scope to PO; encode repeated catches in checks/lint.`,
            `- Verify${!plan.worktree ? ' (concurrent shared: isolate build dir)' : ''}, then run \`hj-team ready S<n> "<route & how to verify>" --run ${runId}${!plan.worktree ? ' [-- <pathspec>...]' : ''}\` (\`--no-preview\`, \`--artifact <path>\`, \`--next-accept "<check>"\`).`,
          ]),
        `- \`hj-team ready\` snapshots diffs/artifacts, auto-routes to reviewers/downstream, and prints your next queued slice.`,
        `- On \`[review S<n> fail ← <role>]\`, fix and re-run \`hj-team ready S<n> "<what changed>" --run ${runId}\`.`,
      ].join('\n') + '\n'
      : [
        '\n## Async verification workflow',
        `- On \`[S<n> r<k> ← <author>]\`, verify against \`accept:\`, \`preview:\`, \`diff:\`, \`artifact:\`.`,
        `- Reply per slice: \`hj-team send <author> "<verdict + evidence>" --run ${runId} --slice S<n> --verdict pass|fail\` (immediate; CLI settles to parent).`,
        `- Stopping rule: \`fail\` ONLY for blocking bugs (functionality, stability, security, \`accept:\`, missing required checks); else \`--verdict pass\` immediately (non-blocking suggestions: <=2 lines in PASS).`,
        `- Format: PASS = 1-line evidence; FAIL = severity-ordered \`file:line\`, repro, impact, fix (link long logs); skip redundant tests. Use \`--human\` only for external gates (auth/SSO/secrets/OS).`,
      ].join('\n') + '\n';
  const pairLines = [];
  const tplId = role.templateId ?? role.id;
  const anchorId = pairAnchorOf(role);
  if (anchorId) {
    const partnerInst = pairedInstanceId(anchorId, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: ${role.verify ? `review ONLY \`${partnerInst}\`'s slices.` : `take over ONLY \`${partnerInst}\`'s slices.`}`);
  }
  const bundle = pairBundleOf(role);
  if (bundle) {
    const peers = (preset?.roles ?? [])
      .filter(r => r.id !== tplId && pairBundleOf(r) === bundle)
      .map(r => `\`${pairedInstanceId(r.id, tplId, role.id)}\``);
    if (peers.length) {
      pairLines.push(`Peer 1:1 bundle \`${bundle}\`: co-scaled with ${peers.join(', ')}.`);
    }
  }
  for (const child of (preset?.roles ?? []).filter(r => pairAnchorOf(r) === tplId)) {
    const partnerInst = pairedInstanceId(child.id, tplId, role.id);
    pairLines.push(`Paired 1:1 with \`${partnerInst}\`: \`hj-team ready\` routes ONLY to \`${partnerInst}\`.`);
  }
  const pairSection = pairLines.length ? `\n## 1:1 Pair\n${pairLines.map(l => `- ${l}`).join('\n')}\n` : '';
  const isAdvisorRole = tplId === 'advisor' || role.id === 'advisor';
  const decisionLine = isAdvisorRole
    ? `- Decisions (advisor): you own imp 4–8 (0–3 PO, 9–10 user via PO). Log each decision you settle once via \`hj-team decision log "<topic>" --importance <4-8> --decision "<chosen>" --why "<reason>" --run ${runId}\`.\n`
    : `- Decisions: settle imp 0–2 internal details yourself; escalate imp ≥3 choices via \`hj-team send parent "<topic>" --kind ask --run ${runId}\`.\n`;
  // Prefix-cache friendly ordering (RelayCaching / SwarmKV / Prompt Cache best practice):
  // Immutable role/project prefix comes FIRST so every slice & refresh shares the identical KV prefix;
  // dynamic run facts, waivers, continuation, and current task come LAST.
  const factsLines = (facts ?? []).filter(f => f.active !== false).map(f => `${f.id}${f.key ? ` [${f.key}]` : ''}${f.scope ? ` (${f.scope})` : ''}: ${oneLine(f.summary)}`);
  const waiverLines = (waivers ?? []).filter(w => w.active !== false).map(w => `${w.id} (${w.ownerSlice ?? 'run'}): \`${w.pattern}\` — ${oneLine(w.reason)}`);
  const brief = `# ${role.title} (${role.id})\n\nRun: ${runId}\n${workspaceMeta}Preset snapshot: ${snapshot}\nMode: ${modeLine}\nLifecycle: ${residentLine}\n`
    + `\n## Role instructions\n${role.instructions}\n`
    + pairSection
    + sliceWorkflow
    + list('Servers', serverLines)
    + list('Tools', await briefTools(role.tools ?? [], plan.cwd))
    + list('Skills', resolvedSkills)
    + list('Ownership', role.owns)
    + list('Talks to', role.talksTo) + list('Checkpoints', role.checkpoints)
    + list('Context files', contextFiles)
    + `\n## Coordination\n- Quiet work: message peers only if blocked/accelerating (no pure ACK); silent progress: \`hj-team report "<note>" --run ${runId}\`.\n`
    + `- Send: \`hj-team send <role|parent> "<summary>" --run ${runId} --kind <handoff|result|review|blocked|ask>\` · Board: \`hj-team board ${runId} --json\` · URLs: \`hj-team servers --run ${runId}\`.\n`
    + `- ${HUMAN_POLICY}\n` + decisionLine
    + list('Verified Run Facts', factsLines)
    + list('Active Gate Waivers', waiverLines)
    + continuationSection
    + `\n## Task\n${taskSection}\n`;
  await writeFile(plan.briefPath, brief, { flag: 'wx', mode: 0o600 });
}

export async function waitForServers(plans, root) {
  const pending = new Map(plans.filter(plan => plan.address && !plan.reason).map(plan => [plan.address, plan]));
  if (!pending.size) return;
  const deadline = Date.now() + 15000;
  const timer = new AbortController();
  const expired = delay(15000, null, { signal: timer.signal });
  let scanFailure;
  try {
    while (pending.size && Date.now() < deadline) {
      const result = await Promise.race([
        listTerminals().then(terminals => scanServers(terminals, { runId: plans[0].labels[runLabel], raw: true }))
          .catch(error => ({ error })),
        expired,
      ]);
      if (result === null) break;
      if (result.error) {
        scanFailure = `server scan failed: ${oneLine(messageOf(result.error))}`;
        break;
      }
      for (const [address, plan] of pending) {
        if (result.listenersByTerminal[address]?.length) {
          plan.ready = true;
          plan.urls = result.byTerminal[address]?.map(row => row.url) ?? [];
          pending.delete(address);
        }
      }
      if (pending.size) await delay(Math.max(0, Math.min(500, deadline - Date.now())));
    }
  } finally {
    timer.abort();
  }
  for (const plan of pending.values()) {
    plan.reason = scanFailure ?? 'no listening socket found';
    process.stderr.write(`Warning: ${plan.name} (${root}): ${plan.reason}\n`);
  }
}

export function routeTargets(preset, authorId, liveIds = new Set()) {
  const roles = preset?.roles ?? [];
  const presetIds = new Set(roles.map(r => r.id));
  const authorSpec = findRoleSpec(preset, authorId);
  const authorTemplateId = authorSpec?.id ?? authorId;
  const authorOrd = roleOrdinal(authorTemplateId, authorId);
  const reviewers = [];
  const missingReviewers = [];
  const reviewsAuthor = spec => {
    const eff = effAfter(spec, presetIds);
    if (isLooperRole(authorSpec)) return eff.includes(authorTemplateId);
    return eff.length > 0 ? eff.includes(authorTemplateId) : !authorSpec?.readOnly;
  };
  const liveReviewerSpecs = new Set();
  for (const rid of [...liveIds].sort()) {
    if (rid === authorId) continue;
    const spec = findRoleSpec(preset, rid);
    if (!spec?.verify) continue;
    if (!reviewsAuthor(spec)) continue;
    liveReviewerSpecs.add(spec.id);
    if (spec.paired) {
      const revOrd = roleOrdinal(spec.id, rid);
      if (revOrd !== null && authorOrd !== null && revOrd === authorOrd) reviewers.push(rid);
    } else {
      reviewers.push(rid);
    }
  }
  for (const spec of roles) {
    if (!spec.verify || !spec.paired || pairAnchorOf(spec) !== authorTemplateId) continue;
    const expectedId = pairedInstanceId(spec.id, authorTemplateId, authorId);
    const hasPairedLive = [...liveIds].some(rid => roleOrdinal(spec.id, rid) === authorOrd);
    if (!hasPairedLive) missingReviewers.push(expectedId);
  }
  // Shared verify roles the preset points at this author but that are not running. Empty together
  // with the lists above means no role in the preset ever reviews this author.
  const absentReviewers = roles
    .filter(spec => spec.verify && !spec.paired && spec.id !== authorTemplateId && reviewsAuthor(spec) && !liveReviewerSpecs.has(spec.id))
    .map(spec => spec.id);
  const liveTakers = [];
  const missingTakers = [];
  const reporters = [];
  // Live analysis roles take over along the run's default workflow, not only along `after`.
  const { intakeAfter } = runWorkflow(preset, liveIds);
  for (const spec of roles) {
    if (spec.verify || spec.id === authorTemplateId || isLooperRole(spec)) continue;
    if (isReportRole(spec)) {
      const liveInstances = (isReportRole(authorSpec) || isLooperRole(authorSpec)) ? [] : [...liveIds].filter(id => findRoleSpec(preset, id)?.id === spec.id).sort();
      if (liveInstances.length) reporters.push({ spec, liveInstances });
      continue;
    }
    const eff = intakeAfter.get(spec.id) ?? effAfter(spec, presetIds);
    if (!eff.includes(authorTemplateId)) continue;
    const liveInstances = [...liveIds]
      .filter(id => {
        if (id === authorId) return false;
        const ord = roleOrdinal(spec.id, id);
        if (ord === null || (ord !== 1 && !spec.scalable)) return false;
        if (spec.paired) return authorOrd !== null && ord === authorOrd;
        return true;
      })
      .sort();
    if (liveInstances.length) liveTakers.push({ spec, liveInstances });
    else missingTakers.push(spec.paired ? pairedInstanceId(spec.id, authorTemplateId, authorId) : spec.id);
  }
  return { reviewers, missingReviewers, absentReviewers, liveTakers, missingTakers, reporters };
}

export function describePresetFlow(roles = []) {
  const allIds = new Set(roles.map(r => r.id));
  const byId = new Map(roles.map(r => [r.id, r]));
  const reporters = roles.filter(isReportRole).map(r => r.id);
  const loopers = roles.filter(isLooperRole).map(r => r.id);
  const workRoles = roles.filter(r => !r.verify && !isReportRole(r) && !isLooperRole(r));
  const reviewersOf = id => {
    const spec = byId.get(id);
    return roles
      .filter(r => r.verify && r.id !== id)
      .filter(r => {
        const eff = effAfter(r, allIds);
        if (isLooperRole(spec)) return eff.includes(id);
        return eff.length > 0 ? eff.includes(id) : !spec?.readOnly;
      });
  };
  const takersOf = id => workRoles.filter(r => r.id !== id && effAfter(r, allIds).includes(id));
  const hasUpstream = id => effAfter(byId.get(id), allIds).length > 0;
  const chains = [];
  const loose = [];
  const roots = workRoles.filter(r => !hasUpstream(r.id));
  const visited = new Set();
  const formatNode = id => {
    const spec = byId.get(id);
    const revs = reviewersOf(id);
    if (!revs.length) return id;
    const labels = revs.map(r => (r.paired ? `1:1 ${r.id}` : spec?.scalable ? `N:1 ${r.id}` : r.id));
    return `${id} [${labels.join(' · ')}]`;
  };
  function walk(id, prefix) {
    visited.add(id);
    const nodeText = formatNode(id);
    const nexts = takersOf(id);
    const hasRevs = reviewersOf(id).length > 0;
    const cur = prefix ? `${prefix}${nodeText}` : nodeText;
    if (!nexts.length) {
      if (prefix || hasRevs) chains.push(cur);
      else loose.push(id);
      return;
    }
    for (const nxt of nexts) {
      const arrow = nxt.paired ? (hasRevs ? ' ✓1:1→ ' : ' 1:1→ ') : (hasRevs ? ' ✓→ ' : ' → ');
      walk(nxt.id, `${cur}${arrow}`);
    }
  }
  for (const r of roots) walk(r.id, '');
  for (const r of workRoles) if (!visited.has(r.id)) walk(r.id, '');
  return { chains, loose, reporters, ...(loopers.length ? { loopers } : {}) };
}

// Every launched role has a place in the default workflow, so the PO never treats a role it was
// given as optional. Pass the launched roles; `presetIds` keeps explicit `after` edges to roles that
// are not launched. Read-only roles that no `after` connects form the analysis stage, in preset
// order: new work starts at the first one (`head`), or, when the pipeline opens with a read-only
// lead such as an investigator, it follows that lead. Each analysis role passes its result to the
// next, and the last returns to the PO, who splits it into slices for the `entry` roles. A report
// role closes every finished slice.
export function defaultWorkflow(roles = [], presetIds = null) {
  const flow = describePresetFlow(roles);
  const byId = new Map(roles.map(r => [r.id, r]));
  const ids = presetIds ?? new Set(byId.keys());
  const intake = flow.loose.filter(id => {
    const spec = byId.get(id);
    return spec.readOnly && !spec.adhoc && !pairBundleOf(spec) && effAfter(spec, ids).length === 0;
  });
  const liveIds = new Set(byId.keys());
  const build = roles.filter(r => !r.verify && !isReportRole(r) && !isLooperRole(r) && !intake.includes(r.id));
  const entry = build.filter(r => effAfter(r, liveIds).length === 0).map(r => r.id);
  const leads = entry.filter(id => byId.get(id).readOnly && build.some(r => r.id !== id && effAfter(r, liveIds).includes(id)));
  const intakeAfter = new Map(intake.map((id, i) => [id, i ? [intake[i - 1]] : leads]));
  return {
    chains: flow.chains,
    loose: flow.loose.filter(id => !intake.includes(id)),
    reporters: flow.reporters,
    ...(flow.loopers?.length ? { loopers: flow.loopers } : {}),
    intake,
    intakeAfter,
    head: intake.length && !leads.length ? intake[0] : null,
    leads,
    entry,
  };
}

// The default workflow over the run's live role instances.
export function runWorkflow(preset, liveIds) {
  const templateOf = id => (preset?.roles ? findRoleSpec(preset, id)?.id : undefined);
  const liveTemplates = new Set([...liveIds].map(templateOf).filter(Boolean));
  const roles = (preset?.roles ?? []).filter(r => liveTemplates.has(r.id));
  const wf = defaultWorkflow(roles, new Set((preset?.roles ?? []).map(r => r.id)));
  const instancesOf = tid => [...liveIds].filter(id => templateOf(id) === tid).sort();
  return { ...wf, instancesOf, entryInstances: wf.entry.flatMap(instancesOf) };
}

// PO-facing lines for the run's default workflow.
export function workflowLines(wf) {
  const path = wf.intake.join(' → ');
  return [
    ...(wf.head ? [`- New work → ${path} → you: split the result into slices for ${wf.entryInstances.join(', ') || 'a writer you add'} with \`--upstream S<n>\``] : []),
    ...wf.chains.map(c => `- ${c}`),
    ...(wf.intake.length && !wf.head ? [`- ${wf.leads.join(', ')} ready → ${path} (beside the pipeline) → you`] : []),
    ...(wf.loose.length ? [`- Also takes slices: ${wf.loose.join(', ')}`] : []),
    ...(wf.reporters.length ? [`- Every finished slice ⇒ ${wf.reporters.join(', ')} (auto report)`] : []),
    ...(wf.loopers?.length ? [`- Continuous optimization loop: ${wf.loopers.join(', ')} (hands-on bottleneck scan, fix, guardrail & SIM ledger)`] : []),
  ];
}

// PO rule for the start of new work: the analysis head when there is one, else the writers.
export function intakeRule(wf, runId, writerExample) {
  if (!wf.head) return null;
  const rest = wf.intake.slice(1);
  return `New work starts at \`${wf.head}\`: send each new user request to \`${wf.head}\` first with \`hj-team send ${wf.head} "<request>" --accept "<what the analysis must settle>" --run ${runId}\`. ${rest.length ? `Its result passes to ${rest.join(' → ')} automatically, and the last result` : 'Its result'} comes back to you; split it into small, verifiable slices for ${wf.entryInstances.join(', ') || writerExample} with \`hj-team send ${writerExample} "<slice goal>" --accept "<observable check>" --upstream S<n> --run ${runId}\`.`;
}

export function pairRelation(preset, aId, bId) {
  const aSpec = findRoleSpec(preset, aId);
  const bSpec = findRoleSpec(preset, bId);
  if (!aSpec || !bSpec || aSpec.id === bSpec.id) return null;
  if (pairAnchorOf(aSpec) === bSpec.id || pairAnchorOf(bSpec) === aSpec.id
    || (pairBundleOf(aSpec) && pairBundleOf(aSpec) === pairBundleOf(bSpec))) {
    const aOrd = roleOrdinal(aSpec.id, aId), bOrd = roleOrdinal(bSpec.id, bId);
    return { matched: aOrd !== null && bOrd !== null && aOrd === bOrd, expectedForA: pairedInstanceId(bSpec.id, aSpec.id, aId) };
  }
  return null;
}

export function isAfterConnected(preset, fromId, toId) {
  const presetIds = new Set((preset?.roles ?? []).map(r => r.id));
  const fromSpec = findRoleSpec(preset, fromId);
  const toSpec = findRoleSpec(preset, toId);
  if (!fromSpec || !toSpec) return false;
  const pair = pairRelation(preset, fromId, toId);
  if (pair) return pair.matched;
  return effAfter(fromSpec, presetIds).includes(toSpec.id) || effAfter(toSpec, presetIds).includes(fromSpec.id);
}

async function totalPathBytes(target) {
  const st = await stat(target);
  if (st.isFile()) return st.size;
  if (!st.isDirectory()) return 0;
  let sum = 0;
  for (const name of await readdir(target)) {
    sum += await totalPathBytes(join(target, name));
    if (sum > MAX_ARTIFACT_BYTES) return sum;
  }
  return sum;
}

export async function snapshotArtifact(srcPath, destDir, cwd) {
  const resolved = isAbsolute(srcPath) ? srcPath : resolve(cwd, srcPath);
  let st;
  try { st = await stat(resolved); } catch {
    throw new CliError(`Artifact not found: ${resolved}`);
  }
  const bytes = await totalPathBytes(resolved);
  if (bytes === 0) throw new CliError(`Artifact is empty: ${resolved}`);
  if (bytes > MAX_ARTIFACT_BYTES) throw new CliError(`Artifact exceeds 5MB limit (${bytes} bytes): ${resolved}`);
  await mkdir(destDir, { recursive: true });
  const dest = join(destDir, basename(resolved));
  await cp(resolved, dest, { recursive: true });
  return dest;
}

export function pickTakerInstance(liveInstances, slices) {
  const activeCount = id => slices.filter(s => s.owner === id && s.state === 'active').length;
  const queuedCount = id => slices.filter(s => s.owner === id && s.state === 'queued').length;
  return [...liveInstances].sort((a, b) =>
    activeCount(a) - activeCount(b) || queuedCount(a) - queuedCount(b) || a.localeCompare(b))[0];
}

export function buildSliceHandoffText({ sliceId, summary, accept, runId, runDir, roleSpec, artifact, input, hasTakers }) {
  const parts = [`[parent/handoff ${sliceId}] ${summary}`];
  if (artifact) parts.push(`(artifact: ${artifact})`);
  if (input) parts.push(`| input: ${input}`);
  parts.push(`| accept: ${accept}`);
  const nextAcceptFlag = hasTakers ? ' --next-accept "<downstream check>"' : '';
  if (roleSpec?.readOnly) {
    const outPath = join(runDir, 'slices', sliceId, 'output.md');
    parts.push(`| out: ${outPath} (outside project checkout)`);
    parts.push(`| When done: hj-team ready ${sliceId} "<summary>" --artifact ${outPath}${nextAcceptFlag} --run ${runId} (do not report to parent first)`);
  } else {
    parts.push(`| When done: hj-team ready ${sliceId} "<route & how to verify>"${nextAcceptFlag} --run ${runId} (do not report to parent first)`);
  }
  return parts.join(' ');
}

function canonicalPath(path) {
  const abs = resolve(path);
  try { return realpathSync(abs); } catch { return abs; }
}

function isSameOrChildPath(candidate, base) {
  return candidate === base || candidate.startsWith(`${base}${sep}`);
}

export function isRuntimeWorktree(spec, cwd, projectRoot, { runId = null, instanceId = null } = {}) {
  if (!spec?.worktree || !cwd) return false;
  const normCwd = canonicalPath(cwd);
  if (projectRoot && isSameOrChildPath(normCwd, canonicalPath(projectRoot))) return false;
  if (runId && instanceId) {
    return isSameOrChildPath(normCwd, canonicalPath(worktreePath(runId, instanceId)));
  }
  return Boolean(projectRoot);
}

export function formatRoleHint(spec) {
  const parts = [spec?.title ?? ''];
  if (spec?.verify) parts.push('verify');
  if (spec?.readOnly) parts.push('read-only');
  if (spec?.worktree) parts.push('worktree');
  if (spec?.owns?.length) parts.push(`owns ${spec.owns.join(', ')}`);
  const anchor = pairAnchorOf(spec);
  if (anchor) parts.push(`1:1 ↔ ${anchor}`);
  else if (spec?.scalable) parts.push('scalable');
  return parts.filter(Boolean).join(' · ');
}

export function buildPoNextHint({ runId, writers = [], verifiers = [], head = null }) {
  const writer = writers[0] ?? '<role>';
  const verifyPart = verifiers.length
    ? `Auto-routes on \`ready\` to ${verifiers.join(', ')} (no relay).`
    : `Inspect \`hj-team status ${runId}\`.`;
  const startPart = head
    ? `send new work to ${head} first (\`hj-team send ${head} "<req>" --accept "<check>" --run ${runId}\`), then \`hj-team send ${writer} "<goal>" --accept "<check>" --upstream S<n> --run ${runId}\``
    : `dispatch slices via \`hj-team send ${writer} "<goal>" --accept "<check>" --run ${runId}\``;
  return `Next (#${runId}): ${startPart}. ${verifyPart}`;
}

// PO rule for the run's live report roles; empty when none is live, so a run without a reporter
// says nothing about reports.
export function reportRule(reporters, runId) {
  if (!reporters.length) return '';
  const r = reporters[0];
  return `Reports go to ${reporters.join(', ')} without asking: every finished slice auto-routes to ${r}; include its ready link in your user update. For decision/flow explanations or screenshots, send to ${r} via \`hj-team send ${r} "<goal>" --accept "<check>" --run ${runId}\`.`;
}

// The role the PO's slice examples name: a live non-adhoc preset writer outside the analysis stage,
// falling back to any writable role, or in an all-read-only pipeline its first work role.
export function sliceExampleRole(wf, activeRoles) {
  const stage = new Set(wf.intake.flatMap(tid => wf.instancesOf(tid)));
  const byId = new Map(activeRoles.map(r => [r.id, r]));
  const work = [...wf.entryInstances, ...[...byId.keys()].sort()]
    .filter(id => byId.has(id) && !stage.has(id) && !byId.get(id).verify && !isReportRole(byId.get(id)) && !isLooperRole(byId.get(id)) && (byId.get(id).templateId ?? id) !== 'advisor');
  return work.find(id => !byId.get(id).readOnly && !byId.get(id).adhoc)
    ?? work.find(id => !byId.get(id).readOnly)
    ?? work[0]
    ?? (activeRoles.length === 1 ? activeRoles[0].id : null);
}

export function runPoProtocol(preset, meta) {
  return meta?.selectedRolesOnly
    ? 'Selected roles only. Use the active roster. Do not add, spawn, or scale roles unless the user explicitly requests it. Model fallback replaces only the same role.'
    : preset.po;
}

export async function writePoGuide(runDir, { runId, preset, activeRoles, verifyRoles, servers, otherPresetRoles = [], meta }) {
  const { modelPool, selectedRolesOnly } = meta;
  const dynamicModels = meta.dynamicModels !== false;
  const protocol = runPoProtocol(preset, meta);
  const reporters = activeRoles.filter(isReportRole).map(r => r.id);
  const loopers = activeRoles.filter(isLooperRole).map(r => r.id);
  const verifiers = verifyRoles.map(r => r.id);
  const wf = runWorkflow(preset, new Set(activeRoles.map(r => r.id)));
  const writerExample = sliceExampleRole(wf, activeRoles) ?? activeRoles[0]?.id ?? '<role>';
  const crossPresetBlock = selectedRolesOnly || !otherPresetRoles.length
    ? []
    : otherPresetRoles.length <= 6
      ? [
        '',
        '## Other Presets (`hj-team spawn --run ' + runId + ' --from <preset>.<role> --json`)',
        ...otherPresetRoles.map(r => `- \`${r.ref}\`${r.verify ? ' (verify)' : ''}: ${r.title}${r.idConflict ? ` (--id ${r.presetId}-${r.id})` : ''}`),
      ]
      : [
        '',
        '## Other Presets',
        `- ${otherPresetRoles.length} roles across ${[...new Set(otherPresetRoles.map(r => r.presetId))].join(', ')} — run \`hj-team roles\` to inspect and \`hj-team spawn --run ${runId} --from <preset>.<role> --json\` to import.`,
      ];
  const flowLines = workflowLines(wf);
  const startRule = intakeRule(wf, runId, writerExample);
  const poolDesc = [
    modelPool?.allowHarnesses?.length ? `harnesses=${modelPool.allowHarnesses.join(',')}` : null,
    modelPool?.allowModels?.length ? `models=${modelPool.allowModels.join(',')}` : null,
    modelPool?.exhaustedHarnesses?.length ? `exhaustedHarnesses=${modelPool.exhaustedHarnesses.join(',')}` : null,
    modelPool?.exhaustedModels?.length ? `exhaustedModels=${modelPool.exhaustedModels.join(',')}` : null,
  ].filter(Boolean).join(' · ');
  const hasWritableRoles = activeRoles.some(r => !r.readOnly && !r.verify);
  const hasSharedWriters = activeRoles.some(r => !r.readOnly && !r.verify && !r.worktree);
  const parallelClause = hasSharedWriters
    ? 'Fan out concurrently (shared: `--owns <globs> --strict-owns`, split wiring, isolated build dirs).'
    : hasWritableRoles
      ? 'Fan out independent work concurrently.'
      : 'Fan out independent questions concurrently.';
  const lines = [
    `# PO Guide · ${preset.name} (${preset.id}) · run #${runId}`,
    '',
    ...(flowLines.length ? ['## Default Workflow', 'Every active role has a stage here; use each without being asked.', ...flowLines, ''] : []),
    ...(protocol ? ['## Preset PO protocol', protocol, ''] : []),
    ...(dynamicModels ? [
      '## Dynamic Models (Auto-Fallback)',
      `Enabled${poolDesc ? ` (${poolDesc})` : ''}: hj-teamd handles reported quota errors. If still blocked, verify the address before \`hj-team fallback <role> --run ${runId} --json\`.`,
      '',
    ] : []),
    '## Runtime Mechanics',
    startRule
      ? `1. **New work goes through the workflow**: ${startRule} ${parallelClause}`
      : `1. **Slices**: dispatch small verifiable slices via \`hj-team send ${writerExample}\` (back-to-back slices queue automatically). ${parallelClause}`,
    `2. **Auto-routing**: \`hj-team ready\` snapshots diffs/URLs, fans out to live verifiers (${verifiers.join(', ') || 'none'}), and notifies you on \`ready\`/\`settled\` (no manual relay).`,
    selectedRolesOnly ? '3. **Resident roster**: only use the active roles below.' : `3. **Resident roster**: roles stay alive until \`hj-team stop ${runId}\`. Add via \`launch --run\`, import via \`spawn --from <preset>.<role>\`, or spawn ad-hoc only if no preset role fits.`,
    `4. **Decisions & close**: ${formatDecisionPolicyLine(activeRoles, runId, { conditional: true })} Dismiss obsolete items; only \`hj-team close\` withdraws slices.`,
    ...(reporters.length ? [`5. **Report flow**: ${reportRule(reporters, runId)}`] : []),
    ...(loopers.length ? [`${reporters.length ? 6 : 5}. **Continuous optimization (Team Lead)**: ${loopers.join(', ')} runs hands-on bottleneck scans/fixes in its worktree on launch, every 3 passed slices (\`[wave-tick]\`), or PO directive; use its meta findings to tune slices, scale, or refresh heavy roles.`] : []),
    `${5 + (reporters.length ? 1 : 0) + (loopers.length ? 1 : 0)}. **Context & compaction**: \`status\` shows \`context%/turn\` meters; reset polluted/heavy roles with \`hj-team refresh\` between waves. PO role persists across compactions (\`hj-team po-brief\` or re-read this file).`,
    '',
    '## Active Roles',
    ...(activeRoles.length ? activeRoles.map(r => `- \`${r.id}\` (${r.address}): ${formatRoleHint(r) || r.id}`) : ['- (none)']),
    ...crossPresetBlock,
    ...(servers.length ? ['', '## Servers', ...servers.map(s => `- \`${s.id}\`: ${s.urls.join(', ')}`)] : []),
    '',
    '## Commands',
    `- Slice: \`hj-team send ${writerExample} "<goal>" --accept "<check>" --run ${runId}\` · Update: \`--slice S1\` · Close: \`hj-team close S1 "<reason>" --run ${runId}\``,
    `- Context refresh: \`hj-team refresh <role> --run ${runId} --context "<brief>" [--context-file <path>] [--no-resume] --json\``,
    `- Decision log (imp ≥3): \`hj-team decision log "<topic>" --importance <3-${decisionRoutingFor(activeRoles).userMin - 1}> --decision "<chosen>" --why "<reason>" --run ${runId}\` · \`hj-team decision list --run ${runId}\``,
    `- Human queue: \`hj-team human add "<q>" --reason <reason> --while-pending <hold|proceed> --run ${runId}\` (include --context/--options/--recommend/--resume); \`human list\`, \`human resolve H1 --dismiss\``,
    `- State & ops (\`--run ${runId}\`): \`hj-team status\` · \`board\` · \`po-brief\` · \`inbox --pop\` · \`flush-po\` · \`report\` · \`lease\` · \`waive\` · \`meta-audit\` · \`meta-sweep\` · \`meta-ledger\` · \`stop\``,
    '',
  ].join('\n');
  const path = join(runDir, 'PO.md');
  await atomicWrite(path, lines, { replace: true });
  return path;
}

export async function listAllPresetRoles({ excludePresetId = null, currentPreset = null, liveRoleIds = new Set(), allTerminals = [], projectRoot = '', runId = null } = {}) {
  const { routes } = await loadRoutes().catch(() => ({ routes: {} }));
  const { presets } = await presetViews(projectRoot, routes, Boolean(projectRoot)).catch(() => ({ presets: [] }));
  const currentIds = new Set((currentPreset?.roles ?? []).map(r => r.id));
  const otherQaLive = allTerminals.some(t => t.labels?.[runLabel] && t.labels[runLabel] !== runId
    && typeof t.labels?.[roleLabel] === 'string' && t.labels[roleLabel].includes('qa'));
  const out = [];
  for (const item of presets) {
    if (item.overlay.state === 'broken' || item.id === excludePresetId) continue;
    for (const role of item.preset?.roles ?? []) {
      if (role.adhoc) continue;
      out.push({
        ref: `${item.id}.${role.id}`,
        presetId: item.id,
        presetName: item.name,
        id: role.id,
        title: role.title,
        readOnly: Boolean(role.readOnly),
        verify: Boolean(role.verify),
        scalable: Boolean(role.scalable),
        worktree: Boolean(role.worktree),
        owns: role.owns ?? [],
        skills: role.skills ?? [],
        ...(role.route ? { route: role.route } : {}),
        ...(otherQaLive && isQaRole(role) ? { busyElsewhere: true } : {}),
        ...(currentIds.has(role.id) || liveRoleIds.has(role.id) ? { idConflict: true } : {}),
      });
    }
  }
  return out;
}

export function isRoleLiveIn(role, liveRoleIds) {
  if (liveRoleIds.has(role.id)) return true;
  if (!role.scalable) return false;
  for (const id of liveRoleIds) {
    if (roleOrdinal(role.id, id) !== null) return true;
  }
  return false;
}

export function computeScalableRoles(preset, liveRoleIds, seenRoleIds, runId) {
  if (!preset?.roles) return [];
  const totalRemaining = MAX_TOTAL_ROLES - liveRoleIds.size;
  if (totalRemaining <= 0) return [];
  const out = [];
  const seenBundles = new Set();
  for (const role of preset.roles) {
    if (role.adhoc || !role.scalable || pairAnchorOf(role)) continue;
    const bundle = pairBundleOf(role);
    if (bundle) {
      if (seenBundles.has(bundle)) continue;
      seenBundles.add(bundle);
    }
    const live = [...liveRoleIds]
      .map(id => ({ id, ord: roleOrdinal(role.id, id) }))
      .filter(x => x.ord !== null)
      .sort((a, b) => a.ord - b.ord);
    if (!live.length) continue;
    const pairedChildren = preset.roles.filter(r => !r.adhoc && r.id !== role.id
      && (pairAnchorOf(r) === role.id || (bundle && pairBundleOf(r) === bundle))
      && (r.default || [...liveRoleIds].some(id => roleOrdinal(r.id, id) !== null)));
    const stepSize = 1 + pairedChildren.length;
    const remaining = Math.min(MAX_ROLE_INSTANCES - live.length, Math.floor(totalRemaining / stepSize));
    if (remaining <= 0) continue;
    const seenOrds = [...seenRoleIds].map(id => roleOrdinal(role.id, id)).filter(n => n !== null);
    const maxOrd = seenOrds.length ? Math.max(...seenOrds) : live.at(-1).ord;
    const nextOrd = maxOrd + 1;
    const pairedNext = pairedChildren.map(c => `${c.id}-${nextOrd}`);
    out.push({
      role: role.id,
      live: live.map(x => x.id),
      next: `${role.id}-${nextOrd}`,
      ...(pairedChildren.length ? { pairedRoles: pairedChildren.map(c => c.id), nextPair: [`${role.id}-${nextOrd}`, ...pairedNext] } : {}),
      remaining,
      command: `hj-team launch ${preset.id} --run ${runId} --roles ${role.id} --task "<task>" --json`,
    });
  }
  return out;
}

export function computeAvailableRoles(preset, liveRoleIds, allTerminals, runId) {
  if (!preset?.roles) return [];
  const otherQaLive = allTerminals.some(t => t.labels?.[runLabel] && t.labels[runLabel] !== runId
    && typeof t.labels?.[roleLabel] === 'string' && t.labels[roleLabel].includes('qa'));
  return preset.roles
    .filter(role => !role.adhoc && !isRoleLiveIn(role, liveRoleIds))
    .map(role => ({
      id: role.id,
      title: role.title,
      readOnly: Boolean(role.readOnly),
      verify: Boolean(role.verify),
      scalable: Boolean(role.scalable),
      ...(role.worktree ? { worktree: true } : {}),
      owns: role.owns ?? [],
      skills: role.skills ?? [],
      ...(role.route ? { route: role.route } : {}),
      ...(otherQaLive && isQaRole(role) ? { busyElsewhere: true } : {}),
    }));
}
