import { compileCombatInputSchedule } from '../../../src/application/simulation/compileFixedCombatInputSchedule';
import { remainingCombatInputPlan } from '../../../src/application/simulation/incrementalScenarioSimulation';
import { previewEndFrame } from '../../../src/application/simulation/scenarioSimulationInputs';
import { getCombatRuntimeProgram } from '../../../src/core/combat/runtime/combatRuntimeEnvironment';
import { indexFrameInputs } from '../../../src/core/combat/runtime/scheduledMarkerInputs';
import { assertStandardPlayerDamageCompatibility } from '../../../src/core/combat/runtime/standardPlayerDamageCompatibility';
import type { GameDataRepository } from '../../../src/core/game-data/gameDataRepository';
import type { ScenarioDocument } from '../../../src/core/project/schema';
import { resolveScenarioInitialFrame } from '../../../src/core/project/skillCastPlacement';
import { GAMEPLAY_TAG_PREDEFINE } from '../../../src/data/combat/gameplayTagPredefine.generated';
import { timeScaleCurveDefinitions } from '../../../src/data/combat/timeDilationConfig';
import { prepareRuntime } from '../shared/prepare';
import type { KernelInput } from './entry';

/** 先按整轴编译并预检，再将操作交给分帧排程。liveInputStart 会在预检前移除技能块。 */
export function prepareBattleData(
  repository: GameDataRepository,
  scenario: ScenarioDocument,
  end = previewEndFrame(scenario),
) {
  const { compiled, restoredEnvironment } = prepareRuntime(repository, scenario, end);
  const {
    initialFrame,
    timeDilation,
    skillAvailabilityTags,
    inputs,
    skillInputGroups,
    consumableUses,
    dodgeInputs,
    externalEvents,
    operatorControl,
    operators,
    ...program
  } = getCombatRuntimeProgram(compiled);
  const { tagPredefine, knockDown, simulationRandomSettings } = restoredEnvironment;
  if (
    initialFrame === undefined ||
    !operatorControl ||
    !simulationRandomSettings ||
    !timeDilation ||
    skillAvailabilityTags !== tagPredefine ||
    knockDown?.predefine !== tagPredefine
  )
    throw Error('Incomplete standard battle configuration');

  const { scheduledSwitches, ...control } = operatorControl;
  const frames = indexFrameInputs(
    { scheduledSwitches, consumableUses, dodges: dodgeInputs, externalEvents },
    inputs,
  );
  // 普通施放使用干员的固定技能定义。只有自定义技能程序随输入提交，避免每个分支重复传输完整技能图。
  const custom = new Set(
    scenario.tracks
      .flatMap(t => t?.skillCasts ?? [])
      .filter(c => c.customDefinition !== undefined)
      .map(c => c.id),
  );
  const customSkillPrograms = operators
    .flatMap(o => o.skillCasts ?? [])
    .filter(c => custom.has(c.castId));
  const {
    weaknessBreakStagger,
    hitCriticalOverrides,
    elementalInflictionDocument,
    spellInflictionSettings,
    compoundStatusFactories,
  } = restoredEnvironment;
  const input = {
    endFrame: end,
    program: {
      ...program,
      operators: operators.map(({ skillCasts: _casts, ...operator }) => operator),
      initialFrame,
      deferInitialInput: true,
      operatorControl: { ...control, scheduledSwitches: [] },
    },
    plan: {
      inputs: [...frames.values()].sort((a, b) => a.frame - b.frame),
      groups: skillInputGroups ?? [],
      customSkillPrograms,
    },
    environment: {
      simulationRandomSettings,
      weaknessBreakStagger,
      hitCriticalOverrides,
      elementalInflictionDocument,
      spellInflictionSettings,
      compoundStatusFactories,
    },
    tags: GAMEPLAY_TAG_PREDEFINE,
    curves: timeScaleCurveDefinitions,
    slots: timeDilation.config.entityLifetimeUsesGlobalScaleBySlot,
  } satisfies KernelInput;

  // 改帧不改变构筑和自定义定义，但可能让原先在终点外的动作进入执行范围。
  function future(changed: ScenarioDocument, boundary: number) {
    if (resolveScenarioInitialFrame(changed) !== initialFrame)
      throw RangeError('Changing the initial frame requires a new battle');
    const plan = compileCombatInputSchedule(changed, repository);
    assertStandardPlayerDamageCompatibility({
      operators,
      inputs: plan.inputs.flatMap(({ frame, skills }) =>
        (skills ?? []).map(s => ({ ...s, frame })),
      ),
      endFrame: end,
      supportsElementalInfliction: elementalInflictionDocument !== undefined,
      supportsKnockDown: true,
    });
    return remainingCombatInputPlan({ ...plan, customSkillPrograms }, boundary);
  }
  // 和正式编译器共用发布边界。公共目录换版时返回新的对象，已发布的图不会被原地修改。
  // 自定义定义、干员起始值、方案和排程都不放入公共目录。
  const definitions = operators.length
    ? repository.actionPrograms.compileCommonDefinitions(repository.getCommonDefinitionSources())
        .buffDefinitions
    : undefined;
  return { input, definitions, initial: initialFrame, end, future };
}
