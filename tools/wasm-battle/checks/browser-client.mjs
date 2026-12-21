import { prepareBattle } from '../bridge/plan.mjs';
import {
  fromSimulationWorkerResult,
  projectSkillDiagnostics,
  restoreCombatReceiptView,
} from '../compiled/reference.mjs';
import { scenario, makeEdit } from './scenario.mjs';
import { verify } from './measure.mjs';

function expect(value, message) {
  if (!value) throw Error(message);
}
function client(worker) {
  let serial = 0;
  return (command, fields = {}, { transfer = [], failure = false, base } = {}) =>
    new Promise((resolve, reject) => {
      const id = ++serial;
      let prefix = base && { source: base, length: base.length };
      let chunks = 0;
      worker.onerror = e => reject(Error(e.message + ' ' + e.filename + ':' + e.lineno));
      worker.onmessage = ({ data }) => {
        try {
          expect(data.id === id, 'Unexpected reply id');
          if ('receiptChunk' in data || 'result' in data)
            expect(data.receiptPrefix === (base?.length ?? 0), 'Wrong shared receipt prefix');
          if ('receiptChunk' in data) {
            const source = restoreCombatReceiptView(data.receiptChunk, 'take', prefix);
            prefix = { source, length: source.length };
            chunks++;
            return;
          }
          expect(data.ok === !failure, 'Bad reply ' + command + ' ' + id + ' ' + data.message);
          if (!data.result) return resolve(data);
          const result = fromSimulationWorkerResult(data.result, prefix);
          expect(result.receiptHistory.length === data.entries, 'Wrong total receipt count');
          resolve({ ...data, chunks, result });
        } catch (error) {
          reject(error);
        }
      };
      worker.postMessage({ id, command, ...fields }, transfer);
    });
}

export async function exercise(inputs, count = 1) {
  const module = await WebAssembly.compileStreaming(fetch('/compiled/battle.wasm'));
  const worker = new Worker('/worker.mjs', { type: 'module' });
  const call = client(worker),
    rows = [];
  try {
    await call('initialize', { module });
    for (const input of inputs) {
      const test = await scenario(input),
        { svc, scenario: source, end } = test;
      const plan = prepareBattle(test.repository, source, end);
      const official = await svc.simulate(source, end);
      const edit = makeEdit(test, plan);
      const cut = edit?.cut ?? Math.floor((end + plan.initial) / 2);
      // 战前切面可以早于 0 帧。保留整轴的编译边界，单独推进正式会话到该切面。
      const reference = svc.createCombatSession(source, end);
      reference.advanceToFrame(cut);
      const prefix = reference.collectResult();
      const expectedCut = { ...prefix, ...projectSkillDiagnostics(prefix.receiptEntries) };
      const expected = edit ? await svc.simulate(edit.changed, end) : official;
      const loadMs = performance.now();
      await call('load', { plan }, { transfer: [plan.data.buffer] });
      const loaded = performance.now() - loadMs;
      expect(!plan.data.byteLength, 'program was cloned');
      const partial = await call('run', { frame: cut });
      const cutResult = partial.result;
      verify(expectedCut, cutResult, 'prefix ' + input.i);
      const { checkpoint, entries } = await call('save');
      const full = await call('run');
      verify(official, full.result, 'full ' + input.i);
      let editedChunks;
      const branch = async () => {
        await call('restore', { checkpoint });
        if (edit) await call('retime', { castId: edit.id, frame: edit.frame });
        const reply = await call('run', { from: checkpoint }, { base: cutResult.receiptHistory });
        editedChunks = reply.chunks;
        return reply.result;
      };
      verify(expected, await branch(), 'edited ' + input.i);
      await call('run', { from: checkpoint + 1 }, { failure: true });
      const ms = [];
      for (let j = 0; j < count; j++) {
        const start = performance.now();
        const run = await branch();
        ms.push(performance.now() - start);
        expect(
          run.finalEnemyHealth === expected.finalEnemyHealth &&
            run.receiptEntries.length === expected.receiptEntries.length,
          'repeated branch',
        );
      }
      await call('release', { checkpoint });
      await call('restore', { checkpoint }, { failure: true });
      await call('reset');
      const reload = await call('run');
      verify(official, reload.result, 'reset ' + input.i);
      rows.push({
        i: input.i,
        entries,
        full: full.entries,
        fullChunks: full.chunks,
        editedChunks,
        edited: expected.receiptEntries.length,
        cut,
        modified: !!edit,
        wasmBytes: reload.bytes,
        loaded,
        ms,
      });
    }
    return { rows };
  } finally {
    worker.terminate();
  }
}
