// 网页端把已发生的战斗事实展开为公共结果。
export { postSimulationResult } from '../../../src/application/simulation/scenarioSimulationWorkerProtocol';
export { collectScenarioResult } from '../../../src/application/simulation/scenarioSimulationRuntime';
export { projectSkillDiagnostics } from '../../../src/core/projection/skillDiagnostics';
export { CombatReceiptCollector } from '../../../src/core/combat/receipt/combatReceipt';
export { buffDamageSignature } from '../../../src/core/combat/receipt/buffReceiptProjection';
export { createBuffReceiptProjection } from '../../../src/core/combat/receipt/buffReceiptProjection';
export { projectBuffAttributes } from '../../../src/core/combat/receipt/buffReceiptProjection';
export { projectBuffDamageEffect } from '../../../src/core/combat/receipt/buffReceiptProjection';
export { deriveHitId } from '../../../src/core/combat/timeline/deriveHitId';
export { projectCombatResources } from '../../../src/core/combat/resources/combatResourceProjection';
