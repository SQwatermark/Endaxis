import assert from 'node:assert/strict';
import test from 'node:test';
import { assertKernelModules } from '../compiler/source.mjs';
import { translate } from '../compiler/translate.mjs';
import { compareKernel } from './support/kernel.mjs';

const input = body => `// src/core/combat/test.ts
function kernel() {
  return value => { ${body} };
}
export { kernel };
`;

test('拒绝将界面、项目解析、场景预处理或结果投影带进内核', () => {
  assertKernelModules([
    'src/application/simulation/combatInputSchedule.ts',
    'src/core/combat/runtime/combatRuntimeSession.ts',
  ]);
  for (const file of [
    'src/ui/TimelineEditor.vue',
    'src/core/project/serialization.ts',
    'src/core/projection/skillDiagnostics.ts',
    'src/application/simulation/scenarioSimulationRuntime.ts',
    'tools/wasm-battle/aot/session.ts',
    'src/data/projectGameDataRepository.ts',
  ])
    assert.throws(() => assertKernelModules([file]), /Host dependency/);
});

test('未覆盖的内建调用、匹配规则和分支语义在翻译阶段失败', () => {
  for (const [body, reason] of [
    ['return Math.random();', /Unsupported builtin/],
    ['return /^entries/g.test(value);', /Unsupported regular expression/],
    ['switch (value) {case 1: value++; case 2: return 0;}', /Switch fallthrough/],
  ])
    assert.throws(() => translate(input(body), { translatedOnly: true }), reason);
});

test('局部绑定、迭代期间的增删、短路和访问器保留 TS 执行顺序', async () => {
  const code = input(String.raw`
    const results = [];
    const callbacks = [];
    for (let i=0;i<4;i++) {
      if(i===2) continue;
      callbacks.push(()=>i);
    }
    for(const f of callbacks)results.push(f());
    const table = new Map([['a',1],['b',2],['c',3]]);
    for (const [key,n] of table) {
      results.push(key,n);
      if(key==='a'){table.delete('b');table.set('b',4);}
    }
    for(const [key,n] of value)results.push(key,n);
    const base = { get active() {results.push('read');return true;}, literal:'\\b\n\u0000' };
    const {active, ...rest} = base;
    results.push(Object.keys(base), active, rest.literal);
    const source = { a:1, get b() {results.push('b');return this.c;}, c:2, d:3 };
    const target = { set a(x) {results.push(x);source.c=4;delete source.d;} };
    Object.assign(target,source);
    results.push(target.b,target.c,Object.keys(target));
    results.push(({get c(){return 999;},...source}).c);
    results.push(value[9]?.[results.push('skipped')].name ?? null);
    return results;
  `);
  const [run, wasm] = await compareKernel(code, { translatedOnly: true });
  const values = [['x', -0], ['y', false], ['z']];
  assert.deepEqual(wasm(values), run(values));
});

test('基类字段、子类字段、原型方法和可选调用可同时按接收者读取', async () => {
  const code = `// src/core/combat/test.ts
var Parent = class {
  #base = 3;
  get amount(){return this.#base;}
  update(n) {this.#base += n;}
};
var Child = class extends Parent {
  #base = 4;
  get total(){return this.amount + this.#base;}
  update(n) { super.update(n); this.#base += 2*n; }
};
function kernel(){
  const a = new Parent();
  const b = new Child();
  return n=>{
    for (const target of [a, b, null]) target?.update(n);
    return [a.amount,b.amount,b.total];
  };
}
export {kernel};
`;
  const [run, wasm] = await compareKernel(code, { translatedOnly: true });
  for (const n of [0, 1, -2, 12.5]) assert.deepEqual(wasm(n), run(n));
});

test('局部直接调用和数组回调按引用更新捕获值，自定义同名方法可以保存函数', async () => {
  const code = input(`
    let total=0;
    function count(n){total+=n;return total;}
    const twice=n=>n*2;
    const items=value.slice();
    const a=items.map((v,i)=>{
      if(i===0)delete items[2];
      return count(twice(v));
    });
    const b=items.filter(v=>v>total/4);
    const custom={map(fn){this.saved=fn;}};
    custom.map(n=>n+total);
    total++;
    const c=items?.some(n=>n===total);
    return [a,b,c,custom.saved(5),total];
  `);
  const [run, wasm] = await compareKernel(code, { translatedOnly: true });
  for (const values of [[1, 2, 3, 4], [], [-2, 0, 3]]) assert.deepEqual(wasm(values), run(values));
});

test('静态字段更新保留访问器、副作用顺序、对象展开覆盖和删除后重新插入', async () => {
  const code = `// src/core/combat/test.ts
function state(){return {enabled:false,count:0};}
function kernel(){return value=>{
  const log=[];
  const a={before:1,...state(),after:2};
  const b={...state(),count:12};
  const c={get count(){log.push('get');return 3;},set count(n){log.push(n);}};
  const rhs=()=>{log.push('rhs');return value;};
  for(const target of [a,b,c])target.count+=rhs();
  delete a.count;
  a.count=8;
  const optional={head:1,...(rhs()?{count:rhs()}:{unused:rhs()}),tail:2};
  const before={...optional};
  optional.count=9;
  const copy={...optional,...{get count(){log.push('copy');return 1;}}};
  return [a,b,Object.keys(a),log,before,Object.keys(optional),copy];
};}
export {kernel};`;
  const [run, wasm] = await compareKernel(code, { translatedOnly: true });
  assert.deepEqual(wasm(1), run(1));
  assert.deepEqual(wasm(0), run(0));
});
