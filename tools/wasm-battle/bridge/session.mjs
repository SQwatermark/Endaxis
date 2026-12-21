import { Unsupported } from './errors.mjs';
import { ABI, enums } from './schema.mjs';

export function* events(raw) {
  for (let i = 0; i < raw.length;) {
    const name = enums.Event[raw[i] - 1],
      frame = raw[i + 1],
      size = raw[i + 2];
    if (!name || !Number.isInteger(size) || size < 0 || i + 3 + size > raw.length)
      throw Error('Truncated trace at ' + i);
    yield [name, frame, raw.subarray(i + 3, i + 3 + size)];
    i += 3 + size;
  }
}

export class BattleSession {
  #wasm;
  #cuts = new Map();
  #frame = 0;
  #fault = false;
  #plan;
  constructor(module, plan) {
    if (WebAssembly.Module.imports(module).length) throw Error('Unexpected host dependency');
    this.#wasm = new WebAssembly.Instance(module).exports;
    if (typeof this.#wasm.abi !== 'function' || this.#wasm.abi() >>> 0 !== ABI)
      throw Error('Kernel ABI mismatch');
    if (plan) this.load(plan);
  }
  get plan() {
    return this.#plan;
  }
  get frame() {
    return this.#frame;
  }
  get bytes() {
    return this.#wasm.memory.buffer.byteLength;
  }
  load(plan) {
    if (plan?.abi !== ABI) throw Error('Program ABI mismatch');
    if (
      !(plan.data instanceof Float64Array) ||
      !plan.words ||
      plan.data.length !== plan.words ||
      plan.data[0] !== plan.initial ||
      plan.data[1] !== plan.end
    )
      throw Error('Invalid compiled program');
    const m = this.#wasm;
    this.#fault = true;
    this.#plan = undefined;
    this.#cuts.clear();
    const ptr = m.reserve(plan.data.length);
    new Float64Array(m.memory.buffer, ptr, plan.data.length).set(plan.data);
    m.load();
    this.#frame = plan.initial;
    this.#fault = false;
    this.#plan = plan;
  }
  reset() {
    if (!this.plan) throw Error('No compiled battle loaded');
    this.#wasm.reset();
    this.#frame = this.plan.initial;
    this.#fault = false;
  }
  #check() {
    if (this.#fault) throw Error('Faulted combat session, restore or reset first');
    if (!this.plan) throw Error('No compiled battle loaded');
  }
  run(stop = this.plan?.end) {
    this.#check();
    if (!Number.isSafeInteger(stop) || stop < this.#frame || stop > this.plan.end)
      throw RangeError('Invalid stop frame');
    const m = this.#wasm;
    this.#fault = true;
    const len = m.advance(stop),
      ptr = m.output();
    if (len < 0) {
      if (len === -1) throw RangeError('Rejected frame interval');
      const data = new Float64Array(m.memory.buffer, ptr);
      const msg =
        len === -2
          ? this.plan.meta.errors[data[1]]
          : String.fromCharCode(...data.subarray(1, data.indexOf(0, 1)));
      throw new Unsupported('frame ' + data[0] + ': ' + msg);
    }
    this.#fault = false;
    this.#frame = stop;
    // Wasm 增长内存会使旧视图失效。调用方只持有本次新增的回执。
    return new Float64Array(m.memory.buffer, ptr, len).slice();
  }
  read() {
    this.#check();
    const m = this.#wasm,
      len = m.status();
    const a = new Float64Array(m.memory.buffer, m.view(), len);
    const [frame, sp, returned, pause, hp, poise, main, next, seed, hits, damage, count] = a;
    let j = 12 + count;
    function records(size) {
      return Array.from({ length: a[j++] }, () => {
        const start = j;
        j += size;
        return Array.from(a.subarray(start, j));
      });
    }
    const result = {
      frame,
      sp,
      returned,
      pause,
      hp,
      poise,
      main,
      next,
      seed,
      hits,
      damage,
      energy: Array.from(a.subarray(12, j)),
      skills: records(5),
      objects: records(6),
      buffs: records(7),
      windows: records(4),
      cooldowns: records(3),
      global: records(3),
      shields: records(2),
      clocks: records(3),
    };
    if (j !== a.length || frame !== this.#frame) throw Error('Invalid state record');
    return result;
  }
  retime(i, frame) {
    this.#check();
    if (
      !Number.isSafeInteger(i) ||
      i < 0 ||
      i >= this.plan.meta.casts.length - 1 ||
      !Number.isSafeInteger(frame) ||
      frame < this.#frame ||
      frame > this.plan.end ||
      this.#wasm.retime(i, frame) !== 0
    )
      throw RangeError('Invalid or already submitted input');
  }
  save() {
    this.#check();
    const token = Object.freeze({ frame: this.#frame });
    this.#cuts.set(token, this.#wasm.save());
    return token;
  }
  restore(token) {
    if (!this.#cuts.has(token)) throw Error('Unrelated or released checkpoint');
    this.#wasm.restore(this.#cuts.get(token));
    this.#frame = token.frame;
    this.#fault = false;
  }
  release(token) {
    if (!this.#cuts.has(token)) throw Error('Unrelated or released checkpoint');
    this.#wasm.release(this.#cuts.get(token));
    this.#cuts.delete(token);
  }
}
