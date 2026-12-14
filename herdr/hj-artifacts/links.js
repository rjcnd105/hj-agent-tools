// Pure helpers for ADE Artifact section hierarchy and clickable source links.

const CONTROL_CHARS = /[\u0000-\u001f\u007f]/;
const SCHEME_RE = /^([a-zA-Z][a-zA-Z0-9+.-]*):/;
const HTTP_RE = /^https?:\/\/[^\s<>]+$/i;
const TRAILING_PUNCT = /[.,;:!?]+$/;
const EXECUTABLE_EXT = /\.(?:app|command|tool|pkg|dmg|sh|zsh|bash|scpt|applescript|workflow|exe|bat|cmd|msi|ps1)$/i;

export function sectionRole(section) {
  if (!section) return "finding";
  const title = (section.title?.t ?? "").trim();
  const first = title.split(/\s+/, 1)[0];
  if (first === "출처" || /^출처(?:\s|$|[:—-])/.test(title)) return "sources";
  if (first === "부록" || /^부록(?:\s|$|[:—-])/.test(title)) return "appendix";
  return section.level === 3 ? "reference" : "finding";
}

function stripLocationSuffix(raw) {
  const hashAt = raw.indexOf("#");
  const withoutHash = hashAt >= 0 ? raw.slice(0, hashAt) : raw;
  // Strip trailing :line or :line:col (keep Windows drive prefixes like C:\ intact).
  return withoutHash.replace(/(?<=[^:]):(\d+)(?::(\d+))?$/, "");
}

function normalizePosix(input) {
  const absolute = input.startsWith("/");
  const parts = [];
  for (const part of input.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (parts.length && parts.at(-1) !== "..") parts.pop();
      else if (!absolute) parts.push("..");
    } else parts.push(part);
  }
  const joined = parts.join("/");
  return absolute ? `/${joined}` : joined || ".";
}

function trimTarget(raw) {
  let s = String(raw ?? "").trim();
  if (s.startsWith("<") && s.endsWith(">")) s = s.slice(1, -1).trim();
  return s;
}

export function isPathInside(path, base) {
  if (!path || !base) return false;
  const cleanPath = normalizePosix(path);
  const cleanBase = normalizePosix(base);
  return cleanPath === cleanBase || cleanPath.startsWith(cleanBase === "/" ? "/" : `${cleanBase}/`);
}

export function isBlockedExecutable(path, { isRegularFile = false, mode = null } = {}) {
  if (EXECUTABLE_EXT.test(path)) return true;
  if (isRegularFile && typeof mode === "number" && (mode & 0o111) !== 0) return true;
  return false;
}

function localResult(path, display, cwd) {
  if (isBlockedExecutable(path)) {
    return { kind: "blocked", reason: "실행 파일은 링크로 직접 열 수 없습니다" };
  }
  return { kind: "local", path, display, inWorkspace: isPathInside(path, cwd) };
}

export function resolveLinkTarget(raw, { cwd = null, homeDir = null } = {}) {
  const target = trimTarget(raw);
  if (!target || CONTROL_CHARS.test(target)) {
    return { kind: "blocked", reason: "유효하지 않은 링크입니다" };
  }
  if (target.startsWith("#")) {
    const fragment = target.slice(1).trim();
    return fragment
      ? { kind: "anchor", fragment }
      : { kind: "blocked", reason: "이동할 절 위치가 비어 있습니다" };
  }
  if (HTTP_RE.test(target)) {
    return { kind: "web", url: target };
  }
  const scheme = target.match(SCHEME_RE)?.[1]?.toLowerCase();
  if (scheme === "file") {
    let rest = target.slice("file:".length);
    if (rest.startsWith("//localhost/")) rest = rest.slice("//localhost".length);
    else if (rest.startsWith("//")) rest = rest.slice(2);
    const stripped = stripLocationSuffix(rest);
    let decoded;
    try { decoded = decodeURIComponent(stripped); }
    catch { return { kind: "blocked", reason: "파일 링크 형식을 해석하지 못했습니다" }; }
    if (!decoded.startsWith("/") || CONTROL_CHARS.test(decoded)) {
      return { kind: "blocked", reason: "올바른 로컬 파일 경로가 아닙니다" };
    }
    const path = normalizePosix(decoded);
    return localResult(path, path, cwd);
  }
  if (scheme) {
    return { kind: "blocked", reason: `${scheme}: 링크는 열 수 없습니다` };
  }
  if (target === "~" || target.startsWith("~/")) {
    if (!homeDir) return { kind: "blocked", reason: "홈 폴더 경로를 알 수 없습니다" };
    const cleanHome = normalizePosix(homeDir);
    const tail = stripLocationSuffix(target.slice(1));
    const path = normalizePosix(`${cleanHome}${tail}`);
    if (CONTROL_CHARS.test(path)) return { kind: "blocked", reason: "올바른 파일 경로가 아닙니다" };
    return localResult(path, target, cwd);
  }
  if (target.startsWith("/")) {
    const path = normalizePosix(stripLocationSuffix(target));
    return localResult(path, target, cwd);
  }
  // Relative file or directory path resolved strictly within the report's workspace cwd.
  if (!cwd) {
    return { kind: "blocked", reason: "작업 폴더 정보가 없어 상대 경로를 열 수 없습니다" };
  }
  const base = normalizePosix(cwd);
  const rel = stripLocationSuffix(target);
  const resolved = normalizePosix(`${base}/${rel}`);
  if (!isPathInside(resolved, base)) {
    return { kind: "blocked", reason: "작업 폴더 바깥 경로는 상대 링크로 열 수 없습니다" };
  }
  return localResult(resolved, target, base);
}

export function openLocalCommand(platform, path, { background = false } = {}) {
  if (platform === "windows") return { cmd: "explorer.exe", args: [path] };
  if (platform === "linux") return { cmd: "xdg-open", args: [path] };
  return { cmd: "/usr/bin/open", args: background ? ["-g", "--", path] : ["--", path] };
}

function shortWebLabel(url) {
  try {
    const u = new URL(url);
    const segments = u.pathname.split("/").filter(Boolean);
    const tail = segments.length > 2 ? `/${segments[0]}/…/${segments.at(-1)}` : segments.length ? `/${segments.join("/")}` : "";
    return `${u.host.replace(/^www\./, "")}${tail}`;
  } catch {
    return url;
  }
}

function shortPathLabel(target) {
  const clean = stripLocationSuffix(target.replace(/^file:\/\/(?:localhost)?/i, ""));
  let decoded = clean;
  try { decoded = decodeURIComponent(clean); } catch { /* keep raw */ }
  const parts = decoded.split("/").filter(Boolean);
  if (parts.length <= 2) return parts.join("/") || decoded;
  return `${parts.at(-2)}/${parts.at(-1)}`;
}

function trimBalancedRight(token) {
  let s = token.replace(TRAILING_PUNCT, "");
  while (s.endsWith(")") && (s.match(/\(/g)?.length ?? 0) < (s.match(/\)/g)?.length ?? 0)) {
    s = s.slice(0, -1).replace(TRAILING_PUNCT, "");
  }
  while (s.endsWith("]") && (s.match(/\[/g)?.length ?? 0) < (s.match(/\]/g)?.length ?? 0)) {
    s = s.slice(0, -1).replace(TRAILING_PUNCT, "");
  }
  return s;
}

function overlaps(ranges, start, end) {
  return ranges.some(([a, b]) => start < b && end > a);
}

// Extract clickable links (Markdown links, bare URLs, and bare local/repo paths)
// from a source section's Markdown without mutating the source text itself.
export function extractSourceLinks(md) {
  if (!md || typeof md !== "string") return [];
  const found = [];
  const seen = new Set();
  const occupied = [];
  const add = (label, rawTarget, start, end) => {
    const target = trimTarget(rawTarget);
    if (!target || seen.has(target)) return;
    seen.add(target);
    occupied.push([start, end]);
    const kind = HTTP_RE.test(target) ? "web" : target.startsWith("#") ? "anchor" : "file";
    const cleanLabel = (label ?? "").replace(/`/g, "").trim()
      || (kind === "web" ? shortWebLabel(target) : shortPathLabel(target));
    found.push({ label: cleanLabel, target, kind });
  };

  // 1. Explicit Markdown links: [label](target), [label](<target with spaces>), or one-level balanced parens
  const mdLink = /\[([^\]]+)\]\((<[^>]+>|(?:[^()\s]|\([^()\s]*\))+)\)/g;
  for (const m of md.matchAll(mdLink)) {
    add(m[1], m[2], m.index, m.index + m[0].length);
  }

  // 2. Bare URLs: https://..., http://..., file://...
  const bareUrl = /\b(?:https?|file):\/\/[^\s<>`"'()]+(?:\([^\s<>`"'()]*\)[^\s<>`"'()]*)*/gi;
  for (const m of md.matchAll(bareUrl)) {
    const cleaned = trimBalancedRight(m[0]);
    const start = m.index, end = start + cleaned.length;
    if (!cleaned || overlaps(occupied, start, end)) continue;
    add(null, cleaned, start, end);
  }

  // 3. Bare file/directory paths: ~/path, /abs/path, or repo/relative/path (supports Unicode/Korean filenames)
  const barePath = /(?:^|[\s(`"',])((?:~\/[\p{L}\p{N}._@+-]+(?:\/[\p{L}\p{N}._@+-]+)*|\/[\p{L}\p{N}._-]+(?:\/[\p{L}\p{N}._@+-]+)+|[\p{L}\p{N}._-]+(?:\/[\p{L}\p{N}._@+-]+)+)(?::\d+(?::\d+)?)?)/gu;
  for (const m of md.matchAll(barePath)) {
    const raw = m[1];
    const start = m.index + (m[0].length - raw.length);
    const cleaned = trimBalancedRight(raw);
    const end = start + cleaned.length;
    if (!cleaned || overlaps(occupied, start, end)) continue;
    // Skip pure date ranges or numeric fractions like 11/28 or 2026/12/14.
    if (!/\p{L}/u.test(cleaned)) continue;
    // Skip short slash abbreviations without extension (like a/b, I/O, 전/후) unless rooted at / or ~/.
    if (!cleaned.startsWith("/") && !cleaned.startsWith("~/") && !cleaned.includes(".") &&
        (cleaned.split("/").every((s) => s.length <= 2) || !/[A-Za-z]/.test(cleaned))) {
      continue;
    }
    add(null, cleaned, start, end);
  }

  return found;
}
