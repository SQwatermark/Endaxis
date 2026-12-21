import { execFileSync } from 'node:child_process';
import { readFileSync, mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { strict as assert } from 'node:assert';
import { indexCorpus } from './inputs.mjs';

const base = import.meta.dirname;
const {
  values: { corpus, manifest, chrome, benchmark },
} = parseArgs({
  options: {
    corpus: { type: 'string' },
    manifest: { type: 'string' },
    chrome: { type: 'boolean' },
    benchmark: { type: 'boolean' },
  },
});
if (corpus && manifest) throw Error('Choose either --corpus or --manifest');
const env = { ...process.env };
if (!manifest)
  env.ENDAXIS_LOCAL_INPUT = corpus
    ? resolve(corpus)
    : resolve(base, 'examples/Endaxis_Kernel.json');
for (const name of ['ENDAXIS_LOCAL_INPUT', 'ENDAXIS_PUBLIC_INPUT']) {
  if (env[name]) env[name] = resolve(env[name]);
}
const run = (name, ...args) => {
  console.log('\n>>', name, args.join(' '));
  execFileSync(process.execPath, [resolve(base, name + '.mjs'), ...args.map(String)], {
    cwd: resolve(base, '../..'),
    stdio: 'inherit',
    env,
  });
};
const read = name => JSON.parse(readFileSync(resolve(base, 'analysis', name + '.json'), 'utf8'));
for (const folder of ['analysis', 'compiled', 'examples'])
  mkdirSync(resolve(base, folder), { recursive: true });

run('bridge/host');
run('bridge/build');
run('bridge/standalone');
run('checks/examples');
run('checks/survey', 'fixture');
run('checks/cuts');
await indexCorpus(corpus, manifest);
run('checks/survey', 'real');
const selected = read('real-results')
  .filter(x => x.status === 'exact' && x.inputs)
  .map(x => x.name);
run('bridge/build', '--coverage');
run('checks/coverage');
run('checks/workload');
assert.ok(selected.length, 'No verified non-empty scenario. See analysis/real-results.json');
run('checks/variants');
const { rows, modes } = read('variants');
assert.equal(rows.length, modes.length * selected.length);
assert.ok(
  rows.every(row => row.stage === 'done' && !row.error),
  'Variant regression',
);
if (chrome || benchmark)
  run('checks/transport', ...(manifest || corpus ? ['--examples'] : []), ...selected);
if (benchmark) {
  run('checks/benchmark', 'chrome', 10, ...selected);
  run('checks/status');
}
