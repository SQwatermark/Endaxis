import type {
  ScenarioSimulationService,
  ScenarioSimulationRun,
  ScenarioSimulationPerformanceSample,
} from './scenarioSimulationService';
import type { ScenarioBuildAttributes } from './scenarioBuildAttributes';
import type { ScenarioDocument } from '../../core/project/schema';
import type { BattleInputRecording } from '../../core/input-recording/battleInputRecording';
import type { RecordedPlayerActions } from './recordedPlayerActions';
import type { BattleInputReplayOptions } from './replayBattleInputRecording';

import type { RecursiveSkillChain } from './recursiveSkillChain';
import type { CombatReceiptEntry } from '../../core/combat/receipt/combatReceipt';
import {
  type CombatReceiptPrefix,
  restoreCombatReceiptView,
} from '../../core/combat/receipt/combatReceiptHistory';
import type { ScenarioSimulationGameData } from './scenarioSimulationGameData';

export type SimulationPlan = Awaited<ReturnType<ScenarioSimulationService['planSkillChain']>>;
type TransferableScenarioSimulationRun = Omit<ScenarioSimulationRun, 'receiptHistory'>;
type TransferableSimulationPlan =
  | Exclude<SimulationPlan, { readonly status: 'planned' }>
  | (Omit<Extract<SimulationPlan, { readonly status: 'planned' }>, 'run'> & {
      readonly run: TransferableScenarioSimulationRun;
    });
export type SimulationWorkerResult = TransferableScenarioSimulationRun | TransferableSimulationPlan;
export interface RecordingReplayRequest {
  readonly recording: BattleInputRecording;
  readonly offsetFrames: number;
  readonly options: BattleInputReplayOptions;
}
export interface SimulationWorkerRequest {
  readonly id: number;
  readonly revision: number;
  /** 首次请求、定义变更或场景引用集合变更时发送；其余请求复用 Worker 中的仓库。 */
  readonly gameData?: ScenarioSimulationGameData;
  /** 在模拟推进前单独返回开场属性。 */
  readonly previewBuild?: boolean;
  /** 仅在主线程仍持有该次预览的历史时提供。 */
  readonly receiptBaseId?: number;
  readonly scenario: ScenarioDocument;
  readonly endFrame: number;
  readonly replay?: RecordingReplayRequest;
  readonly plan?: {
    readonly castIds: readonly string[];
    readonly mode: 'continuation' | 'compact';
    readonly extension?: RecursiveSkillChain;
  };
}
export type SimulationWorkerMessage =
  | { readonly id: number; readonly buildAttributes: ScenarioBuildAttributes }
  | {
      readonly id: number;
      readonly receiptPrefix: number;
      readonly receiptChunk: readonly CombatReceiptEntry[];
    }
  | SimulationWorkerResponse;

export type SimulationWorkerResponse = {
  readonly id: number;
  readonly samples: readonly ScenarioSimulationPerformanceSample[];
} & (
  | { readonly ok: true; readonly result: SimulationWorkerResult; readonly receiptPrefix?: number }
  | { readonly ok: true; readonly recordedActions: RecordedPlayerActions }
  | { readonly ok: false; readonly message: string }
);

// 限制单次消息中需要主线程反序列化的回执数。短结果仍只发一次消息。
const RECEIPT_BATCH_SIZE = 1024;

/** 每批声明相同的共享前缀长度。最后一批与结果同行，接收方据此校验序号并一次发布。 */
export function postSimulationResult(
  id: number,
  result: ScenarioSimulationRun | SimulationPlan,
  samples: readonly ScenarioSimulationPerformanceSample[],
  receiptPrefix: number,
  post: (message: SimulationWorkerMessage) => void,
) {
  function transfer(run: ScenarioSimulationRun): TransferableScenarioSimulationRun {
    const { receiptHistory: _history, receiptEntries, ...rest } = run;
    let start = receiptPrefix;
    while (receiptEntries.length - start > RECEIPT_BATCH_SIZE) {
      const end = start + RECEIPT_BATCH_SIZE;
      post({ id, receiptPrefix, receiptChunk: receiptEntries.slice(start, end) });
      start = end;
    }
    return { ...rest, receiptEntries: start ? receiptEntries.slice(start) : receiptEntries };
  }
  const payload =
    'receiptHistory' in result
      ? transfer(result)
      : result.status === 'planned'
        ? { ...result, run: transfer(result.run) }
        : result;
  post({ id, ok: true, result: payload, receiptPrefix, samples });
}

function restoreRun(
  run: TransferableScenarioSimulationRun,
  prefix?: CombatReceiptPrefix,
): ScenarioSimulationRun {
  const receiptHistory = restoreCombatReceiptView(run.receiptEntries, 'take', prefix);
  return Object.freeze({
    ...run,
    receiptHistory,
    receiptEntries: receiptHistory.toArray(),
  });
}

/** 主线程为收到的纯数据重建只属于当前进程的固定历史视图。 */
export function fromSimulationWorkerResult(
  result: SimulationWorkerResult,
  prefix?: CombatReceiptPrefix,
): ScenarioSimulationRun | SimulationPlan {
  if ('receiptEntries' in result) return restoreRun(result, prefix);
  if (result.status === 'planned') return { ...result, run: restoreRun(result.run, prefix) };
  return result;
}
