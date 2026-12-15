import { inspect } from 'node:util';

// Node emits test:pass for skips and todos, even when no tests ran.
export default async function* report(events) {
  for await (const { type, data } of events) {
    if (type === 'test:stderr' || type === 'test:stdout') process.stderr.write(data.message);
    if (type !== 'test:pass' && type !== 'test:fail') continue;
    const status = data.skip ? 'skip' : data.todo ? 'todo' : type === 'test:pass' ? 'pass' : 'fail';
    if (data.details?.error) process.stderr.write(inspect(data.details.error) + '\n');
    yield JSON.stringify({ name: data.name, nesting: data.nesting, status }) + '\n';
  }
}

export function checkCases(rows, required) {
  const seen = new Set();
  for (const { name, nesting, status } of rows) {
    if (status !== 'pass') throw Error(status + ': ' + name);
    if (nesting !== 0) continue;
    if (seen.has(name)) throw Error('duplicate: ' + name);
    seen.add(name);
  }
  for (const name of required) if (!seen.has(name)) throw Error('missing: ' + name);
}
