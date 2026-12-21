import fs from 'node:fs';
import { exact } from '../checks/difference.mjs';
import { kernel } from '../compiled/kernel.mjs';
import { fixtures, options } from './cases.mjs';
import { middleEdit, editedScenario } from './edits.mjs';
import { prepare, scenario } from './host.mjs';
import { openKernel } from './wire.mjs';

const opts = options({ rounds: { type: 'string', default: '5' }, edits: { type: 'boolean' } });
const rounds = Number(opts.rounds);
if (!Number.isSafeInteger(rounds) || rounds < 1) throw Error('Expected --rounds N with N >= 1');
const now = () => performance.now();
const bytes = fs.readFileSync(new URL('../compiled/kernel.wasm', import.meta.url));
const start = now();
const module = new WebAssembly.Module(bytes);
console.log(
  JSON.stringify({ node: process.version, rounds, bytes: bytes.length, moduleMs: now() - start }),
);

// 相同的输入、调度和投影。collect 单独统计快照和跨边界往返，避免将传输计入逐帧推进。
function resident(prepared, open) {
  const started = now();
  const dispatch = open(prepared.input);
  let collectMs;
  const battle = prepared.bind(command => {
    if (command.kind !== 'collect') return dispatch(command);
    const from = now();
    const result = dispatch(command);
    collectMs = now() - from;
    return result;
  });
  const openMs = now() - started;
  function run(expected, setup) {
    const begin = now();
    setup?.();
    const ready = now();
    battle.advance();
    const advanced = now();
    const result = battle.collect();
    const done = now();
    exact(expected, result, 'measured result');
    return {
      setupMs: setup ? ready - begin : openMs,
      advanceMs: advanced - ready,
      collectMs,
      projectMs: done - advanced - collectMs,
      totalMs: setup ? done - begin : openMs + done - ready,
    };
  }
  return { battle, run };
}

function medians(samples) {
  return Object.fromEntries(
    Object.keys(samples[0]).map(name => {
      const values = samples.map(s => s[name]).sort((a, b) => a - b);
      return [
        name,
        (values[Math.floor((values.length - 1) / 2)] + values[Math.floor(values.length / 2)]) / 2,
      ];
    }),
  );
}

// 首次运行、预热和逐字段对照都不参与中位数。交替执行顺序，保留原始时间供复查。
async function repeat(tasks) {
  const samples = [];
  const order = Object.keys(tasks);
  for (let i = 0; i <= rounds; i++) {
    const row = {};
    for (const name of order) row[name] = await tasks[name]();
    if (i) samples.push(row);
    order.reverse();
  }
  return {
    median: Object.fromEntries(order.map(name => [name, medians(samples.map(s => s[name]))])),
    samples,
  };
}

async function measure(fixture) {
  const { svc, repository, scenario: source, end } = await scenario(fixture);
  const first = now();
  const expected = await svc.simulate(source, end);
  const compiled = now();
  const prepared = prepare(repository, source, end);
  const prepareMs = now() - compiled;
  const ts = resident(prepared, kernel);
  const firstTs = ts.run(expected);
  const wasm = resident(prepared, input => openKernel(module, input, prepared.definitions));
  const firstWasm = wasm.run(expected);
  const row = {
    case: fixture.i,
    frames: end - prepared.initial,
    entries: expected.receiptEntries.length,
    first: { officialMs: compiled - first, prepareMs, ts: firstTs, wasm: firstWasm },
  };
  row.hot = await repeat({
    // 正式入口包含场景编译，单列为参考。等量比较使用下方两个常驻会话。
    official: async () => {
      const start = now();
      const result = await svc.simulate(source, end);
      const totalMs = now() - start;
      exact(expected, result, 'official');
      return { totalMs };
    },
    ts: () => ts.run(expected, ts.battle.reset),
    wasm: () => wasm.run(expected, wasm.battle.reset),
  });
  if (opts.edits) {
    const edit = middleEdit(source, prepared);
    if (!edit) return { ...row, edit: null };
    const edited = await svc.simulate(editedScenario(source, edit), end);
    function branch({ battle, run }) {
      battle.reset();
      const shared = battle.run(edit.cut).receiptEntries.length;
      const cut = battle.save();
      return {
        run() {
          const result = run(edited, () => battle.retime(cut, edit.id, edit.frame));
          exact(shared, battle.receiptPrefix, 'branch receipt prefix');
          return result;
        },
        release: () => battle.release(cut),
      };
    }
    const left = branch(ts),
      right = branch(wasm);
    row.edit = {
      cut: edit.cut,
      delta: edit.delta,
      ...(await repeat({ ts: left.run, wasm: right.run })),
    };
    left.release();
    right.release();
  }
  return row;
}

for (const fixture of await fixtures(opts)) console.log(JSON.stringify(await measure(fixture)));
