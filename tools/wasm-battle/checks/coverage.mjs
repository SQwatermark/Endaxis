import fs from 'node:fs';
import ts from 'typescript';
import { strict as assert } from 'node:assert';
import { corpusInput, module, exact } from './support.mjs';
import { Builder } from '../bridge/plan.mjs';
import { enums } from '../bridge/schema.mjs';
import { BattleSession } from '../bridge/session.mjs';
import { publish } from '../bridge/publish.mjs';
import { prepareRuntime } from '../compiled/reference.mjs';

const root = import.meta.dirname + '/..';
const read = name => JSON.parse(fs.readFileSync(root + '/' + name, 'utf8'));
const rows = read('analysis/real-results.json');
const audit = new WebAssembly.Module(fs.readFileSync(root + '/compiled/audit.wasm'));
const file = ts.createSourceFile(
  'commands.mjs',
  fs.readFileSync(root + '/bridge/commands.mjs', 'utf8'),
  ts.ScriptTarget.Latest,
  true,
  ts.ScriptKind.JS,
);
function cases(name) {
  const fn = file.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === name);
  const sw = fn.body.statements.find(s => ts.isSwitchStatement(s));
  return new Set(sw.caseBlock.clauses.filter(ts.isCaseClause).map(n => n.expression.text));
}
function inventory(all, fn) {
  const emitted = cases(fn);
  return {
    declared: all.length,
    converter: all.filter(k => emitted.has(k)).sort(),
    missing: all.filter(k => !emitted.has(k)).sort(),
    outside: [...emitted].filter(k => !all.includes(k)).sort(),
  };
}

const actions = inventory(Object.keys(read('compiled/actions.json')), 'commands');
const conditions = inventory(read('compiled/conditions.json'), 'predicate');
const signalSites = new Set(
  fs
    .readdirSync(root + '/rust')
    .filter(x => x.endsWith('.rs'))
    .flatMap(x =>
      [...fs.readFileSync(root + '/rust/' + x, 'utf8').matchAll(/Signal::(\w+)/g)].map(m => m[1]),
    ),
);
const attempts = {},
  unmapped = {},
  deferred = {},
  samples = [];
// 只给与参照端完整结果一致的方案记账。审计构建还要与正常版本逐字节对齐。
for (const entry of rows.filter(x => x.status === 'exact' && x.inputs > 0)) {
  const { svc, repository, scenario, end } = await corpusInput(+entry.name);
  const hooks = [];
  class AuditedBuilder extends Builder {
    hook(...args) {
      const hook = super.hook(...args);
      hooks.push(hook);
      return hook;
    }
  }
  const builder = new AuditedBuilder(prepareRuntime(repository, scenario, end).compiled);
  const plan = builder.build(scenario, end);
  const live = new BattleSession(module, plan);
  const raw = live.run();
  exact(await svc.simulate(scenario, end), publish(plan, live.read(), raw));
  const m = new WebAssembly.Instance(audit).exports;
  assert.equal(m.abi() >>> 0, plan.abi);
  const ptr = m.reserve(plan.words);
  new Float64Array(m.memory.buffer, ptr, plan.words).set(plan.data);
  m.load();
  const length = m.advance(end);
  assert.equal(length, raw.length);
  assert.ok(
    Buffer.from(raw.buffer).equals(Buffer.from(m.memory.buffer, m.output(), length * 8)),
    'instrumentation changed events',
  );
  const counts = new Uint32Array(m.memory.buffer, m.visits(), builder.code.length);
  const seen = new Set();
  for (const [index, count] of counts.entries()) {
    const { name } = plan.meta.instructions[index + 1];
    if (!count) {
      if (builder.code[index].op.kind === 'Fail') deferred[name] = (deferred[name] ?? 0) + 1;
      continue;
    }
    seen.add(name);
    const row = (attempts[name] ??= { visits: 0, scenarios: 0 });
    row.visits += count;
  }
  for (const k of seen) attempts[k].scenarios++;
  for (const h of [...hooks, ...builder.combos]) {
    const name = enums.Signal[h.event - 1];
    if (!signalSites.has(name)) unmapped[name] = (unmapped[name] ?? 0) + 1;
  }
  samples.push({ i: +entry.name, kinds: seen.size, visits: counts.reduce((s, x) => s + x, 0) });
}
actions.visited = actions.converter.filter(v => attempts[v]);
actions.unobserved = actions.converter.filter(v => !attempts[v]);
const summary = { actions, conditions, attempts, unmapped, deferred, samples };
fs.writeFileSync(root + '/analysis/coverage.json', JSON.stringify(summary, null, 2) + '\n');
console.log(
  'exact inputs',
  samples.length,
  'action cases',
  actions.converter.length,
  'of',
  actions.declared,
  'visited',
  actions.visited.length,
  'predicates',
  conditions.converter.length,
  'of',
  conditions.declared,
);
console.log('non-contract cases', actions.outside, 'unmapped signals', unmapped);
console.log('not dispatched', actions.missing.join(' '));
