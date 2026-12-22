import { compileDodgeInputs } from '../../core/compiler/compileScenarioInputs';
import { compileScenarioCommands } from './compileScenarioCommands';
import type { RecordingPass } from './replayBattleInputRecording';
import { enemyTargetInputs } from '../../core/project/scenarioMarkers';
import type { ContinuationPlan } from '../../core/combat/inputs/combatInputs';
import { firstChangedFrame, PreviewCheckpoints } from './previewCheckpoints';
import {
  assertScenarioSimulationEndFrame,
  previewEndFrame,
  simulationSettings,
} from './scenarioSimulationInputs';
import type { GameDataRepository } from '../../core/game-data/gameDataRepository';
import { MAX_BATTLE_DURATION_FRAMES, type ScenarioDocument } from '../../core/project/schema';
import { encodeProjectNumber } from '../../core/project/serialization';
import {
  resolveScenarioInitialFrame,
  trackSkillCastChains,
} from '../../core/project/skillCastPlacement';
import { IndependentBattle } from '../../../packages/battle-kernel/bridge/battle.mjs';
import type { ActionExecutionTrace } from '../../core/combat/actions/actionExecutionTrace';
import { diagnoseExecution } from '../../../packages/battle-kernel/bridge/diagnose.mjs';
import { prepareEditableBattle } from '../../../packages/battle-kernel/bridge/plan.mjs';
import {
  inputBindingKey,
  type TimelineCompiler,
} from '../../../packages/battle-kernel/bridge/timeline.mjs';

interface Anchor {
  readonly id: string;
  readonly frame: number;
  readonly key: string;
}

interface SavedBattle {
  readonly token: ReturnType<IndependentBattle['save']>;
  readonly inputs: BattleInputs;
}

type BattleInputs = ReturnType<typeof describeBattle>;

/** 构筑和程序目录决定可以执行哪些技能。帧位、声明顺序、种子与接续关系属于当次排程。 */
function describeBattle(scenario: ScenarioDocument) {
  const initialFrame = resolveScenarioInitialFrame(scenario);
  const anchors: Anchor[] = [];
  let order = 0;
  const tracks = scenario.tracks.map(track => {
    if (!track) return track;
    const bindings = new Map<string, unknown>();
    const commands = new Map<string, unknown>();
    for (const cast of track.skillCasts) {
      const position = order++;
      if (cast.presentation?.disabled) continue;
      const binding = inputBindingKey(track.id, cast);
      bindings.set(binding, cast.customDefinition);
      commands.set(cast.id, [position, cast.id, binding, cast.simulationInputs?.randomSeed]);
    }
    for (const { anchor, casts } of trackSkillCastChains(track)) {
      const members = casts.map(cast => commands.get(cast.id)).filter(Boolean);
      if (!members.length) continue;
      anchors.push({
        id: anchor.id,
        frame: anchor.placement.startFrame!,
        key: JSON.stringify([anchor.id, casts.length > 1, members]),
      });
    }
    return { ...track, skillCasts: undefined, bindings: [...bindings] };
  });
  const markers = scenario.markers.filter(
    marker => marker.kind !== 'cycleBoundary' && marker.kind !== 'dodge',
  );
  const setup = JSON.stringify(
    {
      settings: simulationSettings(scenario),
      tracks,
      initialFrame,
      duration: scenario.battle.durationFrames,
      // 物品带有独立的效果程序。首帧切人参与战斗初始化。
      markers: markers.filter(
        m => m.kind === 'consumableUse' || (m.kind === 'controlSwitch' && m.frame <= initialFrame),
      ),
    },
    encodeProjectNumber,
  );
  // 起手和极限闪避成功分别入队。只调整成功帧时，起手之后的切面仍可复用。
  const events = [...markers, ...compileDodgeInputs(scenario)].map(event => ({
    frame: event.frame,
    key: JSON.stringify(event),
  }));
  const frames = [...anchors, ...events].sort((a, b) => a.frame - b.frame);
  return { initialFrame, setup, frames, anchors, events };
}

function canRetime(before: BattleInputs, next: BattleInputs, duration: number) {
  return (
    before.anchors.length === next.anchors.length &&
    before.events.length === next.events.length &&
    before.events.every((event, i) => event.key === next.events[i]!.key) &&
    before.anchors.every((anchor, i) => {
      const moved = next.anchors[i]!;
      return anchor.key === moved.key && (anchor.frame === moved.frame || moved.frame <= duration);
    })
  );
}

export function compileTimelineReplacement(
  compiler: TimelineCompiler,
  scenario: ScenarioDocument,
  repository: GameDataRepository,
  request?: InputRequest,
) {
  const { inputs, groups, markers } = compileScenarioCommands(scenario, repository);
  return compiler.replacement(scenario, {
    ...request,
    inputs,
    skillInputGroups: groups,
    initialFrame: resolveScenarioInitialFrame(scenario),
    externalEvents: markers.externalEvents,
    dodgeInputs: markers.dodges,
    operatorControl: { scheduledSwitches: markers.scheduledSwitches },
    enemyTargeting: { switches: enemyTargetInputs(scenario) },
  });
}

type InputRequest =
  | { trial: ContinuationPlan }
  | { recording: RecordingPass & { readonly fullReceipts?: boolean } }
  | { allowedForms: ReadonlyMap<string, readonly string[]> };

export class BattlePreview {
  readonly #checkpoints: PreviewCheckpoints<SavedBattle>;
  #battle?: IndependentBattle;
  #loaded?: { inputs: BattleInputs; compiler: TimelineCompiler };
  #previous?: BattleInputs;

  constructor(
    private readonly repository: GameDataRepository,
    private readonly module: WebAssembly.Module,
    now: () => number,
  ) {
    this.#checkpoints = new PreviewCheckpoints(
      now,
      () => {
        this.#battle = undefined;
        this.#loaded = undefined;
        this.#previous = undefined;
      },
      saved => this.#battle!.release(saved.token),
    );
  }

  get resumedFromFrame() {
    return this.#checkpoints.resumedFromFrame;
  }

  readOpeningAttributes(scenario: ScenarioDocument) {
    const { plan } = prepareEditableBattle(this.repository, scenario);
    return new IndependentBattle(this.module, plan).opening();
  }

  diagnoseExecution(scenario: ScenarioDocument, trace: ActionExecutionTrace) {
    return diagnoseExecution(
      this.module,
      this.repository,
      scenario,
      previewEndFrame(scenario),
      trace,
    );
  }

  resolveInputForms(
    scenario: ScenarioDocument,
    allowedForms: ReadonlyMap<string, readonly string[]>,
  ) {
    const { inputs, groups } = compileScenarioCommands(scenario, this.repository);
    if (groups.length) throw new Error('cannot resolve a chained input as a fixed skill');
    const last = inputs.reduce((latest, current) => Math.max(latest, current.frame), -Infinity);
    const chosen = new Map<string, string>();
    if (!inputs.length || !allowedForms.size) return chosen;
    // 旧项目可以在轴长之外保留技能。形态判定读到最后一次输入，不改写原轴长。
    const endFrame = Math.max(0, last);
    if (endFrame > MAX_BATTLE_DURATION_FRAMES)
      throw new RangeError('skill input exceeds maximum battle duration');
    const trial =
      endFrame > scenario.battle.durationFrames
        ? { ...scenario, battle: { ...scenario.battle, durationFrames: endFrame } }
        : scenario;
    const history = this.#simulateInputs(trial, endFrame, { allowedForms });
    for (const entry of history.entries()) {
      if (entry.event !== 'SkillInputProcessed') continue;
      const { castId, skillId } = entry.data ?? {};
      if (
        typeof castId === 'string' &&
        typeof skillId === 'string' &&
        allowedForms.get(castId)?.includes(skillId)
      ) {
        chosen.set(castId, skillId);
      }
    }
    return chosen;
  }

  clearCache() {
    this.#checkpoints.clear();
  }

  // 试排从头执行，不写入正式切面。复用现有程序时，下次预览仍会恢复到自己的排程。
  trial(scenario: ScenarioDocument, endFrame: number, plan?: ContinuationPlan) {
    if (!plan) return this.runSimulation(scenario, endFrame).receiptHistory;
    return this.#simulateInputs(scenario, endFrame, { trial: plan });
  }

  replay(pass: RecordingPass) {
    return this.#simulateInputs(pass.scenario, pass.endFrame, { recording: pass });
  }

  #simulateInputs(scenario: ScenarioDocument, endFrame: number, request: InputRequest) {
    assertScenarioSimulationEndFrame(scenario, endFrame);
    const loaded = this.#loaded;
    const reusable =
      this.#battle && loaded && loaded.inputs.setup === describeBattle(scenario).setup;
    let battle: IndependentBattle;
    let compiler: TimelineCompiler;
    if (reusable) {
      battle = this.#battle!;
      compiler = loaded.compiler;
      battle.reset();
    } else {
      const prepared = prepareEditableBattle(this.repository, scenario);
      battle = new IndependentBattle(this.module, prepared.plan);
      compiler = prepared.compiler;
    }
    battle.replaceFuture(compileTimelineReplacement(compiler, scenario, this.repository, request));
    battle.advance(endFrame);
    return battle.readHistory();
  }

  runSimulation(scenario: ScenarioDocument, endFrame: number) {
    assertScenarioSimulationEndFrame(scenario, endFrame);

    const inputs = describeBattle(scenario);
    const changed = firstChangedFrame(this.#previous, inputs);
    const result = this.#checkpoints.run(
      inputs.frames,
      inputs.initialFrame,
      endFrame,
      changed,
      saved => {
        const battle = (this.#battle ??= new IndependentBattle(this.module));
        if (!this.#loaded || this.#loaded.inputs.setup !== inputs.setup) {
          const { plan, compiler } = prepareEditableBattle(this.repository, scenario);
          battle.load(plan);
          this.#loaded = { inputs, compiler };
        } else {
          if (saved) battle.restore(saved.checkpoint.token);
          else battle.reset();
          const restored = saved?.checkpoint.inputs ?? this.#loaded.inputs;
          if (canRetime(restored, inputs, scenario.battle.durationFrames)) {
            // 旧切面只知道保存时的帧位，还要补齐此后的全部平移。
            for (const [index, { id, frame }] of inputs.anchors.entries()) {
              if (restored.anchors[index]!.frame !== frame) battle.retime(id, frame);
            }
          } else {
            battle.replaceFuture(
              compileTimelineReplacement(this.#loaded.compiler, scenario, this.repository),
            );
          }
        }
        return {
          advance: frame => battle.advance(frame),
          save: () => ({ token: battle.save(), inputs }),
          get receiptCount() {
            return battle.receiptCount;
          },
          collectResult: () => battle.collectResult(),
        };
      },
    );
    this.#previous = inputs;
    return result;
  }
}
