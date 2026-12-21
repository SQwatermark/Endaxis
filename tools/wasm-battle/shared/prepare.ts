import { standardSimulationOptions } from '../../../src/application/simulation/createScenarioSimulationService';
import { prepareStandardPlayerDamageScenarioRuntime } from '../../../src/application/simulation/runStandardPlayerDamageScenarioSimulation';
import {
  createStandardSimulationInput,
  resolveSimulationOptions,
} from '../../../src/application/simulation/scenarioSimulationService';
import type { GameDataRepository } from '../../../src/core/game-data/gameDataRepository';
import type { ScenarioDocument } from '../../../src/core/project/schema';

/** 两种内核都从正式编译和兼容检查的结果开始，各自只负责转成自己的输入。 */
export function prepareRuntime(
  repository: GameDataRepository,
  scenario: ScenarioDocument,
  endFrame: number,
) {
  const options = resolveSimulationOptions(standardSimulationOptions(repository));
  return prepareStandardPlayerDamageScenarioRuntime(
    createStandardSimulationInput(options, scenario, endFrame),
  );
}
