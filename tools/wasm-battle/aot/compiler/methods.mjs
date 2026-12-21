import { moduleAt, snake } from './symbols.mjs';
import { BuffTick } from './buffTick.mjs';
import { Actions } from './actions.mjs';
import { Projectiles } from './projectiles.mjs';
import { Dilation, dilationFields } from './dilation.mjs';
import { Engine } from './engine.mjs';
import { Events } from './events.mjs';
import { Resources, resourceFields } from './resources.mjs';
import { Timers } from './timers.mjs';
import { Values } from './values.mjs';
import { Control } from './control.mjs';
import { Targets } from './targets.mjs';
import { Damage } from './damage.mjs';
import { Enemies } from './enemies.mjs';
import { Receipts } from './receipts.mjs';

/** 手写的 Rust 函数直接替换对应的函数体。原始参数发生变化时要求重新核对。 */
const bindings = {
  'combat/actions/actionSequenceExecution': {
    advanceActionStep: ['phase step state host deltaTime reason', 'step_bridge::advance'],
  },
  'math/combatNumbers': {
    compareCombatNumbers: ['left right operator precision="float"', 'rule_bridge::compare'],
  },
  'combat/time/timeScaleCurve': {
    solveBezierParameter: ['x0 x1 x2 x3 time', 'rules::bezier_parameter'],
    cubicBezier: ['p0 p1 p2 p3 parameter', 'rules::bezier'],
  },
  'combat/tags/gameplayTags': {
    matchesGameplayTag: ['owned required exactPath=false', 'rule_bridge::matches_tag'],
    queryGameplayTags: ['ownedTags required type exactPath=false', 'rule_bridge::query_tags'],
  },
  'combat/state/instanceState': {
    createBuffLifecycleState: ['', 'Ok(h.alloc(Data::Lifecycle(Box::default())))'],
    createBuffTriggerState: ['', 'Ok(h.alloc(Data::Trigger(Box::default())))'],
  },
  'combat/attributes/combatAttributeExecution': {
    readCombatAttribute: [
      'state attribute stage filter additionalValues',
      'attribute_bridge::read',
    ],
  },
  'combat/buffs/buffLifecycleExecution': {
    refreshBuffDuration: ['state incoming'],
    extendBuffDuration: ['state incoming'],
    setFiniteBuffDuration: ['state duration'],
    enhanceBuffLifecycle: ['state host'],
    decreaseBuffEnhancements: ['state count host'],
    finishBuffLifecycle: ['state reason host'],
    tickBuffLifecycle: ['state delta host'],
    advanceBuffTriggers: ['state deltaTime host'],
  },
};

const fields = `
length size default armed
float equal notEqual greater greaterOrEqual less lessOrEqual exact hasAny hasAll exceptAny exceptAll
id data state executeResult executionPermitted pending ticking ended instant execute tick reset end
afterInstant normal resultMode invertNextResult
lifetime ignite early dispelled absorbed other
affixSkillCastId passedTime remainingDuration timedGrowthPeriod timedGrowthRemaining started enabled
finished finishing timePaused finishable appliedTags appliedExtendTags finishReason released recycled
enhanceCount intervalSeconds remainingSeconds remainingCount
period remaining passed ready casting nextInputRegistrationId allowedNextSkillPacks basicAttackMappings
hasOutputDamageBattle targetContext prepared attachedBuffs passedFrames castStartFrame appliedCost
attemptedCost nonReturnedSpCost skillCastId inheritedSkillCastInfo inputTargets forceTimelinePayment
preparationCast reachedOperableBoundaryFrame executedExclusiveCallback operableBoundaryCandidateFrame
operableBoundaryCandidateSkillIds
frame plungingAttack skillSlotReplacements nextSkillSlotReplacementId playerActionModeActivations
nextPlayerActionModeActivationId beforeCastStarts operableBoundaries nativeSkillTypeBySkillId
skillSlotGroups activePlayerActionModeByLayer playerActionModeLayerOrder
buffBasicAttackMappings nextBasicAttackMappingId modeMappingRevision overrideMultiDashLimit
movementGaitActionCount skillMovementGaitLimit comboOffsetTargetSkillKey
comboOffsetModifier comboOffsetRecordedSkillKey currentSkillKey postSkillCastRequest
entityScaleInheritance globalInstances entityInstances ignoreGlobalTimeScaleEntityIds
nextInstanceId globalScaledTime entityScaledTimes
${resourceFields.join(' ')}
${dilationFields.join(' ')}
`
  .trim()
  .split(/\s+/);

// 手写模块与自动翻译的调用点共用字段偏移和访问器。枚举及动态键仍由对象自身处理。
const reads = `
rawValues modifiersByAttribute definitions source values baseAddition baseMultiplier
baseFinalAddition baseFinalMultiplier addition multiplier finalAddition finalMultiplier
minimum maximum otherAttributeBaseAddition otherAttributeBaseFinalMultiplier otherAttributeFinalMultiplier
tryExecute canExecute executionPolicy resultMode tick end reset
changed refreshAttributes finish
refreshStacking notify addExtendTags finishAction endDuringEnable finishChildren removeExtendTags
unregisterModifiers notifyFinished trigger tickDuringEnable canTimedGrow growTimed finishLifetime isEnabled
`
  .trim()
  .split(/\s+/);

export class NativeMethods {
  constructor(emitter, { translatedOnly = false } = {}) {
    this.emitter = emitter;
    this.pending = new Map();
    this.bound = new Set();
    this.domains = [];
    this.replacements = {};
    if (translatedOnly) return;
    if (moduleAt(emitter.code, emitter.info.entry.fn.node) === 'tools/wasm-battle/aot/entry.ts') {
      this.engine = new Engine(emitter);
      this.domains.push(this.engine, new Receipts(emitter));
    }
    this.domains.push(
      new BuffTick(emitter),
      new Actions(emitter),
      new Projectiles(emitter),
      new Dilation(emitter),
      new Resources(emitter),
      new Timers(emitter),
      new Values(emitter),
      new Control(emitter),
      new Targets(emitter),
      new Damage(emitter),
      new Enemies(emitter),
      new Events(emitter),
    );
    for (const [source, exports] of Object.entries(bindings)) {
      for (const [name, [signature, method]] of Object.entries(exports)) {
        this.bound.add(name);
        this.pending.set(name, {
          source,
          signature,
          method: method ?? 'lifecycle_bridge::' + snake(name),
        });
      }
    }
  }

  method(f) {
    for (const domain of this.domains) {
      const body = domain.method(f);
      if (body !== undefined) {
        const name = domain.constructor.name;
        this.replacements[name] = (this.replacements[name] ?? 0) + 1;
        return body;
      }
    }
    if (f.node.type !== 'FunctionDeclaration' || f.outer !== this.emitter.info.top) return;
    const binding = this.pending.get(f.name);
    if (!binding) return;
    const { source, signature, method } = binding;
    const origin = moduleAt(this.emitter.code, f.node);
    const params = f.node.params;
    const actual = params
      .map(p => {
        if (p.type === 'Identifier') return p.name;
        if (
          p.type === 'AssignmentPattern' &&
          p.left.type === 'Identifier' &&
          ['BooleanLiteral', 'StringLiteral'].includes(p.right.type)
        )
          return p.left.name + '=' + JSON.stringify(p.right.value);
        return '?';
      })
      .join(' ');
    if (origin !== `src/core/${source}.ts` || actual !== signature) {
      this.emitter.fail(f.node, 'Review native binding ' + f.name + ' in ' + origin);
    }
    this.pending.delete(f.name);
    this.replacements.shared = (this.replacements.shared ?? 0) + 1;
    if (!signature) return method;
    const args = params.map((_, i) => `arg(args,${i})`);
    if (method.startsWith('rules::'))
      return `Ok(V::num(${method}(${args.map(v => `h.num(${v})`).join(',')})))`;
    return `${method}(h,${args.join(',')})`;
  }

  // 只有显式展开动作状态工厂时才生成原生动作节点。输入数据或其他同形对象仍是普通记录。
  record(n, names, values) {
    if (!this.bound.has('advanceActionStep')) return;
    const spread = n.properties.find(p => p.type === 'SpreadElement');
    if (!spread) return;
    const factory = this.emitter.info.names.get(spread.argument.callee)?.fn;
    if (factory?.name !== 'createActionStepState') return;
    const expected = ['id', 'data', 'state', 'executeResult', 'executionPermitted'];
    if (
      moduleAt(this.emitter.code, factory.node) !== 'src/core/combat/state/actionState.ts' ||
      names.length !== expected.length ||
      expected.some((key, i) => this.emitter.literal(key) !== names[i])
    )
      this.emitter.fail(n, 'Review the ActionGraphNodeState constructor');
    this.boundActionNode = true;
    return `step_bridge::create(h,${values.join(',')})?`;
  }

  emit() {
    if (this.pending.size)
      throw Error('Missing native bindings ' + [...this.pending.keys()].join(', '));
    const names = [...new Set(fields)].map(
      field => `pub const ${snake(field).toUpperCase()}:V=${this.emitter.literal(field)};`,
    );
    if (this.bound.has('advanceActionStep') && !this.boundActionNode)
      throw Error('Missing native ActionGraphNodeState constructor');
    const access = reads.map(field => {
      const reader = this.emitter.layouts.reader(this.emitter.literal(field));
      return `pub(crate) use super::${reader} as ${snake(field)};`;
    });
    const calls = ['canExecute', 'tryExecute', 'tick', 'end', 'reset'].map(
      name =>
        `pub(crate) use super::${this.emitter.layouts.resolver(name, true)} as ${snake(name)};`,
    );
    const modules = this.domains.map(domain => {
      const source = domain.emit();
      // 独立测试只带入被测模块。完整内核中，类名变化不能让整组手写实现静默消失。
      if (this.engine && (!source || !this.replacements[domain.constructor.name]))
        throw Error('Missing native domain ' + domain.constructor.name);
      return source;
    });
    return `pub mod keys { use super::V;\n${names.join('\n')}\n}
      pub mod fields { ${access.join('\n')} }
      pub mod calls { ${calls.join('\n')} }
      ${modules.join('\n')}`;
  }
}
