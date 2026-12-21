import { readCombatAttribute } from '../../../../src/core/combat/attributes/combatAttributeExecution';
import {
  advanceActionStep,
  type ActionPhase,
} from '../../../../src/core/combat/actions/actionSequenceExecution';
import {
  createActionStepState,
  type SequenceExecutionState,
} from '../../../../src/core/combat/state/actionState';
import type { ActionResetReason } from '../../../../src/core/combat/actions/combatStep';
import { compareCombatNumbers } from '../../../../src/core/math/combatNumbers';
import {
  queryGameplayTags,
  matchesGameplayTag,
} from '../../../../src/core/combat/tags/gameplayTags';
import { evaluateTimeScaleCurve } from '../../../../src/core/combat/time/timeScaleCurve';
import {
  advanceBuffTriggers,
  decreaseBuffEnhancements,
  enhanceBuffLifecycle,
  extendBuffDuration,
  finishBuffLifecycle,
  refreshBuffDuration,
  setFiniteBuffDuration,
  tickBuffLifecycle,
  type BuffFinishHost,
  type BuffTickHost,
} from '../../../../src/core/combat/buffs/buffLifecycleExecution';
import {
  createBuffLifecycleState,
  createBuffTriggerState,
  type BuffLifecycleState,
  type BuffTriggerState,
} from '../../../../src/core/combat/state/instanceState';

type Operation =
  | ['refresh' | 'extend', number | null]
  | ['tick' | 'set' | 'decrease' | 'advance', number]
  | ['finish', Parameters<typeof finishBuffLifecycle>[1]]
  | ['enhance'];
type Case =
  | StepRequest
  | { kind: 'receivers' }
  | { kind: 'numbers'; args: Parameters<typeof compareCombatNumbers> }
  | {
      kind: 'tags';
      owned: string[];
      required: string[];
      mode: Parameters<typeof queryGameplayTags>[2];
      exactPath: boolean;
    }
  | { kind: 'curve'; args: Parameters<typeof evaluateTimeScaleCurve> }
  | { kind: 'attribute'; args: Parameters<typeof readCombatAttribute> }
  | {
      kind: 'buff';
      life?: Partial<BuffLifecycleState>;
      timer?: Partial<BuffTriggerState>;
      disableOnFinish?: boolean;
      disableOnTrigger?: boolean;
      rejectGrowth?: boolean;
      operations: Operation[];
    };

class Counter {
  total = 1;
  read() {
    return this.total;
  }
}

interface StepRequest {
  kind: 'step';
  phases: ActionPhase[];
  allow: boolean;
  success: boolean;
  invert: boolean;
  reenter?: boolean;
  skipTick?: boolean;
  fail?: boolean;
}

function stepCase(input: StepRequest) {
  let state = { id: 'node', data: { sequence: 1 }, ...createActionStepState() };
  const events: unknown[] = [];
  const record = (event: string, arg?: unknown) => {
    events.push([event, arg, { ...state }]);
  };
  const executionPolicy: SequenceExecutionState = {
    resultMode: input.invert ? 'invertNextResult' : 'normal',
  };
  const host = {
    executionPolicy,
    canExecute: () => {
      record('canExecute');
      return input.allow;
    },
  };
  const step = {
    tryExecute() {
      record('execute');
      if (input.reenter) record('nested', advanceActionStep('execute', step, state, host, 0));
      if (input.fail) throw Error('expected');
      return input.success;
    },
    tick: input.skipTick ? undefined : (delta: number) => record('tick', delta),
    end() {
      record('end');
      if (input.reenter) advanceActionStep('end', step, state, host, 0);
    },
    reset(reason?: ActionResetReason) {
      record('reset', reason);
    },
  };
  for (const phase of input.phases) {
    try {
      record('result', advanceActionStep(phase, step, state, host, 0.25));
    } catch (error) {
      if (!(error instanceof Error) || error.message !== 'expected') throw error;
      record('error');
    }
    state = structuredClone(state);
  }
  return { events, state, executionPolicy };
}

class DoubleCounter extends Counter {
  override read() {
    return this.total * 2;
  }
}

function readCounters() {
  const custom = new Counter();
  custom.read = () => 13;
  const counters: Counter[] = [
    new Counter(),
    new DoubleCounter(),
    {
      total: 4,
      read() {
        return this.total + 4;
      },
    },
    custom,
  ];
  const results = new Map<number, number>();
  for (const counter of counters) results.set(counter.read(), counter.total);
  return { results, length: counters.length };
}

/** 同一个入口在 JS 和 Wasm 两端运行。每次回调原地取快照，保留同步重入时的可见状态。 */
export function kernel() {
  return (request: Case) => {
    if (request.kind === 'step') return stepCase(request);
    if (request.kind === 'receivers') return readCounters();
    if (request.kind === 'numbers') return compareCombatNumbers(...request.args);
    if (request.kind === 'curve') return evaluateTimeScaleCurve(...request.args);
    if (request.kind === 'tags') {
      const { owned, required, mode, exactPath } = request;
      const remaining = new Set(owned).keys();
      return {
        array: queryGameplayTags(owned, required, mode, exactPath),
        iterator: queryGameplayTags(remaining, required, mode, exactPath),
        remaining: [...remaining],
        one: matchesGameplayTag(owned[0]!, required[0] ?? '', exactPath),
      };
    }
    if (request.kind === 'attribute') {
      const [state, key, stage, filter, extra] = request.args;
      return readCombatAttribute(state, key, stage, filter, extra);
    }
    const life = Object.assign(createBuffLifecycleState(), request.life ?? {});
    const timer = Object.assign(createBuffTriggerState(), request.timer ?? {});
    const events: unknown[] = [];
    const record = (name: string, value?: boolean | number) => {
      events.push([name, value, { ...life }, { ...timer }]);
    };
    const changes = {
      changed: () => record('changed'),
      refreshAttributes: () => record('refreshAttributes'),
    };
    const finish: BuffFinishHost = {
      addExtendTags: () => record('addExtendTags'),
      finishAction: () => {
        record('nested', finishBuffLifecycle(life, 'early', finish));
        if (request.disableOnFinish) life.enabled = false;
      },
      endDuringEnable: () => record('endDuringEnable'),
      finishChildren: () => record('finishChildren'),
      removeExtendTags: () => record('removeExtendTags'),
      refreshStacking: () => record('refreshStacking'),
      unregisterModifiers: () => record('unregisterModifiers'),
      notifyFinished: () => record('notifyFinished'),
    };
    const advance = (delta: number) =>
      advanceBuffTriggers(timer, delta, {
        isEnabled: () => life.enabled,
        trigger: () => {
          record('trigger');
          if (request.disableOnTrigger) {
            life.enabled = false;
            life.remainingDuration = 2;
            timer.remainingSeconds = 0.375;
          }
        },
      });
    const tick: BuffTickHost = {
      trigger: request.timer ? advance : undefined,
      tickDuringEnable: elapsed => record('tickDuringEnable', elapsed),
      canTimedGrow: () => life.enhanceCount < 3,
      growTimed: () => {
        if (request.rejectGrowth) return false;
        enhanceBuffLifecycle(life, changes);
        return true;
      },
      finishLifetime: () => finishBuffLifecycle(life, 'lifetime', finish),
    };
    for (const [operation, value] of request.operations) {
      let result: boolean | undefined;
      switch (operation) {
        case 'refresh':
          refreshBuffDuration(life, value);
          break;
        case 'extend':
          extendBuffDuration(life, value);
          break;
        case 'set':
          setFiniteBuffDuration(life, value);
          break;
        case 'enhance':
          enhanceBuffLifecycle(life, changes);
          break;
        case 'decrease':
          result = decreaseBuffEnhancements(life, value, {
            ...changes,
            finish: () => finishBuffLifecycle(life, 'absorbed', finish),
            refreshStacking: () => record('decreaseStacking'),
            notify: () => record('notify'),
          });
          break;
        case 'finish':
          result = finishBuffLifecycle(life, value, finish);
          break;
        case 'tick':
          tickBuffLifecycle(life, value, tick);
          break;
        case 'advance':
          advance(value);
          break;
      }
      record(operation, result);
    }
    return { life, timer, events };
  };
}
