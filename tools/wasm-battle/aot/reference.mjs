import { bundle } from '../bundle.mjs';

// 原样打包正式的模拟、投影和 Worker 协议。只导出入口，不改写生产源码。
await bundle('aot-reference', {
  extra: `
  export { prepare, prepareProject } from '/tools/wasm-battle/aot/session';
  export { projectSkillDiagnostics } from '/src/core/projection/skillDiagnostics';
  export { postSimulationResult, fromSimulationWorkerResult } from '/src/application/simulation/scenarioSimulationWorkerProtocol';
  export { restoreCombatReceiptView } from '/src/core/combat/receipt/combatReceiptHistory';
  export { serializeProjectDocument } from '/src/core/project/serialization';
  export { createEmptyProject, createEmptyScenario } from '/src/core/project/createProject';
  export { createTestTrack } from '/src/core/project/fixtures/track';
  export { firstScenarioEnemy } from '/src/core/project/level';
  export { placeSkillGroup } from '/src/application/editor/skillGroupPlacement';
`,
});
