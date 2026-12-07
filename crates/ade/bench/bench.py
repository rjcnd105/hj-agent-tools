#!/usr/bin/env python3
"""Cold-process ADE benchmark. See README.md for the workload and commands."""

import argparse
import json
import math
import os
from pathlib import Path
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile

CRATE = Path(__file__).resolve().parents[1]
FIXTURES = CRATE / 'tests/fixtures'
SKILL = CRATE.parents[1] / 'skills/ade-artifact'
# Replay set before the two extended contract examples (all-kinds-v2 and final).
REPLAY = ('A-ade', 'A-ade1', 'A-ade2', 'B-ade2', 'C-ade2', 'D-ade2',
          'skill-s15', 'skill-s18')
REPORTS = 3000
BLOCKS = 300
PAGE = 24
RUNS = 15


def capture(cmd, env, **kwargs):
    result = subprocess.run(cmd, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, **kwargs)
    if result.returncode:
        raise RuntimeError(f'{shlex.join(map(str, cmd))}: exit {result.returncode}\n'
                           f'{result.stderr.decode(errors="replace")}')
    return result.stdout


def parse_json(raw):
    return json.loads(raw)


def report(title, body):
    return (f'# {title}\n> A measured case has direct evidence.\nstatus: info\n'
            f'ask: none\nrisk: none\ngaps: none\n\n## The run is reproducible\n\n'
            + '\n\n'.join(body) + '\n')


def make_workload(ade, work, env):
    store = work / 'store'
    small = work / 'small.ade.md'
    large = work / 'large.ade.md'
    small.write_text(report('Small report', ['::stats\nCase | !24 ms\n::']), encoding='utf-8')
    large.write_text(report('Large report', [
        f'::stats\nCase {i} | !{i} ms\nAlternate | {i + BLOCKS} ms\n::'
        if i % 2 else f'Case {i} stayed stable in **this run**. The `case-{i}` log records the result.'
        for i in range(1, BLOCKS + 1)
    ]), encoding='utf-8')

    # Use the public write path; fixture construction is outside all timed runs.
    print(f'Preparing {REPORTS} artifacts with {ade} (not timed)', file=sys.stderr, flush=True)
    seed_source = work / 'seed.ade.md'
    seed_source.write_text(report('Seed report', ['The first version is available.']), encoding='utf-8')
    for i in range(REPORTS - 3):
        filler = work / f'fixture-{i:04}.ade.md'
        shutil.copyfile(small, filler)
        capture([ade, 'publish', filler, '--model', 'matched' if i % 2 else 'other'], env, cwd=work)
    ids = {}
    for name, source in [('small', small), ('large', large), ('write', seed_source)]:
        artifact = capture([ade, 'publish', source, '--model', 'matched'], env, cwd=work).decode().strip()
        ids[name] = artifact
        if name == 'write':
            shutil.copyfile(store / 'a' / artifact / 'meta.json', work / 'seed-meta.json')
            continue
        view = parse_json(capture([ade, 'view', artifact, '--json'], env, cwd=work))
        blocks = [block for section in view['sections'] for block in section['blocks']]
        assert len(blocks) == (BLOCKS if name == 'large' else 1)
        add_threads(ade, artifact, [b['id'] for b in blocks], env, work)

    entries = parse_json(capture([ade, 'list', '--limit', str(REPORTS), '--json'], env, cwd=work))
    rows = entries['ended']['rows']
    assert entries['live'] == [] and entries['ended']['total'] == len(rows) == REPORTS
    assert all(r['version'] == 1 for r in rows)
    seed = work / 'seed-index.tsv'
    shutil.copyfile(store / 'index.tsv', seed)
    return rows, ids


def add_threads(ade, artifact, blocks, env, work):
    pins = []
    for index, request in enumerate(('Explain the evidence for this finding.',
                                     'Add one concrete example.',
                                     'Clarify what can change this result.',
                                     'Old request, already resolved.')):
        block = blocks[min(index, len(blocks) - 1)]
        pin = capture([ade, 'comment', 'add', artifact, '--block', block, '--body', request],
                      env, cwd=work).decode().strip()
        pins.append((pin, block))
    capture([ade, 'comment', 'resolve', pins[-1][0]], env, cwd=work)
    return pins[0]


def workloads(rows, ids):
    middle = rows[REPORTS // 2 - 1]
    cursor = f"{middle['published_ms']},{middle['id']}"
    cases = {'startup': ['--version']}
    for size in ('small', 'large'):
        cases[f'publish-{size}'] = ['publish', f'{size}.ade.md', '--id', ids['write'], '--model', 'bench']
        cases[f'check-{size}'] = ['check', f'{size}.ade.md']
        cases[f'view-{size}'] = ['view', ids[size], '--json']
        cases[f'comments-{size}'] = ['comments', ids[size], '--open']
        cases[f'outline-{size}'] = ['outline', ids[size]]
    for name, args in [('first', []), ('middle', ['--after', cursor])]:
        cases[f'list-{name}'] = ['list', '--limit', str(PAGE), '--json', *args]
        cases[f'list-{name}-filter'] = [*cases[f'list-{name}'], '--filter', 'MATCHED']
    return cases


def verify(name, args, ade, rows, env, work):
    raw = capture([ade, *args], env, cwd=work)
    if name.startswith('list-'):
        page = parse_json(raw)
        expected = rows
        if 'filter' in name:
            expected = [r for r in expected if r['author']['model'] == 'matched']
        total = len(expected)
        if 'middle' in name:
            mark = rows[REPORTS // 2 - 1]
            expected = [r for r in expected if (r['published_ms'], r['id']) <
                        (mark['published_ms'], mark['id'])]
        else:
            assert page['live'] == []
            page = page['ended']
        end = expected[PAGE - 1]
        assert page['total'] == total and page['rows'] == expected[:PAGE], name
        assert page['next'] == f"{end['published_ms']},{end['id']}"
    elif name.startswith('publish-'):
        assert raw.decode().strip() == args[3]
        revision = work / 'store' / 'a' / args[3] / 'v/2'
        assert (revision / 'report.ade.md').read_bytes() == (work / args[1]).read_bytes()
        assert len(parse_json((revision / 'blocks.json').read_bytes())['blocks']) == (
            BLOCKS if name.endswith('large') else 1)
    elif name.startswith('check-'):
        assert b'0 errors, 0 warnings' in raw, raw
    elif name.startswith('view-'):
        view = parse_json(raw)
        assert sum(len(s['blocks']) for s in view['sections']) == (
            BLOCKS if name.endswith('large') else 1)
        assert sum(not p['resolved'] for p in view['pins']) == 3
    elif name.startswith('outline-'):
        assert sum(line.startswith(b'b-') for line in raw.splitlines()) == (
            BLOCKS if name.endswith('large') else 1)
    elif name.startswith('comments-'):
        assert raw.count(b'Change only this block.') == 3
        assert b'Old request' not in raw
    else:
        assert raw.startswith(b'ade ')
    return raw


def timings(cases, binaries, rows, write_id, env, work, hyperfine, output):
    target = shlex.quote(f'store/a/{write_id}')
    reset = f'rm -rf {target}/v/2 && cp seed-meta.json {target}/meta.json && cp seed-index.tsv store/index.tsv'
    table = {}
    for name, args in cases.items():
        print(f'Measuring {name}', file=sys.stderr, flush=True)
        prepare = ['--prepare', reset] if name.startswith('publish-') else []
        verified = []
        for ade in binaries.values():
            if prepare:
                subprocess.run(reset, shell=True, cwd=work, check=True)
            verified.append(verify(name, args, ade, rows, env, work))
        if not prepare:
            assert all(x == verified[0] for x in verified), name
        by_side = {side: [] for side in binaries}
        # Each pair sees nearly the same machine load; the starting side alternates.
        batches = 5 if len(binaries) > 1 else 1
        for batch in range(batches):
            order = list(binaries)
            if batch % 2:
                order.reverse()
            raw_path = output / f'{name}-{batch + 1}.json'
            cmd = [hyperfine, '--shell=none', '--runs', str(RUNS // batches), '--warmup', '1',
                   '--style', 'none', '--output', 'null', '--export-json', raw_path, *prepare]
            for side in order:
                cmd += ['--command-name', side, shlex.join([str(binaries[side]), *args])]
            capture(cmd, env, cwd=work)
            for result in parse_json(raw_path.read_bytes())['results']:
                if 'measurements' in result:  # hyperfine 2.x
                    side = result['name']
                    codes = [m['exit_code'] for m in result['measurements']]
                    samples = [m['time_wall_clock']['value'] for m in result['measurements']]
                else:  # hyperfine 1.x
                    side, codes, samples = result['command'], result['exit_codes'], result['times']
                assert codes == [0] * (RUNS // batches), result
                by_side[side].extend(samples)
        table[name] = {}
        for side, samples in by_side.items():
            assert len(samples) == RUNS
            table[name][side] = dict(median_ms=statistics.median(samples) * 1000,
                                     p95_ms=sorted(samples)[math.ceil(.95 * RUNS) - 1] * 1000,
                                     min_ms=min(samples) * 1000, max_ms=max(samples) * 1000)
        if prepare:
            subprocess.run(reset, shell=True, cwd=work, check=True)
    (output / 'timings.json').write_text(json.dumps(table, indent=2) + '\n', encoding='utf-8')
    labels = ' | '.join(binaries)
    text = [f'| Command | {labels} |', '|---|' + '---:|' * len(binaries)]
    for name, sides in table.items():
        cells = [f"{s['median_ms']:.2f} / {s['p95_ms']:.2f} ({s['min_ms']:.2f}–{s['max_ms']:.2f})"
                 for s in sides.values()]
        text.append('| ' + ' | '.join([name, *cells]) + ' |')
    return '\n'.join(text)


def token_cost(ade, work, env, encode):
    # Use the default store under an isolated HOME. Disable optional renderers.
    env = {**env, 'HOME': str(work / 'token-home'), 'PATH': ''}
    env.pop('ADE_STORE', None)
    cols = ('Outline', 'Read block', 'Open comments', 'Full report', 'One pin',
            'Scan + read', 'Target + read')
    text = ['| Fixture | ' + ' | '.join(cols) + ' |', '|---|' + '---:|' * len(cols)]
    sums = [[0, 0] for _ in cols]

    def size(raw):
        return len(raw), len(encode(raw.decode('utf-8')))

    for name in REPLAY:
        source = FIXTURES / f'{name}.ade.md'
        artifact = capture([ade, 'publish', source], env, cwd=work).decode().strip()
        outline = capture([ade, 'outline', artifact], env, cwd=work)
        blocks = [line.split(' ', 1)[0] for line in outline.decode().splitlines()
                  if line.startswith('b-')]
        pin, block = add_threads(ade, artifact, blocks, env, work)
        read = capture([ade, 'read', artifact, '--block', block], env, cwd=work)
        all_open = capture([ade, 'comments', artifact, '--open'], env, cwd=work)
        one_pin = capture([ade, 'comment', 'show', pin, '--for-agent'], env, cwd=work)
        assert all_open.count(b'Change only this block.') == 3 and one_pin in all_open
        full = capture([ade, 'read', artifact], env, cwd=work)
        assert full == source.read_bytes() and read.rstrip(b'\n') in full
        sizes = [size(outline), size(read), size(all_open), size(full), size(one_pin)]
        # Outputs of two calls are tokenized separately; no prompt/runner metadata counted.
        sizes.extend(tuple(a + b for a, b in zip(size(read), size(raw)))
                     for raw in (all_open, one_pin))
        for total, (nbytes, ntokens) in zip(sums, sizes):
            total[0] += nbytes
            total[1] += ntokens
        text.append('| ' + ' | '.join([name, *(f'{b} / {t}' for b, t in sizes)]) + ' |')
    text.append('| ' + ' | '.join(['Sum', *(f'{b} / {t}' for b, t in sums)]) + ' |')
    docs = [(name, (SKILL / name).read_bytes()) for name in ('SKILL.md', 'SPEC.md')]
    text += ['', '| Guidance | Bytes / tokens |', '|---|---:|']
    for name, raw in docs:
        b, t = size(raw)
        text.append(f'| {name} | {b} / {t} |')
    b, t = map(sum, zip(*(size(raw) for _, raw in docs)))
    text.append(f'| Sum (separate reads) | {b} / {t} |')
    return '\n'.join(text)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--bin', type=Path, help='candidate release executable (default: build it)')
    p.add_argument('--baseline', type=Path, help='reference release executable')
    p.add_argument('--out', type=Path, help='new directory for raw samples and tables')
    p.add_argument('--tokens', action='store_true', help='also measure token costs (needs tiktoken)')
    opts = p.parse_args()
    hyperfine = shutil.which('hyperfine') or p.error('hyperfine is required on PATH')
    if opts.tokens:
        import tiktoken
        encode = tiktoken.get_encoding('o200k_base').encode_ordinary
    out = opts.out.resolve() if opts.out else Path(tempfile.mkdtemp(prefix='ade-bench-results-'))
    if opts.out:
        out.mkdir(parents=True, exist_ok=False)
    # No access to a real store, terminal identity, or Mermaid tooling is needed.
    env = dict(os.environ)
    env.pop('HC_TERMINAL_ID', None)
    with tempfile.TemporaryDirectory(prefix='ade-bench-') as tmp:
        work = Path(tmp).resolve()
        env['ADE_STORE'] = str(work / 'store')
        if opts.bin:
            ade = opts.bin.resolve(strict=True)
        else:
            target = work / 'target'
            subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path',
                            CRATE / 'Cargo.toml', '--target-dir', target], env=env, check=True)
            ade = target / 'release/ade'
        binaries = {'after' if opts.baseline else 'current': ade}
        if opts.baseline:
            binaries = {'before': opts.baseline.resolve(strict=True), **binaries}
        rows, ids = make_workload(next(iter(binaries.values())), work, env)
        cases = workloads(rows, ids)
        table = timings(cases, binaries, rows, ids['write'], env, work, hyperfine, out)
        (out / 'timings.md').write_text(table + '\n', encoding='utf-8')
        print(table)
        if opts.tokens:
            tokens = token_cost(ade, work, env, encode)
            (out / 'tokens.md').write_text(tokens + '\n', encoding='utf-8')
            print('\n' + tokens)
    print(f'\nRaw samples and tables: {out}')


if __name__ == '__main__':
    main()
