import { postSimulationResult, prepareProject } from '../compiled/aot-reference.mjs';
import { openKernel } from './wire.mjs';

// 模块只加载一次。项目在 Worker 内编译，战斗状态、切面及历史都不离开会话。
let module;
const cuts = new Map();
let battle, publishedId;

async function handle({ id, kind, project, index, frame, checkpoint, castId, receiptBaseId }) {
  if (kind === 'open') {
    // 新项目解析失败时，不允许后续命令误用上一场战斗或已失效的切面。
    battle = undefined;
    cuts.clear();
    publishedId = undefined;
    module ??= await WebAssembly.compileStreaming(
      fetch(new URL('../compiled/kernel.wasm', import.meta.url)),
    );
    const prepared = await prepareProject(project, index);
    battle = prepared.bind(openKernel(module, prepared.input, prepared.definitions));
    return postMessage({ id, ok: true, initial: prepared.initial, end: prepared.end });
  }
  if (!battle) throw Error('No battle loaded');
  switch (kind) {
    case 'advance':
      battle.advance(frame);
      break;
    case 'save':
      cuts.set(id, battle.save());
      return postMessage({ id, ok: true, checkpoint: id });
    case 'restore':
      battle.restore(cuts.get(checkpoint));
      break;
    case 'retime':
      battle.retime(cuts.get(checkpoint), castId, frame);
      break;
    case 'release':
      battle.release(cuts.get(checkpoint));
      cuts.delete(checkpoint);
      break;
    case 'reset':
      battle.reset();
      publishedId = undefined;
      break;
    case 'collect':
    case 'run': {
      const result = kind === 'run' ? battle.run(frame) : battle.collect();
      // 上一份结果可能已被主线程丢弃。只有双方都持有相同基线才能省略前缀。
      const prefix =
        publishedId !== undefined && publishedId === receiptBaseId ? battle.receiptPrefix : 0;
      publishedId = undefined;
      postSimulationResult(id, result, [], prefix, message => postMessage(message));
      publishedId = id;
      return;
    }
    default:
      throw Error('Unknown battle command');
  }
  postMessage({ id, ok: true });
}

// open 是异步的，后续请求按到达顺序等待，防止旧会话接收新项目的命令。
let queue = Promise.resolve();
self.onmessage = ({ data }) => {
  queue = queue
    .then(() => handle(data))
    .catch(error => {
      postMessage({ id: data.id, ok: false, message: error.message, stack: error.stack });
    });
};
