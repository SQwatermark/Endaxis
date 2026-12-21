// 核心尺寸与兼容性按同一份构建和样本汇总。没有数据的项不推算。
import fs from 'node:fs';
import { resolve } from 'node:path';
import { execFileSync } from 'node:child_process';
import assert from 'node:assert/strict';

const lab = resolve(import.meta.dirname, '..');
const root = resolve(lab, '../..');
const read = p => JSON.parse(fs.readFileSync(resolve(lab, p + '.json'), 'utf8'));
const results = p => read('analysis/' + p);
const stat = (directory, match) => {
  const list = fs.readdirSync(directory, { recursive: true }).filter(match);
  let lines = 0,
    nonempty = 0;
  for (const f of list) {
    const v = fs.readFileSync(resolve(directory, f), 'utf8').split(/\r?\n/);
    lines += v.length - Number(!v.at(-1));
    nonempty += v.filter(l => l.trim()).length;
  }
  return { files: list.length, lines, nonempty };
};
const code = {
  rust: stat(resolve(lab, 'rust'), v => v.endsWith('.rs')),
  generated: stat(resolve(lab, 'compiled'), v => v === 'program.rs'),
  bridge: stat(
    resolve(lab, 'bridge'),
    v =>
      v.endsWith('.mjs') &&
      !['build.mjs', 'contract.mjs', 'host.mjs', 'standalone.mjs'].includes(v),
  ),
  build: stat(resolve(lab, 'bridge'), v =>
    ['build.mjs', 'contract.mjs', 'host.mjs', 'standalone.mjs'].includes(v),
  ),
};
for (const name of ['core/combat', 'core/compiler', 'core/projection', 'application/simulation']) {
  const base = resolve(root, 'src', name);
  const test = f => /\.(?:test|spec)\.ts$/.test(f);
  code[name] = stat(base, f => f.endsWith('.ts') && !test(f));
  code[name + ' tests'] = stat(base, test);
}
const sum = (rows, fn) => rows.reduce((s, r) => s + fn(r), 0);
const real = results('real-results');
const subset = real.filter(r => r.status === 'exact' && r.inputs);
const ids = rows => rows.map(r => Number(r.name ?? r.i)).sort((a, b) => a - b);
const fixtures = results('fixture-results'),
  variants = results('variants'),
  coverage = results('coverage');
const ipc = results('transport');
const perf = results('bench-chrome');
assert.equal(real.length, results('corpus').length);
assert.ok(fixtures.every(f => f.status === 'exact'));
assert.ok(real.every(r => r.status === 'exact' || r.status === 'unsupported'));
assert.ok(variants.rows.every(v => v.stage === 'done' && !v.error));
for (const rows of [
  ipc.rows.filter(r => typeof r.i === 'number'),
  perf.rows,
  coverage.samples,
  ...variants.modes.map(m => variants.rows.filter(r => r.mode === m.mode)),
])
  assert.deepEqual(ids(rows), ids(subset));
const cases = {};
for (const [name, entries] of Object.entries({
  total: real,
  public: real.filter(r => !r.local),
  local: real.filter(r => r.local),
})) {
  const ok = entries.filter(r => r.status === 'exact');
  const active = ok.filter(r => r.inputs);
  cases[name] = {
    total: entries.length,
    withCasts: entries.filter(r => r.casts).length,
    exact: ok.length,
    withCastsExact: active.length,
    casts: sum(active, r => r.inputs),
    hits: sum(active, r => r.hits),
    receipts: sum(active, r => r.entries),
  };
}
const blocked = Object.create(null);
for (const r of real.filter(r => r.status === 'unsupported')) {
  const reason = r.error
    .replace(/frame -?\d+: /, '')
    .split(' / ')
    .at(-1);
  blocked[reason] = (blocked[reason] ?? 0) + 1;
}
function perfStats(a, b) {
  const rows = perf.rows.filter(r => r.timings[a] && r.timings[b]);
  if (!rows.length) return { count: 0 };
  const per = rows
    .map(({ i, timings: t }) => ({ i, speedup: t[a][1] / t[b][1] }))
    .sort((x, y) => x.speedup - y.speedup);
  const pair = p => {
    const ts = sum(rows, r => r.timings[a][p]);
    const wasm = sum(rows, r => r.timings[b][p]);
    return { ts, wasm, speedup: ts / wasm };
  };
  return {
    count: rows.length,
    sumP50: pair(1),
    sumP95: pair(3),
    slowest: per[0],
    fastest: per.at(-1),
    faster: per.filter(r => r.speedup > 1).length,
  };
}
const stats = {
  head: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim(),
  code,
  wasmBytes: fs.statSync(resolve(lab, 'compiled/battle.wasm')).size,
  includedTs: read('compiled/included')
    .filter(([p]) => p.startsWith('src/') && p.endsWith('.ts'))
    .map(([p]) => p),
  cases,
  fixtures: fixtures.length,
  remnant: Object.fromEntries(Object.entries(blocked).sort((a, b) => b[1] - a[1])),
  kinds: {
    actions: [
      coverage.actions.visited.length,
      coverage.actions.converter.length,
      coverage.actions.declared,
    ],
    conditions: [coverage.conditions.converter.length, coverage.conditions.declared],
    signals: coverage.unmapped,
  },
  variants: {
    restores: variants.rows.filter(r => r.restored).length,
    edits: variants.rows.filter(r => r.edited).length,
  },
  transport: {
    runs: ipc.rows.length,
    modified: ipc.rows.filter(r => r.modified).length,
    preroll: ipc.rows.filter(r => r.cut < 0).length,
  },
  perf: {
    chrome: perf.passes[0].chrome,
    cpu: perf.cpu.trim(),
    rounds: perf.rounds,
    full: perfStats('ts', 'wasm'),
    edit: perfStats('tsEdit', 'wasmEdit'),
    phaseMs: Object.fromEntries(
      ['kernel', 'compile', 'publish', 'resident'].map(k => [
        k,
        sum(perf.rows, r => r.timings[k][1]),
      ]),
    ),
    linearMemoryMax: Math.max(...perf.rows.map(r => r.bytes)),
  },
};
fs.writeFileSync(resolve(lab, 'analysis/status.json'), JSON.stringify(stats, null, 2) + '\n');
console.table(stats.code);
console.table(stats.cases);
console.log(stats.variants, stats.transport, stats.kinds, stats.perf);
