import { readFileSync } from 'node:fs';
import { chrome } from '../browser.mjs';
import { files, summarize } from '../checks/benchmark.mjs';
import { fixtures, options } from './cases.mjs';

// 保持手写原型的输入、改帧操作、计时边界和预热方式。只有原型能完整计算的轴能参与比较。
async function runWorker({ data }) {
  try {
    const { measure } = await import('/checks/measure.mjs');
    const { scenario, prepare } = await import('/aot/host.mjs');
    const { openKernel } = await import('/aot/wire.mjs');
    const kernels = await Promise.all(
      Object.entries(data.kernels).map(async ([name, file]) => [
        name,
        await WebAssembly.compileStreaming(fetch('/' + file)),
      ]),
    );
    const result = await measure(data, async (input, edit) => {
      const { repository, scenario: source, end } = await scenario(input);
      const runs = [];
      for (const [name, module] of kernels) {
        function create() {
          const prepared = prepare(repository, source, end);
          return prepared.bind(openKernel(module, prepared.input, prepared.definitions));
        }
        runs.push({ name, run: () => create().run() });
        if (!edit) continue;
        const branch = create();
        branch.advance(edit.cut);
        const cut = branch.save();
        runs.push({
          name: name + 'Edit',
          afterEdit: true,
          run() {
            branch.retime(cut, edit.id, edit.frame);
            return branch.run();
          },
        });
      }
      return runs;
    });
    postMessage({ result });
  } catch (error) {
    postMessage({ error: error.stack?.slice(0, 1100) });
  }
}
const opts = options({ rounds: { type: 'string', default: '5' }, baseline: { type: 'string' } });
const kernels = { aot: 'compiled/kernel.wasm' };
if (opts.baseline !== undefined) {
  if (!/^[\w-]+\.wasm$/.test(opts.baseline)) throw Error('Expected a .wasm filename in compiled/');
  kernels.baseline = 'compiled/' + opts.baseline;
}
const count = Number(opts.rounds);
if (!Number.isSafeInteger(count) || count < 1) throw Error('Expected a positive --rounds value');
const inputs = await fixtures(opts);
const bytes = new Uint8Array(readFileSync(new URL('../compiled/battle.wasm', import.meta.url)));
const passes = await chrome(
  [
    ...files,
    ...Object.values(kernels),
    'compiled/aot-reference.mjs',
    'aot/host.mjs',
    'aot/wire.mjs',
  ],
  `self.onmessage=${runWorker.toString()};`,
  [false, true].map(reverse => ({ bytes, inputs, count, reverse, kernels })),
);
const rows = summarize(passes);
for (const row of rows) console.log(JSON.stringify(row));
for (const suffix of ['', 'Edit']) {
  const selected = rows.filter(row => row.timings['ts' + suffix]);
  if (!selected.length) continue;
  const times = name => selected.map(row => row.timings[name + suffix][1]);
  const sum = name => times(name).reduce((a, b) => a + b, 0);
  const ts = times('ts');
  const total = {
    chrome: passes[0].chrome,
    rounds: count * 2,
    task: suffix || 'full',
    rows: ts.length,
  };
  for (const name of ['ts', 'wasm', ...Object.keys(kernels)]) {
    total[name] = {
      ms: sum(name),
      speed: sum('ts') / sum(name),
      faster: times(name).filter((t, i) => t < ts[i]).length,
    };
  }
  console.log(JSON.stringify(total));
}
