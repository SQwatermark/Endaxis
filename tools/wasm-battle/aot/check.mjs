import fs from 'node:fs';
import { exact } from '../checks/difference.mjs';
import { projectSkillDiagnostics } from '../compiled/aot-reference.mjs';
import { fixtures, options } from './cases.mjs';
import { edits, editedScenario } from './edits.mjs';
import { prepare, scenario } from './host.mjs';
import { openKernel } from './wire.mjs';

const opts = options({
  edits: { type: 'boolean' },
  variants: { type: 'boolean' },
  operators: { type: 'boolean' },
});

async function inputs() {
  if (opts.operators) {
    if (opts.corpus || opts.manifest || opts.only)
      throw Error('Use --operators without project inputs');
    return (await import('./operatorCases.mjs')).operatorCases();
  }
  return (await fixtures(opts)).map(fixture => ({ i: fixture.i, load: () => scenario(fixture) }));
}

async function check({ svc, repository, end, scenario: source }, row) {
  row.stage = 'reference';
  const expected = await svc.simulate(source, end);
  row.entries = expected.receiptEntries.length;
  row.stage = 'prepare';
  const prepared = prepare(repository, source, end);
  const battle = prepared.bind(openKernel(module, prepared.input, prepared.definitions));
  row.stage = 'full';
  exact(expected, battle.run(), row.stage);
  row.stage = 'prefix';
  battle.reset();
  const cut = Math.floor((prepared.initial + end) / 2);
  const reference = svc.createCombatSession(source, end);
  reference.advanceToFrame(cut);
  const partial = reference.collectResult();
  battle.advance(cut);
  exact(
    { ...partial, ...projectSkillDiagnostics(partial.receiptEntries) },
    battle.collect(),
    row.stage,
  );
  const token = battle.save();
  row.stage = 'continue';
  exact(expected, battle.run(), row.stage);
  exact(partial.receiptEntries.length, battle.receiptPrefix, 'continued prefix');
  row.stage = 'restore';
  battle.restore(token);
  exact(expected, battle.run(), row.stage);
  exact(partial.receiptEntries.length, battle.receiptPrefix, 'restored prefix');
  battle.release(token);
  row.stage = 'reset';
  battle.reset();
  exact(expected, battle.run(), row.stage);
  if (opts.edits) {
    row.edits = 0;
    for (const edit of edits(source, prepared)) {
      const { id, frame, cut, delta } = edit;
      row.stage = `edit ${id} -> ${frame} (${delta})`;
      const edited = await svc.simulate(editedScenario(source, edit), end);
      battle.reset();
      const before = battle.run(cut).receiptEntries.length;
      const branch = battle.save();
      battle.retime(branch, id, frame);
      exact(edited, battle.run(), row.stage);
      exact(before, battle.receiptPrefix, 'edited prefix');
      battle.release(branch);
      row.edits++;
    }
  }
  row.stage = 'exact';
}

const module = new WebAssembly.Module(
  fs.readFileSync(new URL('../compiled/kernel.wasm', import.meta.url)),
);
exact([], WebAssembly.Module.imports(module), 'kernel imports');
const modes = opts.variants
  ? [
      { mode: 'expected', globalSeed: 0 },
      { mode: 'sampled', globalSeed: 0x73a92d8e },
    ]
  : [undefined];
const results = [];
for (const fixture of await inputs()) {
  for (const random of modes) {
    const row = { case: fixture.i, mode: random?.mode ?? 'project', stage: 'load' };
    results.push(row);
    try {
      const input = await fixture.load();
      if (random)
        input.scenario = { ...input.scenario, battle: { ...input.scenario.battle, random } };
      await check(input, row);
      console.log(JSON.stringify(row));
    } catch (error) {
      process.exitCode = 1;
      console.error(JSON.stringify(row), error);
    }
  }
}
console.log(
  'exact',
  results.filter(r => r.stage === 'exact').length,
  '/',
  results.length,
  'edits',
  results.reduce((n, r) => n + (r.edits ?? 0), 0),
);
