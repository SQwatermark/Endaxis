import { IndependentBattle } from './battle.mjs';
import { toSimulationWorkerResult } from '../compiled/reference.mjs';
export { IndependentBattle };

// 一个 Worker 对应一个战斗。主线程只传编译后的程序和修改命令，不持有 Rust 的内存地址。
export function createHandler(module) {
  const battle = new IndependentBattle(module);
  const cuts = new Map();
  let serial = 0,
    base;
  function requireCut(id) {
    const x = cuts.get(id);
    if (!x) throw Error('Unknown checkpoint');
    return x;
  }
  return request => {
    const { id, command, frame, checkpoint } = request;
    try {
      let saved,
        result,
        receiptPrefix = 0;
      switch (command) {
        case 'load':
          battle.load(request.plan);
          cuts.clear();
          base = undefined;
          break;
        case 'reset':
          battle.reset();
          base = undefined;
          break;
        case 'save':
          saved = ++serial;
          cuts.set(saved, { token: battle.save(), count: battle.receiptCount });
          base = saved;
          break;
        case 'restore':
          battle.restore(requireCut(checkpoint).token);
          base = checkpoint;
          break;
        case 'release':
          battle.release(requireCut(checkpoint).token);
          cuts.delete(checkpoint);
          if (base === checkpoint) base = undefined;
          break;
        case 'retime':
          battle.retime(request.castId, frame);
          break;
        case 'advance':
          battle.advance(frame);
          break;
        case 'run':
          if (request.from !== undefined) {
            if (request.from !== base) throw Error('Receipt prefix belongs to a different branch');
            receiptPrefix = requireCut(base).count;
          }
          battle.advance(frame);
          result = toSimulationWorkerResult(battle.collect(), receiptPrefix);
          break;
        default:
          throw Error('Unknown battle command');
      }
      return {
        id,
        ok: true,
        frame: battle.frame,
        bytes: battle.bytes,
        entries: battle.receiptCount,
        ...(saved ? { checkpoint: saved } : {}),
        ...(result ? { result, receiptPrefix } : {}),
      };
    } catch (error) {
      return { id, ok: false, error: error.name, message: error.message };
    }
  };
}
export function connectWorker(port) {
  let handle;
  port.onmessage = ({ data }) => {
    if (data.command === 'initialize') {
      try {
        handle = createHandler(data.module);
        port.postMessage({ id: data.id, ok: true });
      } catch (err) {
        port.postMessage({ id: data.id, ok: false, error: err.name, message: err.message });
      }
    } else {
      port.postMessage(
        handle ? handle(data) : { id: data.id, ok: false, message: 'Missing WebAssembly module' },
      );
    }
  };
}
