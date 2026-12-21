import { collectScenarioResult } from '../../../src/application/simulation/scenarioSimulationRuntime';
import type { ScenarioSimulationRun } from '../../../src/application/simulation/scenarioSimulationService';
import {
  restoreCombatReceiptView,
  type CombatReceiptView,
} from '../../../src/core/combat/receipt/combatReceiptHistory';
import type { GameDataRepository } from '../../../src/core/game-data/gameDataRepository';
import {
  getProjectDefinitionLibrary,
  withProjectDefinitions,
} from '../../../src/core/project/projectDefinitionLibrary';
import type { ScenarioDocument } from '../../../src/core/project/schema';
import { parseProjectDocument } from '../../../src/core/project/serialization';
import { projectSkillDiagnostics } from '../../../src/core/projection/skillDiagnostics';
import { createProjectGameDataRepository } from '../../../src/data/projectGameDataRepository';
import type { KernelCommand, KernelInput, KernelReply, KernelResult } from './entry';
import { prepareBattleData } from './input';

// 内核内部的分批推进由驱动完成，每条宿主命令只接收一次完整答复。
type KernelCall = (command: KernelCommand) => KernelReply;

interface SavedCut {
  id: number;
  boundary: number;
  scenario: ScenarioDocument;
}

interface Published {
  id: number;
  history: CombatReceiptView;
  prefix: number;
}

/** Worker 只加载项目引用的定义和选中的方案。 */
export async function prepareProject(data: unknown, index: number) {
  const parsed = parseProjectDocument(data);
  if (!parsed.ok) throw Error(`Invalid document (${parsed.kind})`);
  const project = parsed.value;
  const source = project.scenarios[index];
  if (!Number.isSafeInteger(index) || !source) throw RangeError(`Unknown scenario index ${index}`);
  const repository = withProjectDefinitions(
    await createProjectGameDataRepository(project),
    getProjectDefinitionLibrary(project),
  );
  return prepare(repository, source);
}

/** 一次编译构筑和排程。只传输 input，改帧时由宿主重新编译后缀。 */
export function prepare(
  repository: GameDataRepository,
  source: ScenarioDocument,
  endFrame?: number,
) {
  // 所有切面都从同一份方案开始分叉，后续编辑不得改变已保存的排程。
  const original = structuredClone(source);
  const compiled = prepareBattleData(repository, original, endFrame);
  const { input, definitions, initial, end } = compiled;
  return {
    input,
    definitions,
    initial,
    end,
    bind: (call: KernelCall) => bindSession(call, original, compiled),
  };
}

function project(
  program: KernelInput['program'],
  { entries, receiptPrefix, id: _id, ...snapshot }: KernelResult,
  source?: CombatReceiptView,
): ScenarioSimulationRun {
  if (receiptPrefix && !source) throw Error('Missing previous battle result');
  const history = restoreCombatReceiptView(
    entries,
    'take',
    source && receiptPrefix ? { source, length: receiptPrefix } : undefined,
  );
  const result = collectScenarioResult({ ...snapshot, history }, program);
  return Object.freeze({ ...result, ...projectSkillDiagnostics(result.receiptEntries) });
}

function bindSession(
  call: KernelCall,
  original: ScenarioDocument,
  { input: { program, plan }, initial, end, future }: ReturnType<typeof prepareBattleData>,
) {
  const saved = new WeakMap<object, SavedCut>();
  let scenario = original;
  let published: Published | undefined;
  function requireCut(token: object) {
    const cut = saved.get(token);
    if (!cut) throw Error('Checkpoint does not belong to this battle');
    return cut;
  }
  function checkFrame(frame: number) {
    if (!Number.isSafeInteger(frame) || frame < initial || frame > end)
      throw RangeError('Expected an integer frame within the compiled battle range');
  }
  function collect(frame?: number) {
    if (frame !== undefined) checkFrame(frame);
    const snapshot = call({ kind: 'collect', frame, receiptBaseId: published?.id });
    if (!('entries' in snapshot)) throw Error('Missing battle snapshot');
    const result = project(program, snapshot, published?.history);
    published = { id: snapshot.id, history: result.receiptHistory, prefix: snapshot.receiptPrefix };
    return result;
  }
  return {
    advance(frame = end) {
      checkFrame(frame);
      const result = call({ kind: 'advance', frame });
      if ('id' in result) throw Error('Unexpected advance reply');
      return result;
    },
    /** 最近一次收集相对于上一次发布可复用的回执数。 */
    get receiptPrefix() {
      return published?.prefix ?? 0;
    },
    collect: () => collect(),
    run(frame = end) {
      return collect(frame);
    },
    save() {
      const cut = call({ kind: 'save' });
      if (!('boundary' in cut)) throw Error('Missing battle checkpoint');
      const token = Object.freeze({});
      saved.set(token, { ...cut, scenario });
      return token;
    },
    restore(token: object) {
      const cut = requireCut(token);
      call({ kind: 'restore', id: cut.id });
      scenario = cut.scenario;
    },
    retime(token: object, castId: string, frame: number) {
      const cut = requireCut(token);
      const changed = structuredClone(cut.scenario);
      const cast = changed.tracks.flatMap(t => t?.skillCasts ?? []).find(c => c.id === castId);
      // 停用组首技能只跳过它自身，连续组仍以该块的起始帧为准。
      if (
        cast?.placement.startFrame === undefined ||
        (cast.presentation?.disabled && !plan.groups.some(group => group.anchorCastId === castId))
      )
        throw Error('Expected an enabled fixed cast or group anchor');
      if (
        !Number.isSafeInteger(frame) ||
        frame > end ||
        frame < cut.boundary ||
        cast.placement.startFrame < cut.boundary
      )
        throw RangeError('Both cast positions must be in the unexecuted suffix');
      cast.placement.startFrame = frame;
      call({ kind: 'replaceFuture', id: cut.id, plan: future(changed, cut.boundary) });
      scenario = changed;
    },
    release(token: object) {
      call({ kind: 'release', id: requireCut(token).id });
      saved.delete(token);
    },
    reset() {
      call({ kind: 'reset' });
      published = undefined;
      scenario = original;
    },
  };
}
