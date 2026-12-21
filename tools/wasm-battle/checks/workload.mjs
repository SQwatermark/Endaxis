// 独立运行全量 TS 参照，避免用“首个不支持的参数”推测一条轴的全部需求。
// 回执仅用于统计。编译器及 Wasm 不读取这份记录。
import fs from 'node:fs';
import { strict as assert } from 'node:assert';
import { corpusInput } from './support.mjs';
const output = import.meta.dirname + '/../analysis/';
const read = name => JSON.parse(fs.readFileSync(output + name + '.json', 'utf8'));
const { actions, conditions } = read('coverage');
const scenarios = read('real-results').filter(r => r.casts);
const fresh = () => ({
  scenarios: 0,
  casts: 0,
  hits: 0,
  entries: 0,
  events: {},
  actions: {},
  conditions: {},
});
const full = fresh(),
  matched = fresh();
const add = (bag, name, n) => {
  bag[name] = (bag[name] ?? 0) + n;
};
const deposit = (bag, items) => {
  for (const [key, n] of Object.entries(items)) {
    const record = (bag[key] ??= { scenarios: 0, entries: 0 });
    record.scenarios++;
    record.entries += n;
  }
};
let needHealingOrSlot = 0;
for (const item of scenarios) {
  const { svc, scenario, end } = await corpusInput(Number(item.name));
  const result = await svc.simulate(scenario, end);
  const events = {},
    steps = {},
    predicates = {};
  for (const { event, data } of result.receiptEntries) {
    add(events, event, 1);
    if (event === 'CombatStepReached') add(steps, data.kind, 1);
    if (event === 'CombatConditionEvaluated') add(predicates, data.kind, 1);
  }
  if (events.HealingApplied || steps.changeSkillSlot) needHealingOrSlot++;
  const collect = table => {
    table.scenarios++;
    table.casts += item.casts;
    table.entries += result.receiptEntries.length;
    table.hits += events.DamageApplied ?? 0;
    deposit(table.events, events);
    deposit(table.actions, steps);
    deposit(table.conditions, predicates);
  };
  collect(full);
  if (item.status === 'exact') {
    assert.equal(item.entries, result.receiptEntries.length);
    assert.equal(item.hits, events.DamageApplied ?? 0);
    collect(matched);
  }
  svc.clearCache();
}
function filter(group, missing) {
  return Object.fromEntries(
    Object.entries(full[group])
      .filter(([k]) => (missing ? missing.includes(k) : !(k in matched[group])))
      .sort((a, b) => b[1].scenarios - a[1].scenarios),
  );
}
const gaps = {
  eventsNotObserved: filter('events'),
  actionsWithoutCase: filter('actions', actions.missing),
  conditionsWithoutCase: filter('conditions', conditions.missing),
};
const shares = Object.fromEntries(
  ['scenarios', 'casts', 'hits', 'entries'].map(key => [
    key,
    {
      matched: matched[key],
      full: full[key],
      percent: full[key] ? (100 * matched[key]) / full[key] : null,
    },
  ]),
);
fs.writeFileSync(
  output + 'workload.json',
  JSON.stringify({ shares, needHealingOrSlot, gaps, full, matched }, null, 2) + '\n',
);
console.table(shares);
console.log(
  'Observed in the reference',
  full.events.HealingApplied?.scenarios ?? 0,
  'scenarios with heals,',
  full.actions.changeSkillSlot?.scenarios ?? 0,
  'with an explicit slot change,',
  needHealingOrSlot,
  'with either',
);
