import { BattleSession } from './session.mjs';
import { receiptStream, project } from './publish.mjs';

// 在 Worker 中可直接接收编译好的、可结构化克隆的 plan。会话不依赖项目、仓库或正式模拟器。
export class IndependentBattle {
  #runtime;
  #stream;
  #cuts = new Map();
  #dirty = true;
  constructor(module, plan) {
    this.#runtime = new BattleSession(module);
    if (plan) this.load(plan);
  }
  get isReady() {
    return !this.#dirty;
  }
  get frame() {
    return this.#runtime.frame;
  }
  get bytes() {
    return this.#runtime.bytes;
  }
  get plan() {
    return this.#runtime.plan;
  }
  load(plan) {
    let loaded = false;
    try {
      this.#runtime.load(plan);
      loaded = true;
    } finally {
      // 传输前被拒绝的请求仍保留当前会话。进入解码后，旧会话和回执都已失效。
      if (loaded || !this.#runtime.plan) {
        this.#dirty = !loaded;
        this.#cuts.clear();
        this.#stream = undefined;
      }
    }
  }
  reset() {
    this.#runtime.reset();
    this.#stream = undefined;
    this.#dirty = false;
  }
  #check() {
    if (this.#dirty) throw Error('Load or restore a valid battle first');
  }
  get receiptCount() {
    this.#check();
    return this.#stream?.length ?? 0;
  }
  advance(frame = this.plan?.end) {
    this.#check();
    if (this.#stream && this.frame === frame) return;
    if (!Number.isSafeInteger(frame) || frame < this.frame || frame > this.plan.end)
      throw RangeError('Invalid stop frame');
    this.#dirty = true;
    this.#stream ??= receiptStream(this.plan);
    this.#runtime.advance(frame, this.#stream.append);
    this.#dirty = false;
  }
  collect() {
    this.#check();
    if (!this.#stream) throw Error('Advance before collecting');
    return project(this.plan, this.#runtime.read(), { history: this.#stream.history() });
  }
  run() {
    this.advance();
    return this.collect();
  }
  save() {
    this.#check();
    const token = this.#runtime.save();
    this.#cuts.set(token, this.#stream?.save());
    return token;
  }
  restore(token) {
    this.#runtime.restore(token);
    const prefix = this.#cuts.get(token);
    this.#stream = prefix ? receiptStream(this.plan, prefix) : undefined;
    this.#dirty = false;
  }
  release(token) {
    this.#runtime.release(token);
    this.#cuts.delete(token);
  }
  retime(castId, frame) {
    this.#check();
    if (typeof castId !== 'string') throw RangeError('Unknown input');
    const index = this.plan.meta.casts.findIndex(v => v?.anchor === castId);
    if (index < 1) throw RangeError('Unknown input');
    this.#runtime.retime(index - 1, frame);
  }
}
