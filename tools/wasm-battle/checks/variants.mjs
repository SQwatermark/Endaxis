import fs from 'node:fs';
import { corpusInput, module, exact } from './support.mjs';
import { IndependentBattle } from '../bridge/battle.mjs';
import { prepareBattle } from '../bridge/plan.mjs';
import { makeEdit } from './scenario.mjs';
import { Unsupported } from '../bridge/errors.mjs';

const dir = import.meta.dirname + '/../analysis';
const which = process.argv.slice(2);
const candidates = JSON.parse(fs.readFileSync(dir + '/real-results.json', 'utf8')).filter(
  x => x.status === 'exact' && x.inputs > 0 && (!which.length || which.includes(x.name)),
);
const rows = [];
const modes = [
  { mode: 'expected', globalSeed: 0 },
  { mode: 'sampled', globalSeed: 0x73a92d8e },
];
for (const entry of candidates) {
  const original = await corpusInput(+entry.name);
  for (const random of modes) {
    const row = { name: entry.name, mode: random.mode, stage: 'prepare' };
    rows.push(row);
    try {
      const scenario = structuredClone(original.scenario);
      scenario.battle.random = random;
      const { svc, end } = original;
      const ref = await svc.simulate(scenario, end);
      const plan = prepareBattle(svc.prepareKernel(scenario, end), scenario, end);
      const battle = new IndependentBattle(module, plan);
      const edit = makeEdit({ scenario }, plan);
      const cut = edit?.cut ?? Math.floor((plan.initial + end) / 2);
      row.stage = 'steps';
      battle.advance(plan.initial);
      battle.advance(cut);
      const checkpoint = battle.save();
      battle.advance(Math.floor((cut + end) / 2));
      exact(ref, battle.run(), 'steps');
      row.stage = 'restore';
      battle.restore(checkpoint);
      exact(ref, battle.run(), 'restored');
      row.restored = true;
      if (edit) {
        row.stage = 'edit';
        const changed = await svc.simulate(edit.changed, end);
        battle.restore(checkpoint);
        battle.retime(edit.id, edit.frame);
        exact(changed, battle.run(), 'edited');
        row.edited = true;
      }
      battle.release(checkpoint);
      row.stage = 'reset';
      battle.reset();
      exact(ref, battle.run(), 'reset');
      row.stage = 'done';
    } catch (err) {
      row.error = err.message;
      row.rejected = err instanceof Unsupported;
      if (!row.rejected) process.exitCode = 1;
      console.error(row.name, row.mode, row.stage, row.error.slice(0, 206));
    }
  }
}
if (!which.length)
  fs.writeFileSync(dir + '/variants.json', JSON.stringify({ modes, rows }, null, 2) + '\n');
if (!rows.length) throw Error('No matching reference cases');
console.log(
  'automated checks',
  rows.length,
  'restored',
  rows.filter(r => r.restored).length,
  'edited',
  rows.filter(r => r.edited).length,
  'all stages',
  rows.filter(r => !r.error).length,
);
