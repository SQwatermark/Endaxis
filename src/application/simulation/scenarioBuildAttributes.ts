import type { AttributeModifierSlot } from '../../core/combat/attributes/combatAttributes';
import type { ScenarioDocument } from '../../core/project/schema';
import { scenarioBuildInputs } from './scenarioBuildInputs';
import type { EditorSimulation } from './editorSimulation';

export interface BuildAttributeModifier {
  readonly buffId: string;
  readonly sourceId: string;
  readonly sourceActionId: string;
  readonly attribute: string;
  readonly slot: AttributeModifierSlot;
  readonly value: number;
}
export interface ScenarioBuildAttributes {
  readonly operatorModifiers: ReadonlyMap<string, readonly BuildAttributeModifier[]>;
  readonly enemies: ReadonlyMap<string, Readonly<Record<string, number>>>;
  readonly operators: ReadonlyMap<string, Readonly<Record<string, number>>>;
}

/** 构筑属性在独立初始化环境中结算，不消费时间轴输入或推进战斗时间。 */
export function resolveScenarioBuildAttributes(
  scenario: ScenarioDocument,
  service: Pick<EditorSimulation, 'readOpeningAttributes'>,
): ScenarioBuildAttributes {
  const build = scenarioBuildInputs(scenario);
  return service.readOpeningAttributes({
    ...scenario,
    ...build,
    markers: [],
    connections: [],
    battle: { ...build.battle, prepFrames: 0, durationFrames: scenario.battle.durationFrames },
  });
}
