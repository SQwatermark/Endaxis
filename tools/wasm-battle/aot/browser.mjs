import { chrome } from '../browser.mjs';
import { fixtures, options } from './cases.mjs';

// 这个函数在 Chrome 页面中执行。比较留在页面内，避免调试协议丢失 Map、Set 或特殊数字。
async function verify({ inputs, edits }) {
  const { middleEdit, editedScenario } = await import('/aot/edits.mjs');
  const { prepare, scenario } = await import('/aot/host.mjs');
  const { fromSimulationWorkerResult, projectSkillDiagnostics, restoreCombatReceiptView } =
    await import('/compiled/aot-reference.mjs');
  function exact(a, b, path, seen = new WeakMap()) {
    if (Object.is(a, b)) return;
    if (
      !a ||
      !b ||
      typeof a !== 'object' ||
      typeof b !== 'object' ||
      Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)
    )
      throw Error(path + ' differs: ' + String(a) + ' != ' + String(b));
    if (seen.get(a)?.has(b)) return;
    if (!seen.has(a)) seen.set(a, new WeakSet());
    seen.get(a).add(b);
    if (a instanceof Map || a instanceof Set) return exact([...a], [...b], path, seen);
    if (Array.isArray(a)) exact(a.length, b.length, path + '.length');
    const keys = Object.keys(a);
    exact(keys.length, Object.keys(b).length, path + '.keys');
    for (const key of keys) {
      if (!Object.hasOwn(b, key)) throw Error(path + '.' + key + ' missing');
      exact(a[key], b[key], path + '.' + key, seen);
    }
  }

  const worker = new Worker('/worker.mjs', { type: 'module' });
  let serial = 0,
    previous;
  const call = (kind, args = {}) => {
    let timer;
    return new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(Error('No response to ' + kind)), 30000);
      const id = ++serial;
      let prefix,
        shared,
        chunks = 0;
      worker.onerror = event =>
        reject(Error(event.message + ' ' + event.filename + ':' + event.lineno));
      worker.onmessageerror = () => reject(Error('Unreadable Worker reply'));
      worker.onmessage = ({ data }) => {
        try {
          exact(id, data.id, 'request');
          if (data.ok === false) throw Error(data.stack ?? data.message);
          if (!data.result && !data.receiptChunk) {
            if (kind === 'reset' || kind === 'open') previous = undefined;
            return resolve(data);
          }
          if (shared === undefined) {
            shared = data.receiptPrefix;
            if (shared) prefix = { source: previous.history, length: shared };
          }
          exact(shared, data.receiptPrefix, 'chunk prefix');
          if (data.receiptChunk) {
            const source = restoreCombatReceiptView(data.receiptChunk, 'take', prefix);
            prefix = { source, length: source.length };
            chunks++;
            return;
          }
          const result = fromSimulationWorkerResult(data.result, prefix);
          previous = { id, history: result.receiptHistory };
          resolve({ result, shared, chunks });
        } catch (error) {
          reject(error);
        }
      };
      worker.postMessage({ id, kind, receiptBaseId: previous?.id, ...args });
    }).finally(() => clearTimeout(timer));
  };
  const compare = (reply, result, shared, label) => {
    exact(shared, reply.shared, label + '.prefix');
    exact(structuredClone(result), structuredClone(reply.result), label);
  };

  async function reject(kind, args, message) {
    try {
      await call(kind, args);
    } catch (error) {
      if (error.message.includes(message)) return;
      throw error;
    }
    throw Error(kind + ' accepted invalid input');
  }
  const rows = [];
  try {
    for (const fixture of inputs) {
      const { svc, repository, scenario: source, end } = await scenario(fixture);
      const edit = edits && middleEdit(source, prepare(repository, source, end));
      const { initial } = await call('open', { project: fixture.data, index: fixture.index });
      const cut = edit?.cut ?? Math.floor((initial + end) / 2);
      const reference = svc.createCombatSession(source, end);
      reference.advanceToFrame(cut);
      const partial = reference.collectResult();
      const full = await svc.simulate(source, end);
      const shared = partial.receiptEntries.length;
      await call('advance', { frame: cut });
      compare(
        await call('collect'),
        { ...partial, ...projectSkillDiagnostics(partial.receiptEntries) },
        0,
        'cut',
      );
      const { checkpoint } = await call('save');
      compare(await call('run'), full, shared, 'continue');
      await call('restore', { checkpoint });
      compare(await call('run'), full, shared, 'restore');
      if (edit) {
        const changed = editedScenario(source, edit);
        await call('retime', { checkpoint, castId: edit.id, frame: edit.frame });
        compare(await call('run'), await svc.simulate(changed, end), shared, 'retime');
      }
      await call('release', { checkpoint });
      await reject('restore', { checkpoint }, 'Checkpoint does not belong');
      await call('reset');
      const reset = await call('run');
      compare(reset, full, 0, 'reset');
      compare(await call('collect'), full, full.receiptEntries.length, 'repeat');
      compare(await call('collect', { receiptBaseId: -1 }), full, 0, 'discarded base');
      rows.push({
        case: fixture.i,
        cut,
        shared,
        entries: full.receiptEntries.length,
        chunks: reset.chunks,
        edited: !!edit,
      });
    }
    await reject('open', { project: '{}', index: 0 }, 'Invalid document');
    await reject('run', {}, 'No battle loaded');
    return { rows };
  } finally {
    worker.terminate();
  }
}

const opts = options({ edits: { type: 'boolean' } });
const [report] = await chrome(
  [
    'compiled/kernel.wasm',
    'compiled/aot-reference.mjs',
    'aot/worker.mjs',
    'aot/edits.mjs',
    'aot/host.mjs',
    'aot/wire.mjs',
    'checks/scenario.mjs',
  ],
  "import './aot/worker.mjs';",
  [{ inputs: await fixtures(opts), edits: opts.edits }],
  verify,
);
console.log(JSON.stringify(report));
