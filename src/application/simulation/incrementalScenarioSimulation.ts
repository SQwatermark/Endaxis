/**
 * 当前方案只保留同一条排程上的少量切面。按最早变化帧截去无效后缀，优先从最近的有效切面续算。
 * 战斗执行、保存和恢复仍由正式会话完成；这里仅决定什么时候复用。
 */
import { PROJECT_FPS, type ScenarioDocument } from '../../core/project/schema';
import { encodeProjectNumber } from '../../core/project/serialization';
import { resolveScenarioInitialFrame } from '../../core/project/skillCastPlacement';
import type { CombatInputScheduleCheckpoint } from './combatInputSchedule';
import type { ScenarioSimulationService } from './scenarioSimulationService';
import { assertScenarioSimulationEndFrame } from './runStandardPlayerDamageScenarioSimulation';

import {
  PREVIEW_HISTORY_LIMIT,
  PREVIEW_IDLE_MS,
  simulationSettings,
} from './scenarioSimulationInputs';

type InputPlan = ReturnType<ScenarioSimulationService['compileInputSchedule']>;

/** 已在切面之前启动的连续组由切面继续驱动。只替换边界帧及之后尚未提交的操作。 */
export function remainingCombatInputPlan(plan: InputPlan, boundary: number) {
  const inputs = plan.inputs.filter(input => input.frame >= boundary);
  const ids = new Set(inputs.flatMap(input => (input.skills ?? []).map(skill => skill.castId)));
  return {
    inputs,
    groups: plan.groups.filter(group => group.castIds.every(id => ids.has(id))),
    customSkillPrograms: plan.customSkillPrograms.filter(binding => ids.has(binding.castId)),
  };
}

interface SavedPrefix {
  frame: number;
  checkpoint: CombatInputScheduleCheckpoint;
}

const MIN_PREFIX_MS = 25;
const MIN_GAP = 3 * PROJECT_FPS;
const MAX_CHECKPOINTS = 3;

/** 同一接续组全部在锚点帧登记，尚未出手的成员也属于该帧的输入。 */
function describeInputs(scenario: ScenarioDocument, plan: InputPlan, initialFrame: number) {
  const setup = JSON.stringify(
    {
      ...simulationSettings(scenario),
      tracks: scenario.tracks.map(track => track && { ...track, skillCasts: undefined }),
      markers: scenario.markers.filter(m => m.kind === 'enemyTargetSwitch'),
      initialFrame,
    },
    encodeProjectNumber,
  );
  const groups = new Map(plan.groups.map(group => [group.castIds[0]!, group]));
  const custom = new Map<string, string>();
  for (const track of scenario.tracks)
    for (const cast of track?.skillCasts ?? [])
      if (cast.customDefinition)
        custom.set(cast.id, JSON.stringify(cast.customDefinition, encodeProjectNumber));
  // 正式输入含轨道、声明顺序、技能及随机参数。另计组成员关系和不在输入里的自定义程序。
  const frames = plan.inputs.map(input => ({
    frame: input.frame,
    key: JSON.stringify([
      input,
      input.skills?.map(({ castId }) =>
        castId === undefined ? null : [groups.get(castId), custom.get(castId)],
      ),
    ]),
  }));
  return { setup, frames };
}

type InputDescription = ReturnType<typeof describeInputs>;

function firstChangedFrame(
  previous: InputDescription | undefined,
  current: InputDescription,
): number {
  if (!previous || previous.setup !== current.setup) return -Infinity;
  const a = previous.frames;
  const b = current.frames;
  let i = 0;
  while (i < a.length && i < b.length && a[i]!.key === b[i]!.key) i++;
  return Math.min(a[i]?.frame ?? Infinity, b[i]?.frame ?? Infinity);
}

/** 首次计算按输入分布取点，避开末尾空白。拖动时在变化帧之前留一秒供左右微调。 */
function checkpointTargets(
  { frames }: InputDescription,
  start: number,
  end: number,
  changed: number,
  latest: SavedPrefix | undefined,
) {
  const targets: number[] = [];
  if (!latest) {
    const count = frames.findLastIndex(input => input.frame <= end) + 1;
    if (count >= 4) {
      const early = frames[Math.floor(count / 4)]!.frame - PROJECT_FPS - 1;
      const middle = frames[Math.floor(count / 2)]!.frame - PROJECT_FPS - 1;
      if (early > start && middle - early > MIN_GAP) targets.push(early, middle);
    }
    if (!targets.length) targets.push(Math.floor((start + end) / 2));
  }
  if (Number.isFinite(changed) && changed <= end) {
    const local = changed - PROJECT_FPS - 1;
    while (targets.length && targets.at(-1)! >= local - MIN_GAP) targets.pop();
    targets.push(local);
  }
  return targets.filter(frame => frame > (latest ? latest.frame + MIN_GAP : start));
}

export class IncrementalScenarioSimulation {
  #saved: SavedPrefix[] = [];
  #expiry: ReturnType<typeof setTimeout> | undefined;
  #previous: InputDescription | undefined;
  constructor(private readonly now: () => number = () => performance.now()) {}
  /** 最近一次复用的切面帧；null 表示本次从头执行。 */
  resumedFromFrame: number | null = null;

  clear(): void {
    if (this.#expiry !== undefined) clearTimeout(this.#expiry);
    this.#expiry = undefined;
    this.#previous = undefined;
    this.#saved = [];
    this.resumedFromFrame = null;
  }

  run(service: ScenarioSimulationService, scenario: ScenarioDocument, endFrame: number) {
    assertScenarioSimulationEndFrame(scenario, endFrame);
    this.resumedFromFrame = null;
    const plan = service.compileInputSchedule(scenario);
    const initialFrame = resolveScenarioInitialFrame(scenario);
    const description = describeInputs(scenario, plan, initialFrame);
    const changed = firstChangedFrame(this.#previous, description);
    // 保存帧上的输入已经执行。仅缩短终止线时，线后的有效切面仍可用于再次延长。
    const valid = this.#saved.filter(saved => saved.frame < changed);
    const saved = valid.findLast(point => point.frame <= endFrame);
    const schedule = saved
      ? saved.checkpoint.replaceFuture(remainingCombatInputPlan(plan, saved.frame + 1))
      : service.createScheduledCombat(scenario, plan, initialFrame);
    this.resumedFromFrame = saved?.frame ?? null;
    // 仅在最后一个切面之后追加，确保所有保存点共享同一段回执历史。
    const latest = valid.at(-1);
    if (saved === latest) {
      const targets = checkpointTargets(description, initialFrame, endFrame, changed, latest);
      let startedAt = this.now();
      for (const frame of targets) {
        schedule.advanceToFrame(frame);
        if (this.now() - startedAt < MIN_PREFIX_MS) continue;
        if (schedule.session.runtime.readHistory().length > PREVIEW_HISTORY_LIMIT) break;
        // 保留前面两个回退点，只移动最近的切面。
        if (valid.length === MAX_CHECKPOINTS) valid.pop();
        valid.push({ frame, checkpoint: schedule.save() });
        startedAt = this.now();
      }
    }
    schedule.advanceToFrame(endFrame);
    const result = schedule.session.collectResult();
    this.#saved = valid;
    this.#previous = description;
    this.#releaseWhenIdle();
    return result;
  }

  #releaseWhenIdle(): void {
    if (this.#expiry !== undefined) clearTimeout(this.#expiry);
    // 只为一轮连续编辑付出额外内存，停手后不长期保留。
    this.#expiry = setTimeout(() => this.clear(), PREVIEW_IDLE_MS);
  }
}
