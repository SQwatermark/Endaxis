/**
 * 用显式注入的游戏数据仓库装配正式场景模拟服务。
 *
 * 浏览器主线程可以传完整编辑器仓库，后台 Worker 可以传当前场景的小仓库；两边使用完全
 * 相同的编译器、运行时规则和资源常量。
 */
import type { GameDataRepository } from '../../core/game-data/gameDataRepository';

import { standardScenarioOptions } from './standardCombatConfig';
import { skillSettings } from '../../data/combat/skillSettings';
import {
  ScenarioSimulationService,
  type ScenarioSimulationServiceOptions,
} from './scenarioSimulationService';

export function createScenarioSimulationService(
  repository: GameDataRepository,
  options: Pick<
    ScenarioSimulationServiceOptions,
    'reuseCheckpoint' | 'performanceNow' | 'criticalSamples' | 'probabilitySamples'
  > = {},
): ScenarioSimulationService {
  return new ScenarioSimulationService({
    ...options,
    ...standardScenarioOptions(repository),
    spellInflictionSettings: skillSettings,
  });
}
