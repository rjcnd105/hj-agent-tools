// usage: node gen.mjs <bundle.js> <strings.tsv> <spec.txt> <out.tsv>
// Resolves spec keys to English labels; checks each key occurs in its cited module (or strings file).
import fs from 'node:fs';
const [, , bundlePath, stringsPath, specPath, outPath] = process.argv;
const src = fs.readFileSync(bundlePath, 'utf8');
const strings = new Map(
  fs.readFileSync(stringsPath, 'utf8').split('\n').filter(Boolean).map((l) => {
    const i = l.indexOf('\t');
    return [l.slice(0, i), l.slice(i + 1)];
  }),
);
const hdr = /[,{](\d+)(?:\(\w+,\w+,\w+\)\{|\(\w+,\w+\)\{|\(\w+\)\{)/g;
const starts = [];
let m;
while ((m = hdr.exec(src))) starts.push([m.index, m[1]]);
const mods = new Map();
for (let i = 0; i < starts.length; i++) {
  const e = i + 1 < starts.length ? starts[i + 1][0] : src.length;
  mods.set(starts[i][1], src.slice(starts[i][0], e));
}
const B = 'src/render/static/entryPoints/main/render.bundle.js';
const S = 'src/strings/en-us.json';
const clean = (s) => s.replace(/[\t\r\n]+/g, ' ').trim();
const rows = ['target\ttrigger\tlabel\tscope\tevidence\tconfidence'];
const problems = [];
for (const line of fs.readFileSync(specPath, 'utf8').split('\n')) {
  if (!line.trim() || line.startsWith('#')) continue;
  const [target, trigger, key, scope, mod, conf0] = line.split('|');
  let conf = conf0;
  let label, evidence;
  if (key.startsWith('=')) {
    label = key.slice(1);
    evidence = mod.startsWith('R:') ? `${B} ${mod.slice(2)}` : /^\d+$/.test(mod) ? `${B}#m${mod}` : `${S} (no single key)`;
  } else {
    if (!strings.has(key)) { problems.push(`MISSING KEY ${key}`); continue; }
    label = strings.get(key);
    if (/^\d+$/.test(mod)) {
      const body = mods.get(mod) || '';
      evidence = `${B}#m${mod} "${key}"`;
      if (!body.includes(`"${key}"`)) {
        const hosts = ['3581', '45051', '56633', '91174'].filter((h) => (mods.get(h) || '').includes(`"${key}"`));
        if (hosts.length) evidence = `${B}#m${mod} via helper m${hosts[0]} "${key}"`;
        else { problems.push(`NOT IN m${mod}: ${key} (${target})`); if (conf === 'seen') conf = 'inferred'; }
      }
    } else if (mod === 'MONACO' || mod === 'S+R') {
      if (!src.includes(`"${key}"`)) { problems.push(`NOT IN BUNDLE: ${key}`); if (conf === 'seen') conf = 'inferred'; }
      evidence = `${B} "${key}"`;
    } else if (mod.startsWith('R:')) {
      evidence = `${S} "${key}"; ${B} ${mod.slice(2)}`;
    } else {
      evidence = `${S} "${key}"`;
    }
  }
  rows.push([target, trigger, clean(label), scope, clean(evidence), conf].join('\t'));
}
fs.writeFileSync(outPath, rows.join('\n') + '\n');
console.error(problems.join('\n') || 'no problems');
console.error(`rows=${rows.length - 1}`);
