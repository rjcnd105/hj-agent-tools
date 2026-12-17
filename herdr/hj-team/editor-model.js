// hj-team pure domain model: editor.
import { parseCommandInput } from "./live-model.js";

export function overlayOf(item) {
  return item?.overlay ?? { state: item?.hasOverlay ? "docs" : "none", dir: item?.overlayDir ?? null, summary: null, docs: null, error: null };
}

export function overlayBadge(overlay) {
  const behind = overlay?.outdated ? " ↑" : "";
  if (overlay?.state === "docs") return { label: `docs${behind}`, tone: "muted" };
  if (overlay?.state === "config") return { label: `override ${overlay.summary?.count ?? 0}${behind}`, tone: "accent" };
  if (overlay?.state === "broken") return { label: "override ⚠", tone: "danger" };
  return null;
}

// An override version reads v<base>.<revision>: the global version it is synced with, then its own revision count.
export function overrideVersionLabel(baseVersion, version) {
  return baseVersion || version ? `v${baseVersion || "—"}.${version || "—"}` : "v—";
}

export function overlayVersionChip(overlay, globalVersion = 1) {
  if (overlay?.state !== "docs" && overlay?.state !== "config") return null;
  const label = overrideVersionLabel(overlay.baseVersion, overlay.version);
  return overlay.outdated
    ? { label, tone: "warn",
      tip: `전역 프리셋이 v${globalVersion}입니다. Update를 누르면 override 내용은 그대로 두고 v${globalVersion}.1로 맞춥니다.` }
    : { label, tone: "muted",
      tip: `전역 v${overlay.baseVersion} 기준 · 이 프로젝트 override ${overlay.version}번째 수정` };
}

export function updateProjectNoticeLines(result) {
  const stale = [...result.stale.roles.map(id => `role ${id}`), ...result.stale.servers.map(id => `server ${id}`)];
  return [
    result.changed
      ? `${overrideVersionLabel(result.previousBaseVersion, result.previousVersion)} → ${overrideVersionLabel(result.globalVersion, result.version)}`
      : `${overrideVersionLabel(result.globalVersion, result.version)} · 최신`,
    ...(stale.length ? [`전역에 없는 override: ${stale.join(", ")} · 정리하려면 hj-team update-project ${result.id} --prune`] : []),
    ...(result.orphanDocs.length ? [`역할이 없는 문서(유지): ${result.orphanDocs.join(", ")}`] : []),
  ];
}

export function overlaySummaryChips(summary, max = 6) {
  if (!summary) return [];
  const roles = summary.roles ?? {}, servers = summary.servers ?? {};
  const serverChanges = [
    ...(servers.changed ?? []).map(id => `~${id}`),
    ...(servers.added ?? []).map(id => `+${id}`),
    ...(servers.removed ?? []).map(id => `−${id}`),
  ];
  const values = [
    ...(roles.removed ?? []).map(id => `−${id}`),
    ...(roles.added ?? []).map(id => `+${id}`),
    ...(roles.changed ?? []).map(({ id, fields = [] }) => `~${id} ${fields.slice(0, 3).join(",")}${fields.length > 3 ? ",…" : ""}`),
    ...(serverChanges.length ? [`servers ${serverChanges.join(" ")}`] : []),
    ...(summary.fields ?? []),
  ];
  if (max <= 0) return [];
  return values.length <= max ? values : [...values.slice(0, max - 1), `+${values.length - max + 1}`];
}

export function overlayDocChips(docs) {
  if (!docs) return [];
  return [
    ...(docs.shared ? ["shared.md"] : []),
    ...(docs.roles?.length ? [`roles ${docs.roles.length}`] : []),
    ...(docs.tools?.length ? [`tools ${docs.tools.length}`] : []),
    ...(docs.other ? [`+${docs.other} other`] : []),
  ];
}

export function roleOverlayMark(overlay, role) {
  if (overlay?.state !== "config") return null;
  const roles = overlay.summary?.roles;
  if (roles?.added?.includes(role.id)) return { glyph: "+" };
  const changed = roles?.changed?.find(row => row.id === role.id);
  return changed ? { glyph: "~", fields: changed.fields, defaultOff: changed.fields.includes("default") && role.default === false } : null;
}

export function removedOverlayRoles(overlay) {
  return overlay?.state === "config" ? overlay.summary?.roles?.removed ?? [] : [];
}

export function defaultEditScope({ state, hasProject }) {
  return hasProject && state !== "none" ? "project" : "global";
}

export function presetSaveArgs({ scope, text, isNew, origId, origSha, overlaySha, cwd }) {
  if (scope === "project") return ["overlay", "save", origId, "--merged", "--json", text, "--cwd", cwd,
    "--expected-global-sha", origSha, ...(overlaySha ? ["--update", "--expected-sha", overlaySha] : [])];
  return ["preset", "save", "--json", text,
    ...(isNew ? [] : ["--update", "--expected-id", origId, ...(origSha ? ["--expected-sha", origSha] : [])])];
}

export function overlayRemoveArgs({ id, cwd, mode, planSha }) {
  return ["overlay", "remove", id, "--cwd", cwd, ...(mode === "config" ? ["--config-only"] : []),
    ...(planSha ? ["--yes", "--expected-plan", planSha] : []), "--json"];
}

export function sortPresets(presets, lastUsedMap = {}) {
  const lastUsed = id => Object.hasOwn(lastUsedMap, id) ? lastUsedMap[id] ?? 0 : 0;
  const rank = item => ({ config: 0, broken: 0, docs: 1, none: 2 }[overlayOf(item).state] ?? 2);
  return [...presets].sort((a, b) => rank(a) - rank(b)
    || lastUsed(b.id) - lastUsed(a.id)
    || a.name.localeCompare(b.name));
}

export function buildLaunchArgs({ presetId, cwd, parent, selectedRoles, roleCounts, task, withServers, runId, notifyParent, noPair = false, initialModel = null, allowHarnesses = null, allowModels = null, roleModels = null, dynamicModels = undefined }) {
  const roleTokens = (selectedRoles ?? []).map(id => {
    const count = Number(roleCounts?.[id] ?? 1);
    return count > 1 ? `${id}=${count}` : id;
  });
  const roleModelSpec = typeof roleModels === "string"
    ? roleModels.trim()
    : roleModels && typeof roleModels === "object"
      ? Object.entries(roleModels)
          .filter(([id, spec]) => id && spec?.key)
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([id, spec]) => `${id}=${spec.key}${spec.effort ? `@${spec.effort}` : ""}`)
          .join(",")
      : "";
  return [
    "launch", presetId, "--json", "--cwd", cwd,
    ...(runId ? ["--run", runId] : parent ? ["--parent", parent] : ["--no-parent"]),
    ...(roleTokens.length ? ["--roles", roleTokens.join(",")] : []),
    ...(task ? [`--task=${task}`] : []), ...(withServers ? ["--with-servers"] : []),
    ...(noPair ? ["--no-pair"] : []),
    ...(initialModel ? ["--initial-model", initialModel] : []),
    ...(allowHarnesses?.length ? ["--allow-harnesses", allowHarnesses.join(",")] : []),
    ...(allowModels?.length ? ["--allow-models", allowModels.join(",")] : []),
    ...(roleModelSpec ? ["--role-models", roleModelSpec] : []),
    ...(dynamicModels == null ? [] : [dynamicModels ? "--dynamic-models" : "--no-dynamic-models"]),
    ...(notifyParent ? ["--notify-parent"] : []),
  ];
}

export function newPresetSkeleton() {
  return {
    schemaVersion: 1, id: "new-team", name: "New Team", description: "", servers: [],
    roles: [{
      id: "dev", title: "Developer", command: ["pi"], default: true, readOnly: false,
      skills: [], tools: [], owns: [], talksTo: [], checkpoints: [],
      instructions: "Implement the assigned task and report the result.",
    }],
  };
}

function sameCommand(a, b) {
  return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i]);
}

export function preparePresetForEdit(globalPreset, routes = {}) {
  const autoCommands = {};
  if (!globalPreset || typeof globalPreset !== "object" || !Array.isArray(globalPreset.roles)) {
    return { doc: globalPreset, autoCommands };
  }
  const doc = {
    ...globalPreset,
    roles: globalPreset.roles.map(role => {
      if (!role || typeof role !== "object" || !role.route || Object.hasOwn(role, "command")) return role;
      const routeCmd = Object.hasOwn(routes, role.route) ? routes[role.route]?.command : null;
      if (!Array.isArray(routeCmd)) return role;
      if (typeof role.id === "string") autoCommands[role.id] = { route: role.route, command: [...routeCmd] };
      const expanded = {};
      for (const [key, value] of Object.entries(role)) {
        expanded[key] = value;
        if (key === "route") expanded.command = [...routeCmd];
      }
      return expanded;
    }),
  };
  return { doc, autoCommands };
}

export function formatCommandInput(argv) {
  if (!Array.isArray(argv)) return "";
  if (argv.some(part => /[\r\n\t]/.test(String(part)))) return JSON.stringify(argv);
  return argv.map(part => {
    const str = String(part);
    if (!str || /[\s"'\\]/.test(str)) return JSON.stringify(str);
    return str;
  }).join(" ");
}

export function splitCsv(text) {
  return String(text ?? "").split(",").map(item => item.trim()).filter(Boolean);
}

export function splitLines(text) {
  return String(text ?? "").split(/\r?\n/).map(item => item.trim()).filter(Boolean);
}

const clonePresetValue = value => value === undefined ? undefined : JSON.parse(JSON.stringify(value));

export function presetToFormDraft(preset, routes = {}) {
  const routeNames = Object.keys(routes).sort();
  const fallbackRoute = routeNames[0] ?? "";
  return {
    schemaVersion: 1,
    id: preset?.id ?? "new-team",
    name: preset?.name ?? "New Team",
    description: preset?.description ?? "",
    ...(preset?.po ? { po: preset.po } : {}),
    ...(preset?.preview ? { preview: clonePresetValue(preset.preview) } : {}),
    servers: (preset?.servers ?? []).map(srv => ({
      id: srv?.id ?? "web",
      commandText: formatCommandInput(srv?.command ?? []),
      cwd: srv?.cwd ?? ".",
    })),
    roles: (preset?.roles ?? []).map(role => {
      const hasCommand = Array.isArray(role?.command) && !role?.route;
      return {
        id: role?.id ?? "role",
        title: role?.title ?? "",
        mode: hasCommand ? "command" : "route",
        route: role?.route ?? fallbackRoute,
        commandText: formatCommandInput(role?.command ?? (role?.route && routes?.[role.route]?.command ? routes[role.route].command : [])),
        default: role?.default !== false,
        readOnly: Boolean(role?.readOnly),
        verify: Boolean(role?.verify),
        scalable: Boolean(role?.scalable),
        paired: role?.paired === true ? true : (typeof role?.paired === "string" && role.paired.trim() ? role.paired.trim() : false),
        worktree: Boolean(role?.worktree),
        ownServer: Boolean(role?.ownServer),
        skillsText: (role?.skills ?? []).join(", "),
        toolsText: (role?.tools ?? []).join("\n"),
        owns: [...(role?.owns ?? [])],
        after: [...(role?.after ?? [])],
        talksTo: [...(role?.talksTo ?? [])],
        checkpoints: [...(role?.checkpoints ?? [])],
        instructions: role?.instructions ?? "",
      };
    }),
  };
}

export function formDraftToPreset(draft) {
  const servers = (draft?.servers ?? []).map(srv => ({
    id: String(srv.id ?? "").trim(),
    command: parseCommandInput(srv.commandText),
    ...(String(srv.cwd ?? "").trim() && String(srv.cwd).trim() !== "." ? { cwd: String(srv.cwd).trim() } : {}),
  }));
  const roles = (draft?.roles ?? []).map(role => {
    const id = String(role.id ?? "").trim();
    const out = {
      id,
      title: String(role.title ?? "").trim(),
      ...(role.mode === "command"
        ? { command: parseCommandInput(role.commandText) }
        : { route: String(role.route ?? "").trim() }),
      default: Boolean(role.default),
      ...(role.readOnly || role.verify ? { readOnly: true } : {}),
      ...(role.verify ? { verify: true } : {}),
      ...(role.scalable ? { scalable: true } : {}),
      ...(role.paired === true ? { paired: true } : (typeof role.paired === "string" && role.paired.trim() ? { paired: role.paired.trim() } : {})),
      ...(role.worktree ? { worktree: true } : {}),
      ...(role.ownServer ? { ownServer: true } : {}),
    };
    const skills = splitCsv(role.skillsText);
    const tools = splitLines(role.toolsText);
    if (skills.length) out.skills = skills;
    if (tools.length) out.tools = tools;
    if (role.owns?.length) out.owns = [...role.owns];
    if (role.after?.length) out.after = [...role.after];
    if (role.talksTo?.length) out.talksTo = [...role.talksTo];
    if (role.checkpoints?.length) out.checkpoints = [...role.checkpoints];
    out.instructions = String(role.instructions ?? "").trim();
    return out;
  });
  return {
    schemaVersion: 1,
    id: String(draft?.id ?? "").trim(),
    name: String(draft?.name ?? "").trim(),
    ...(String(draft?.description ?? "").trim() ? { description: String(draft.description).trim() } : {}),
    ...(String(draft?.po ?? "").trim() ? { po: String(draft.po).trim() } : {}),
    ...(draft?.preview && typeof draft.preview === "object" ? { preview: clonePresetValue(draft.preview) } : {}),
    ...(servers.length ? { servers } : {}),
    roles,
  };
}

// The form normalizes optional values; only apply fields the user actually changed in Project scope.
export function projectFormPreset(original, baseline, edited) {
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const applyFields = (source, before, after) => {
    const result = clonePresetValue(source);
    for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
      if (same(before[key], after[key])) continue;
      if (Object.hasOwn(after, key)) result[key] = clonePresetValue(after[key]);
      else delete result[key];
    }
    return result;
  };
  const result = applyFields(original, baseline, edited);
  for (const key of ["roles", "servers"]) {
    if (!Array.isArray(edited[key]) || same(baseline[key], edited[key])) continue;
    const originalRows = new Map((original[key] ?? []).map(row => [row.id, row]));
    const baselineRows = new Map((baseline[key] ?? []).map(row => [row.id, row]));
    result[key] = edited[key].map(row => originalRows.has(row.id) && baselineRows.has(row.id)
      ? applyFields(originalRows.get(row.id), baselineRows.get(row.id), row) : row);
  }
  return result;
}

export function normalizePresetFromEdit(rawText, routes = {}, autoCommands = {}) {
  let doc;
  try { doc = JSON.parse(rawText); } catch { return rawText; }
  if (!doc || typeof doc !== "object" || Array.isArray(doc) || !Array.isArray(doc.roles)) return rawText;
  doc.roles = doc.roles.map(role => {
    if (!role || typeof role !== "object" || Array.isArray(role)) return role;
    if (!Object.hasOwn(role, "route") || !Object.hasOwn(role, "command")) return role;
    const orig = typeof role.id === "string" && Object.hasOwn(autoCommands, role.id) ? autoCommands[role.id] : null;
    const routeCmd = typeof role.route === "string" && Object.hasOwn(routes, role.route) ? routes[role.route]?.command : null;
    const next = { ...role };
    if (sameCommand(role.command, orig?.command) || sameCommand(role.command, routeCmd)) delete next.command;
    else delete next.route;
    return next;
  });
  return JSON.stringify(doc, null, 2);
}

export function buildModelSyncPrompt({ request, modelsPath, routesPath }) {
  const trimmed = String(request ?? "").trim();
  if (!trimmed) return null;
  return [
    `[hj-team model sync] 요청: ${trimmed}`,
    `대상 파일:`,
    `- 수집된 모델 프로파일: ${modelsPath || "~/.herdr/hj-team/_models.md"}`,
    `- 공통 역할 모델 라우팅: ${routesPath || "~/.herdr/hj-team/_routes.json"}`,
    `절차:`,
    `1. 로컬 CLI(pi --list-models, agy models, claude/codex --help 등)로 실제 사용 가능한 모델과 플래그를 확인한다. Pi enabledModels와 Claude Code settings.json의 모델은 카탈로그에 자동으로 들어오므로(hj-team routes --json의 syncedModels), _routes.json models에는 덮어쓸 항목이나 어느 하네스 설정에도 없는 모델만 적는다.`,
    `2. 웹 검색으로 최신 커뮤니티 평가·강점·약점을 날짜와 함께 조사해 _models.md에 추가 또는 갱신한다.`,
    `3. 공통 역할 라우팅(_routes.json) 변경이 필요하면 models 카탈로그와 route별 command·fallbacks의 이전->이후 변경안 및 영향 역할(hj-team routes)을 제안하고, 승인 후 hj-team routes save로 저장한다.`,
  ].join("\n");
}

export function buildPresetEditPrompt({ presetId, presetName, presetsDir, overlayDir, request, scope = "global", projectRoot, overlayState = "none", overlayError }) {
  const trimmed = String(request ?? "").trim();
  if (!trimmed || !presetId || !presetsDir || (scope === "project" && !projectRoot)) return null;
  const globalPath = `${presetsDir.replace(/\/+$/, "")}/${presetId}.json`;
  const dir = overlayDir || (projectRoot ? `${projectRoot.replace(/\/+$/, "")}/docs/agent-presets/${presetId}` : null);
  const quote = value => "'" + value.replace(/'/g, "'\\''") + "'";
  // Each agent command may run in a fresh shell with a different global store.
  const cli = `HERDR_MOD_HJ_TEAM_DIR=${quote(presetsDir)} hj-team`;
  const cwd = projectRoot ? quote(projectRoot) : null;
  const name = presetName ? `${presetName} (${presetId})` : presetId;
  if (scope === "project") {
    const save = overlayState === "broken"
      ? `현재 preset.json이 깨져 있다: ${overlayError?.message ?? overlayError ?? "오류"}. overlay show의 overlayPreset 전체(파싱도 안 되면 파일 원문)를 읽어 오류와 요청 부분만 고친 전체 객체를 \`${cli} overlay save ${presetId} --cwd ${cwd} --stdin --update --expected-sha <overlaySha>\`로 저장한다. 기존 항목을 빼지 않는다.`
      : `설정 변경(역할·서버·route·description·po·preview)은 mergedPreset 전체에서 요청한 부분만 고친 전체 JSON을 \`${cli} overlay save ${presetId} --cwd ${cwd} --merged --stdin --expected-global-sha <globalSha>\`로 저장한다. overlaySha가 null이 아니면 \`--update --expected-sha <overlaySha>\`를 덧붙인다. 저장은 preset.json 전체 교체이고 CLI가 전역과 다른 부분만 기록하므로 mergedPreset의 나머지 내용은 그대로 둬야 기존 오버라이드가 보존된다. 일부만 담은 JSON을 저장하지 않는다.`;
    return [
      `[hj-team preset edit · project] 프리셋: ${name}`,
      `요청: ${trimmed}`,
      `수정 대상: 프로젝트 오버레이 ${dir} (이 프로젝트에만 적용)${overlayState === "none" ? " · 새로 생성" : ""}`,
      `절차:`,
      `1. \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`으로 mergedPreset, globalSha, overlaySha를 읽는다.`,
      `2. ${save}`,
      `3. 규칙·명령·URL·도메인 맥락은 쓸 내용이 있을 때만 ${dir}/ 아래 shared.md, roles/<role>.md, tools/에 쓴다. 쓰는 파일만 만들고, 빈 틀이나 자리표시 문구는 두지 않는다.`,
      `4. 전역 프리셋(${globalPath})은 수정하지 않는다.`,
      `5. \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`의 state·summary에서 요청한 변경이 반영되고 기존 변경이 남아 있는지 확인하고, \`${cli} launch ${presetId} --cwd ${cwd} --dry-run --json\`으로 검증한다.`,
    ].join("\n");
  }
  return [
    `[hj-team preset edit · global] 프리셋: ${name}`,
    `요청: ${trimmed}`,
    `수정 대상: 전역 프리셋 ${globalPath} (모든 프로젝트에 적용)`,
    `절차:`,
    `1. \`${cli} preset list${cwd ? ` --cwd ${cwd}` : ""} --json\`에서 id가 ${presetId}인 항목의 globalPreset과 globalSha를 함께 읽는다. globalPreset 전체에서 요청한 필드만 고친 뒤 \`${cli} preset save --stdin --update --expected-id ${presetId} --expected-sha <globalSha>\`로 저장한다. 충돌하면 새 값을 다시 읽고 요청한 변경만 재적용한다.`,
    `2. 전역 프리셋에는 특정 프로젝트·브랜치·브랜드·레포 전용 스크립트·세션 메모리 의존 내용을 넣지 않는다.`,
    ...(dir && overlayState !== "none" ? [`3. 프로젝트 오버레이(${dir})는 수정하지 않는다. 저장 후 \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`의 summary로 오버레이가 이번 변경을 가리는지 확인해 보고한다.`] : []),
    `${dir && overlayState !== "none" ? 4 : 3}. \`${cli} preset list${cwd ? ` --cwd ${cwd}` : ""} --json\`에서 globalPreset이 요청대로 바뀌었는지 확인한다.`,
  ].join("\n");
}

export function buildMachineSetupPrompt({ machinePath, presetsDir } = {}) {
  return [
    `[hj-team machine setup] 이 컴퓨터의 hj-team 머신별 로컬 설정을 점검하고 세팅해줘.`,
    `대상 파일:`,
    `- 머신 로컬 설정(동기화 제외): ${machinePath || "~/.config/hj-team/machine.json"}`,
    `- 전역 프리셋/라우트: ${presetsDir || "~/.herdr/hj-team"}`,
    `절차:`,
    `1. \`hj-team machine show --json\`으로 현재 라우트·프리셋이 참조하는 실행 파일과 누락 항목을 확인한다.`,
    `2. 이 컴퓨터에 실제 설치된 에이전트 바이너리 경로(claude, codex, pi, agy, hc 등)를 확인한다. 가능하면 mise/asdf 심보다 실제 설치 바이너리 경로를 우선 잡는다.`,
    `3. 비로그인 GUI(Herdr/launchd/systemd) 환경에서 필요한 필수 환경변수가 있다면 \`env\`에 기록한다.`,
    `4. \`hj-team machine save --stdin\`(또는 \`hj-team machine detect --write\`)으로 저장하고, 최소 PATH 환경(\`PATH=/usr/bin:/bin hj-team launch <preset> --dry-run --json\`)으로 정상 해석되는지 검증한다.`,
  ].join("\n");
}

export function buildOnboardingPrompt({ presetsDir, machinePath } = {}) {
  const dir = presetsDir || "~/.herdr/hj-team";
  return [
    `[hj-team onboarding] 내 환경과 워크플로우에 맞게 ${dir} 의 팀 프리셋·모델 라우팅·도구 플레이북을 초기 세팅해줘.`,
    `대상 경로:`,
    `- 사용자 팀 설정 폴더: ${dir} (_routes.json, _models.md, _tools.md, <preset>.json)`,
    `- 머신 로컬 실행 경로 설정: ${machinePath || "~/.config/hj-team/machine.json"}`,
    `절차:`,
    `1. 이 컴퓨터에 실제 설치된 에이전트 CLI(claude, codex, pi, agy 등)와 주요 로컬 도구·스킬(브라우저 QA, PR CLI, VCS 등)을 먼저 확인한다.`,
    `2. 나에게 주로 하는 작업 유형, 선호하는 에이전트·모델 조합, 자주 쓰는 CLI/스크립트를 짧게 확인한다.`,
    `3. 설치된 에이전트만으로 \`_routes.json\`(\`hj-team routes save --stdin\`)과 맞춤 프리셋(\`hj-team preset save --stdin\`), 반복 시행착오 방지용 \`_tools.md\`, 그리고 \`hj-team machine detect --write\`를 구성하고 \`--dry-run\`으로 검증한다.`,
  ].join("\n");
}
