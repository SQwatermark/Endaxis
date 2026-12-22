import type {
  EditorSimulation,
  ScenarioSimulationRun,
  ScenarioSimulationPerformanceSample,
} from './editorSimulation';
import type { TimelineChunk, TimelinePreviewPayload } from './timelinePreviewTransfer';
import type { TimelineAnswer, TimelineCommand } from './timelineQueries';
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
import { RECEIPT_BATCH_SIZE, type SkillAnchorMove } from './scenarioSimulationInputs';

export type SimulationPlan = Awaited<ReturnType<EditorSimulation['planSkillChain']>>;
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
  /** 编辑器只订阅绘制时间轴所需的事实，明细由对应的发布单独提供。 */
  readonly timeline?: true;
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
/** 拖动时只更新上次已经发布的方案。换仓库、试排和回放始终发送完整请求。 */
export type SimulationWorkerInput =
  | SimulationWorkerRequest
  | (Pick<SimulationWorkerRequest, 'id' | 'revision' | 'endFrame' | 'timeline'> & {
      readonly receiptBaseId: number;
      readonly moves: readonly SkillAnchorMove[];
    });

export type EditorWorkerInput = SimulationWorkerInput | TimelineCommand;
export type EditorWorkerMessage =
  | SimulationWorkerMessage
  | TimelineAnswer
  | { readonly id: number; readonly timelineChunk: TimelineChunk }
  | {
      readonly id: number;
      readonly ok: true;
      readonly preview: TimelinePreviewPayload;
      readonly samples: readonly ScenarioSimulationPerformanceSample[];
    };

export function resolveSimulationRequest(
  input: SimulationWorkerInput,
  previous?: { readonly id: number; readonly scenario: ScenarioDocument },
): SimulationWorkerRequest {
  if (!('moves' in input)) return input;
  const { moves, ...request } = input;
  if (previous?.id !== request.receiptBaseId) throw new Error('Missing simulation edit base');
  const pending = new Map(moves.map(move => [move.castId, move.frame]));
  const tracks: ScenarioDocument['tracks'] = [...previous.scenario.tracks];
  for (const [slot, track] of tracks.entries()) {
    if (!track || !track.skillCasts.some(cast => pending.has(cast.id))) continue;
    tracks[slot] = {
      ...track,
      skillCasts: track.skillCasts.map(cast => {
        const frame = pending.get(cast.id);
        if (frame === undefined || cast.placement.startFrame === undefined) return cast;
        pending.delete(cast.id);
        return { ...cast, placement: { startFrame: frame } };
      }),
    };
  }
  if (pending.size) throw new Error('Unknown simulation edit anchor');
  return { ...request, scenario: { ...previous.scenario, tracks } };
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
