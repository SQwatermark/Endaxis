import { strict as assert } from 'node:assert';
import { setup, compare, exact, module } from './support.mjs';
import { exampleInputs } from './examples.mjs';
import { scenario, makeEdit } from './scenario.mjs';
import { expand, publish } from '../bridge/publish.mjs';
import { BattleSession } from '../bridge/session.mjs';

export async function verifyCuts(x, frames, edits = []) {
  const { plan, session } = setup(x);
  const reference = await x.svc.simulate(x.scenario, x.end);
  const original = session.run(),
    endState = session.read();
  exact(reference, publish(plan, endState, original));
  session.reset();
  const other = new BattleSession(module, plan);
  const cuts = [];
  let prefix = null,
    consumed = 0;
  for (const f of frames) {
    const next = session.run(f);
    prefix = expand(plan, next, prefix);
    consumed += next.length;
    const token = session.save();
    cuts.push({ prefix, token, consumed, f, at: session.read() });
    assert.equal(session.run(f).length, 0);
  }
  for (const cut of cuts.toReversed()) {
    const { token, f, prefix, consumed, at } = cut;
    assert.throws(() => other.restore(token));
    session.restore(token);
    exact(at, session.read(), 'restored@' + f);
    const trace = session.run();
    assert.ok(
      Buffer.from(original.buffer, consumed * 8).equals(Buffer.from(trace.buffer)),
      'trace @' + f,
    );
    exact(endState, session.read(), 'state@' + f);
    exact(reference, publish(plan, endState, trace, prefix), 'result@' + f);
  }
  for (const [at, i, frame] of edits) {
    const { token, prefix } = cuts.find(c => c.f === at);
    session.restore(token);
    session.retime(i, frame);
    const { scenario } = x,
      changed = structuredClone(scenario);
    const cast = changed.tracks
      .flatMap(t => t?.skillCasts ?? [])
      .find(t => t.id === plan.meta.casts[i + 1].id);
    cast.placement.startFrame = frame;
    const result = await x.svc.simulate(changed, x.end);
    const raw = session.run();
    exact(result, publish(plan, session.read(), raw, prefix), 'edit@' + at + '→' + frame);
  }
  for (const { token } of cuts) {
    session.release(token);
    assert.throws(() => session.restore(token));
  }
  session.reset();
  assert.ok(Buffer.from(original.buffer).equals(Buffer.from(session.run().buffer)));
  return {
    name: x.name,
    cuts: cuts.length,
    edits: edits.length,
    hits: endState.hits,
    entries: reference.receiptEntries.length,
  };
}

// 依实际事件定位切面，避免把某次导出的方案序号和发射帧写入工具。
const boundaries = new Set([
  'ProjectileLaunched',
  'AbilityEntitySpawned',
  'ComboWindowOpened',
  'SkillSlotChanged',
  'TimeDilationStarted',
  'UltimatePresentationChanged',
]);
async function checkExample(x) {
  const { plan } = setup(x);
  const result = await x.svc.simulate(x.scenario, x.end);
  const frames = new Set([plan.initial, 0, x.end]);
  const remaining = new Set(boundaries);
  for (const entry of result.receiptEntries) {
    if (!remaining.delete(entry.event)) continue;
    for (const offset of [-1, 0, 1]) frames.add(entry.frame + offset);
  }
  const edits = [];
  const edit = makeEdit(x, plan);
  if (edit) {
    frames.add(edit.cut);
    edits.push([edit.cut, edit.index, edit.frame]);
  }
  const points = [...frames].filter(f => f >= plan.initial && f <= x.end).sort((a, b) => a - b);
  console.log(await verifyCuts(x, points, edits));
}

const samples = exampleInputs();
for (const input of samples) await checkExample(await scenario(input));
const first = await scenario(samples[0]);
let total = 0;
for (const seed of [undefined, 0, 123, 4294967295])
  for (const level of [1, 9, 12]) {
    const changed = structuredClone(first.scenario);
    const track = changed.tracks.find(t => t?.skillCasts.length);
    track.operator.skillLevels.battleSkill = level;
    if (seed !== undefined) changed.battle.random = { mode: 'sampled', globalSeed: seed };
    const sample = { ...first, scenario: changed };
    await compare(sample);
    if (seed === 123) await checkExample(sample);
    total++;
  }
console.log(total, 'variations');
