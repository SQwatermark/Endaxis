import {
  CombatInputSchedule,
  type CombatInputPlan,
  type CombatInputScheduleCheckpoint,
} from '../../../src/application/simulation/combatInputSchedule';
import { createCombatSession } from '../../../src/application/simulation/standardPlayerDamageCombatSession';
import {
  SimulationRandomSource,
  type SimulationRandomSettings,
} from '../../../src/core/combat/random/simulationRandom';
import { createReceiptPrefixLookup } from '../../../src/core/combat/receipt/combatReceiptHistory';
import type { CombatReceiptEntry } from '../../../src/core/combat/receipt/combatReceipt';
import type { CombatRuntimeProgram } from '../../../src/core/combat/runtime/combatRuntimeProgram';
import type { CombatRuntimeSession } from '../../../src/core/combat/runtime/combatRuntimeSession';
import {
  StandardPlayerDamageEnvironment,
  type StandardPlayerDamageEnvironmentOptions,
} from '../../../src/core/combat/runtime/standardPlayerDamageEnvironment';
import { createSimulationRandomState } from '../../../src/core/combat/state/environmentState';
import { GameplayTagPredefine } from '../../../src/core/combat/tags/gameplayTagPredefine';
import { compileTimeScaleCurve } from '../../../src/core/combat/time/timeScaleCurve';
import type { TimeDilationRuntimeConfig } from '../../../src/core/combat/time/timeDilationRuntime';
import type { TimeScaleCurveKeyDefinition } from '../../../src/core/game-data/operatorDefinition';
import type { GameplayTagPredefineDefinition } from '../../../packages/game-data-contract/src/gameplayTags';

/** 一次装载一套构筑、规则和排程。图中的 Map、共享引用、环和无穷数必须原样保留。 */
export interface KernelInput {
  readonly endFrame: number;
  readonly program: Omit<CombatRuntimeProgram, 'timeDilation' | 'skillAvailabilityTags'> & {
    readonly deferInitialInput: true;
  };
  readonly environment: Pick<
    StandardPlayerDamageEnvironmentOptions,
    | 'weaknessBreakStagger'
    | 'hitCriticalOverrides'
    | 'elementalInflictionDocument'
    | 'spellInflictionSettings'
    | 'compoundStatusFactories'
  > & {
    readonly simulationRandomSettings: SimulationRandomSettings;
  };
  readonly plan: CombatInputPlan;
  readonly tags: GameplayTagPredefineDefinition;
  readonly curves: Readonly<Record<string, readonly TimeScaleCurveKeyDefinition[]>>;
  readonly slots: TimeDilationRuntimeConfig['entityLifetimeUsesGlobalScaleBySlot'];
}

/** 帧号为绝对值，包含终点。首帧允许为负数；0 帧输入同样由排程提交。 */
export type KernelCommand =
  | { kind: 'advance'; frame: number }
  | { kind: 'collect'; frame?: number; receiptBaseId?: number }
  | { kind: 'save' }
  | { kind: 'restore'; id: number }
  | { kind: 'replaceFuture'; id: number; plan: CombatInputPlan }
  | { kind: 'release'; id: number }
  | { kind: 'reset' };

/** 只发送与请求中那次结果不共享的尾段。下一次 collect 可用本次 id 请求增量。 */
type Snapshot = ReturnType<CombatRuntimeSession['readStandardResult']>;
export type KernelResult = Omit<Snapshot, 'history'> & {
  readonly id: number;
  readonly receiptPrefix: number;
  readonly entries: readonly CombatReceiptEntry[];
};

/** save 返回句柄和首个可替换帧；collect 返回快照；其他命令只返回当前帧。 */
export type KernelReply = { id: number; boundary: number } | KernelResult | { frame: number };

/** 只在内核内部创建不可跨边界传输的运行时对象。 */
function start(input: KernelInput) {
  const { program, environment, plan, tags, curves, slots } = input;
  const tagPredefine = new GameplayTagPredefine(tags);
  const randomState = createSimulationRandomState();
  const { simulationRandomSettings, ...settings } = environment;
  const samples = new SimulationRandomSource(simulationRandomSettings, () => randomState);
  const base = {
    ...settings,
    tagPredefine,
    knockDown: { predefine: tagPredefine, onDurationElapsed: runtime => runtime.exit() },
  } satisfies Pick<StandardPlayerDamageEnvironmentOptions, 'tagPredefine' | 'knockDown'> &
    typeof settings;
  const runtime = new StandardPlayerDamageEnvironment({
    ...base,
    randomState,
    randomMode: simulationRandomSettings.mode,
    criticalSamples: samples,
    probabilitySamples: samples,
    enemyPrograms: program.enemyPrograms,
  });
  const compiled = {
    ...runtime.runtimeOptions,
    ...program,
    skillAvailabilityTags: tagPredefine,
    timeDilation: {
      config: {
        entityLifetimeUsesGlobalScaleBySlot: slots,
        curves: new Map(
          Object.entries(curves).map(([name, keys]) => [name, compileTimeScaleCurve(keys)]),
        ),
      },
    },
  };
  const session = createCombatSession(
    compiled,
    {
      ...base,
      simulationRandomSettings,
    },
    snapshot => snapshot,
  );
  return new CombatInputSchedule(session, plan);
}

/**
 * 一次命令可以分多段推进。中途交回控制权时，Rust 只需保活会话和命令就能回收临时对象。
 * 未完成的步骤返回 undefined，驱动继续原命令，直至完整结果就绪才回复宿主。
 * 直接在 JS 中运行时由引擎回收临时对象，无需分段。
 */
export function kernel(
  input: KernelInput,
  batchFrames = Infinity,
): (command: KernelCommand) => KernelReply | undefined {
  if (batchFrames !== Infinity && (!Number.isSafeInteger(batchFrames) || batchFrames < 1))
    throw new RangeError('Invalid internal frame batch');
  let schedule = start(input);
  const cuts = new Map<number, CombatInputScheduleCheckpoint<Snapshot>>();
  let nextId = 1;
  let published: { id: number; prefix: ReturnType<typeof createReceiptPrefixLookup> } | undefined;
  function requireCut(id: number) {
    const cut = cuts.get(id);
    if (!cut) throw Error('Unknown combat input checkpoint');
    return cut;
  }
  return command => {
    if ((command.kind === 'advance' || command.kind === 'collect') && command.frame !== undefined) {
      if (!Number.isSafeInteger(command.frame) || command.frame > input.endFrame)
        throw new RangeError('Requested frame exceeds the compiled battle range');
      const limit = schedule.session.runtime.frame + batchFrames;
      if (command.frame > limit) {
        schedule.advanceToFrame(limit);
        return;
      }
    }
    switch (command.kind) {
      case 'advance':
        schedule.advanceToFrame(command.frame);
        break;
      case 'collect': {
        if (command.frame !== undefined) schedule.advanceToFrame(command.frame);
        const { history, ...result } = schedule.session.collectResult();
        const receiptPrefix =
          published && published.id === command.receiptBaseId ? published.prefix(history) : 0;
        const entries = Array.from(history.entries(receiptPrefix));
        const id = nextId++;
        published = { id, prefix: createReceiptPrefixLookup(history) };
        return { ...result, id, receiptPrefix, entries };
      }
      case 'save': {
        const id = nextId++;
        cuts.set(id, schedule.save());
        return { id, boundary: schedule.session.runtime.nextInputFrame };
      }
      case 'restore':
        schedule = requireCut(command.id).fork();
        break;
      case 'replaceFuture':
        schedule = requireCut(command.id).replaceFuture(command.plan);
        break;
      case 'release':
        requireCut(command.id);
        cuts.delete(command.id);
        break;
      case 'reset':
        schedule = start(input);
        published = undefined;
        break;
      default:
        throw Error('Unknown battle command');
    }
    return { frame: schedule.session.runtime.frame };
  };
}
