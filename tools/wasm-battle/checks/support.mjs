import fs from 'node:fs';
import { isDeepStrictEqual as equal } from 'node:util';
import { scenario } from './scenario.mjs';
import { prepareBattle } from '../bridge/plan.mjs';
import { BattleSession } from '../bridge/session.mjs';
import { publish } from '../bridge/publish.mjs';
import { getFixtures } from '../inputs.mjs';

export const module = new WebAssembly.Module(
  fs.readFileSync(new URL('../compiled/battle.wasm', import.meta.url)),
);
export async function corpusInput(i) {
  return scenario(getFixtures([i])[0]);
}
export function setup({ scenario, svc, end }) {
  const compiled = svc.prepareKernel(scenario, end);
  const plan = prepareBattle(compiled, scenario, end);
  return { plan, session: new BattleSession(module, plan) };
}
function brief(x) {
  if (x === undefined) return 'undefined';
  return typeof x === 'object' && x !== null
    ? (x.event ?? x.constructor?.name ?? 'object')
    : String(x).slice(0, 200);
}
export function difference(a, b, name = 'result') {
  if (equal(a, b)) return;
  if (a && b && typeof a === 'object' && typeof b === 'object') {
    if (a instanceof Map || a instanceof Set) return difference([...a], [...b], name);
    const suffix = a.event ? '(' + a.event + '@' + a.frame + ')' : '';
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) {
      const path = name + suffix + '.' + k;
      if (!Object.hasOwn(a, k) || !Object.hasOwn(b, k))
        return (
          path +
          ' ' +
          (Object.hasOwn(a, k) ? brief(a[k]) : 'missing') +
          ' != ' +
          (Object.hasOwn(b, k) ? brief(b[k]) : 'missing')
        );
      if (!equal(a[k], b[k])) return difference(a[k], b[k], path);
    }
  }
  return name + ' ' + brief(a) + ' != ' + brief(b);
}
export class Difference extends Error {
  name = 'Difference';
}
export function exact(a, b, where = 'result') {
  const err = difference(a, b, where);
  if (err) throw new Difference(err);
}
export async function compare(x) {
  const { session, plan } = setup(x);
  const raw = session.run();
  const state = session.read();
  const candidate = publish(plan, state, raw);
  const ref = await x.svc.simulate(x.scenario, x.end);
  exact(ref, candidate);
  return {
    name: x.name,
    frames: x.end - plan.initial,
    inputs: plan.meta.casts.length - 1,
    damage: state.damage,
    hits: state.hits,
    entries: ref.receiptEntries.length,
    bytes: session.bytes,
  };
}
