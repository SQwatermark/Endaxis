import { bundle, edit } from '../bundle.mjs';
await bundle('reference', {
  // 暴露与 simulate 相同的完整前置编译和兼容检查，只对本地实验包生效。
  application: s =>
    edit(
      s,
      '  #runSimulation(',
      `  prepareKernel(scenario,endFrame) {
     return prepareStandardPlayerDamageScenarioRuntime(this.#createStandardSimulationInput(scenario,endFrame)).compiled;
  }
  #runSimulation(`,
    ),
  adjust: (s, path) =>
    path === 'buffs/combatBuffDefinitions.ts'
      ? s + '\nexport {resolveCatalogProgram};'
      : path === 'abilities/abilitySystemRuntime.ts'
        ? s + '\nexport {fallbackNativeSkillType, nativeSkillInterruptPriority};'
        : undefined,
  extra: `
  export {fallbackNativeSkillType, nativeSkillInterruptPriority} from '/src/core/combat/abilities/abilitySystemRuntime';
  export {classifyDamageTags,injectDamageScaleAttributes} from '/src/core/combat/damage/damageScaleAttributes';
  export {DamageScaleAccumulator} from '/src/core/combat/damage/damageScale';
  export {elementalAttachments} from '/src/data/buffs/elementalAttachments';

  export {timeScaleCurveDefinitions as curves,timeDilationRuntimeConfig} from '/src/data/combat/timeDilationConfig';
  export {POISE_BREAK_BUFF_ID,FINISHER_ELIGIBILITY_BUFF_ID} from '/src/core/combat/buffs/poiseBreakBuffRuntime';
  export {PHYSICAL_NO_GUARD_BUFF,PHYSICAL_INFLICTION_BUFFS} from '/src/core/combat/status/physicalInfliction';
  export {ABILITY_EVENT_ACTION_CONTEXT_BINDINGS} from '/packages/game-data-contract/src/abilityEvents';
  export {summarizeModifierCondition} from '/src/core/combat/damage/modifierConditionSummary';
  export {toSimulationWorkerResult,fromSimulationWorkerResult} from '/src/application/simulation/scenarioSimulationWorkerProtocol';
  export {collectScenarioResult} from '/src/application/simulation/scenarioSimulationRuntime';
  export {projectSkillDiagnostics} from '/src/core/projection/skillDiagnostics';
  export {CombatReceiptCollector} from '/src/core/combat/receipt/combatReceipt';
  export {createBuffReceipts} from '/src/core/combat/receipt/buffReceipts';
  export {equipmentEventActionId} from '/src/core/combat/abilities/equipmentEventRuntime';
  export {deriveAnonymousDamageStepKey,deriveHitId} from '/src/core/combat/timeline/deriveHitId';
  export {CombatResources} from '/src/core/combat/resources/combatResources';
  export {attributeModifierValues} from '/src/core/combat/attributes/combatAttributes';
  export {reactionDamageKind} from '/src/core/combat/damage/reactionDamageCritical';
  export {OPERATOR_ATTRIBUTES} from '/src/core/game-data/operatorDefinition';
  export {ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE} from '/src/core/combat/attributes/operatorAttackAttributes';
  export {createOperatorAttackAttributes} from '/src/core/combat/attributes/operatorAttackAttributes';
  export {resolveStaticPlayerDamageSnapshots} from '/src/core/combat/damage/staticPlayerDamageSnapshots';
  export {damageScaleReceiptDetail,freezeAttackReceiptDetail} from '/src/core/combat/damage/attackReceiptDetail';
  export {serializeProjectDocument} from '/src/core/project/serialization';
  export {createEmptyProject,createEmptyScenario} from '/src/core/project/createProject';
  export {createTestTrack} from '/src/core/project/fixtures/track';
  export {firstScenarioEnemy} from '/src/core/project/level';
  export {compoundStatusFactories} from '/src/data/buffs/compoundStatusFactories';
  export {resolveCatalogProgram} from '/src/core/combat/buffs/combatBuffDefinitions';
  export {resolveCombatSkillCooldownConfiguration} from '/src/core/combat/runtime/operatorSkillCooldowns';
  export {FORCED_SPELL_STATUS_BUFFS} from '/src/core/combat/infliction/forcedSpellStatus';
  export {NATIVE_ELEMENT_VALUES,ELEMENTAL_ATTACHMENT_TAGS} from '/src/core/combat/infliction/elementalInfliction';
  export {DAMAGE_RESISTANCE_ATTRIBUTES} from '/src/core/combat/damage/damageResistance';
  export {isIgniteDamage} from '/src/core/combat/damage/damageDecorationGroups';
  export {createSkillSettingSource} from '/src/core/combat/infliction/skillSettings';
  export {skillSettings} from '/src/data/combat/skillSettings';
  export {placeSkillGroup} from '/src/application/editor/skillGroupPlacement';
`,
});
