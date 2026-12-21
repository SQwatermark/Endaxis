import { projectSkillDiagnostics } from '../compiled/reference.mjs';
import { prepareBattle } from '../bridge/plan.mjs';
import { IndependentBattle } from '../bridge/battle.mjs';
import { BattleSession } from '../bridge/session.mjs';
import { publish } from '../bridge/publish.mjs';
import { scenario, makeEdit } from './scenario.mjs';

function canonical(object) {
  return JSON.stringify(object, (_, v) =>
    v instanceof Map || v instanceof Set
      ? [...v]
      : v && typeof v === 'object' && !Array.isArray(v)
        ? Object.fromEntries(
            Object.keys(v)
              .sort()
              .map(k => [k, v[k]]),
          )
        : v,
  );
}
export function verify(a, b, label) {
  const a0 = canonical(a),
    b0 = canonical(b);
  if (a0 !== b0) {
    let i = 0;
    while (i < a0.length && a0[i] === b0[i]) i++;
    throw Error(
      label +
        ' output mismatch at ' +
        i +
        ': ' +
        a0.slice(i - 42, i + 70) +
        ' | ' +
        b0.slice(i - 42, i + 70),
    );
  }
}
const consume = r => r.finalEnemyHealth + r.receiptEntries.length + r.finalResources.sp;
const now = () => performance.now();
const time = async (fn, n, value) => {
  const start = now();
  for (let i = 0; i < n; i++) {
    if (!Object.is(await fn(), value)) throw Error('Inconsistent output');
  }
  return now() - start;
};

async function measureOne(input, module, count, reverse, compare) {
  const x = await scenario(input),
    { svc, scenario: source, end } = x;
  const official = () => svc.simulate(source, end);
  const compile = () => prepareBattle(x.repository, source, end);
  const wasm = new IndependentBattle(module);
  const complete = () => {
    wasm.load(compile());
    return wasm.run();
  };
  const first = {};
  for (const [k, fn] of reverse
    ? [
        ['wasm', complete],
        ['ts', official],
      ]
    : [
        ['ts', official],
        ['wasm', complete],
      ]) {
    const start = now();
    await fn();
    first[k] = now() - start;
  }
  const ref = await official();
  const plan = compile();
  const resident = new IndependentBattle(module, structuredClone(plan));
  const reset = () => {
    resident.reset();
    return resident.run();
  };
  verify(ref, complete(), 'full');
  verify(ref, reset(), 'clone');
  const raw = new BattleSession(module, plan);
  const trace = raw.run(),
    final = raw.read();
  verify(ref, publish(plan, final, trace), 'project');
  const tasks = [];
  const add = (key, run, expected) => tasks.push({ key, run, expected });
  add('ts', async () => consume(await official()), consume(ref));
  add('wasm', () => consume(complete()), consume(ref));
  add('resident', () => consume(reset()), consume(ref));
  add('compile', () => compile().data.length, plan.data.length);
  add(
    'kernel',
    () => {
      raw.reset();
      return raw.run().length;
    },
    trace.length,
  );
  add('publish', () => consume(publish(plan, final, trace)), consume(ref));
  const edit = makeEdit(x, plan);
  let edited;
  if (edit) {
    const { cut, changed, id, frame, index } = edit;
    const expected = await svc.simulate(changed, end);
    edited = expected;
    const live = svc.createCombatSession(source, end);
    live.advanceToFrame(cut);
    const saved = live.runtime.save();
    const runTS = () => {
      const inputs = live.compiled.inputs.map((v, i) => (i === index ? { ...v, frame } : v));
      const branch = live.fork(saved, { ...live.compiled, inputs });
      branch.advanceToFrame(end);
      const result = branch.collectResult();
      return Object.freeze({ ...result, ...projectSkillDiagnostics(result.receiptEntries) });
    };
    const branch = new IndependentBattle(module, plan);
    branch.advance(cut);
    const token = branch.save();
    const runWasm = () => {
      branch.restore(token);
      branch.retime(id, frame);
      return branch.run();
    };
    verify(expected, runTS(), 'TS branch');
    verify(expected, runWasm(), 'wasm branch');
    add('tsEdit', () => consume(runTS()), consume(expected));
    add('wasmEdit', () => consume(runWasm()), consume(expected));
  }
  if (compare) {
    const runs = await compare(input, edit);
    for (const { name, run, afterEdit } of runs) {
      const expected = afterEdit ? edited : ref;
      verify(expected, await run(), name);
      add(name, () => consume(run()), consume(expected));
    }
  }
  const samples = {};
  for (const task of tasks) {
    task.reps = 1;
    await time(task.run, 2, task.expected);
    for (;;) {
      const ms = await time(task.run, task.reps, task.expected);
      if (ms >= 5 || task.reps >= 128) break;
      task.reps *= 2;
    }
    samples[task.key] = { reps: task.reps, ms: [] };
  }
  for (let i = 0; i < count; i++) {
    // 交替轮转任务，防止某个测项总出现在预热前或 GC 后。
    const order = tasks.slice(i % tasks.length).concat(tasks.slice(0, i % tasks.length));
    if ((i % 2 === 0) !== reverse) order.reverse();
    for (const task of order) {
      const ms = await time(task.run, task.reps, task.expected);
      samples[task.key].ms.push(ms / task.reps);
    }
  }
  return {
    i: input.i,
    frames: end - plan.initial,
    casts: plan.meta.casts.length - 1,
    entries: ref.receiptEntries.length,
    hits: final.hits,
    bytes: resident.bytes,
    plan: plan.data.byteLength,
    trace: trace.byteLength,
    cut: edit?.cut,
    first,
    samples,
  };
}

export async function measure({ bytes, inputs, count, reverse }, compare) {
  const start = now();
  const module = new WebAssembly.Module(bytes);
  const init = now() - start;
  const rows = [];
  for (const x of reverse ? inputs.toReversed() : inputs) {
    if (typeof postMessage === 'function') postMessage({ progress: 'Scenario ' + x.i });
    try {
      rows.push(await measureOne(x, module, count, reverse, compare));
    } catch (e) {
      throw Error('#' + x.i + ' ' + e.stack?.slice(0, 800));
    }
  }
  return { init, rows };
}
