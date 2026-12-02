// Re-checks the "inferred" rows of gitkraken-actions.tsv against an extracted
// GitKraken app.asar (leanrea's Electron route). For each row's string key it
// finds where the render code uses it, the webpack module and exported helper
// (`Ve.getX=`) holding that use, and whether the module the row names calls
// that helper. A row passes when the key is used in render code and, for a
// row that names modules, the use sits in one of them or in a helper that the
// first named module calls.
// A pass shows the action exists in code; it does not show which branch kind
// (local, HEAD, remote) a menu item's condition admits.
// Usage: node recheck.mjs <extracted-asar-dir> <actions.tsv>
// Prints one line per inferred row; offsets are bytes, for `dd` and `rg -b`.
import { readFileSync } from 'node:fs';

const [root, tsv] = process.argv.slice(2);
const bundlePath = 'src/render/static/entryPoints/main/render.bundle.js';
const bundle = readFileSync(`${root}/${bundlePath}`, 'utf8');
const starts = [...bundle.matchAll(/[},](\d{2,6})\([A-Za-z_$]{1,3},[A-Za-z_$]{1,3},[A-Za-z_$]{1,3}\)\{"use strict"/g)].map(m => [m.index, m[1]]);
const spans = new Map(starts.map(([at, id], i) => [id, [at, i + 1 < starts.length ? starts[i + 1][0] : bundle.length]]));
const moduleAt = at => {
  let lo = 0, hi = starts.length - 1, id = '?';
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (starts[mid][0] <= at) { id = starts[mid][1]; lo = mid + 1; } else hi = mid - 1;
  }
  return id;
};
const helperAt = (at, module) => {
  const [from] = spans.get(module) ?? [0];
  const before = bundle.slice(from, at);
  const all = [...before.matchAll(/\.(get[A-Z]\w*)=/g)];
  return all.length ? all[all.length - 1][1] : null;
};
const calls = (module, helper) => {
  const span = spans.get(module);
  return !!span && bundle.slice(span[0], span[1]).includes(`.${helper})`);
};
const escape = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const byteAt = at => Buffer.byteLength(bundle.slice(0, at));

const rows = readFileSync(tsv, 'utf8').trimEnd().split('\n').map(l => l.split('\t'));
for (const [i, r] of rows.entries()) {
  if (r[5] !== 'inferred') continue;
  const key = (r[4].match(/"([^"]+)"/) || [])[1];
  if (!key) { console.log([i + 1, r[0], r[2], '-', 'no-key'].join('\t')); continue; }
  const named = [...r[4].matchAll(/m(\d+)/g)].map(m => m[1]);
  const uses = [...bundle.matchAll(new RegExp(`"${escape(key)}"`, 'g'))].map(m => ({ at: m.index, module: moduleAt(m.index) }));
  let proof = null;
  for (const use of uses) {
    if (!named.length) { proof = `${bundlePath}@${byteAt(use.at)}#m${use.module}`; break; }
    if (named[0] === use.module) { proof = `${bundlePath}@${byteAt(use.at)}#m${use.module}`; break; }
    const helper = named.includes(use.module) && helperAt(use.at, use.module);
    if (helper && calls(named[0], helper)) { proof = `${bundlePath}@${byteAt(use.at)}#m${use.module} in ${helper}(), called from m${named[0]}`; break; }
  }
  const verdict = proof ? 'in-code' : uses.length ? 'elsewhere' : 'not-in-render';
  console.log([i + 1, r[0], r[2], key, verdict, proof ?? '-'].join('\t'));
}
