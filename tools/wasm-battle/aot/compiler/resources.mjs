import { NativePorts } from './ports.mjs';
import { snake } from './symbols.mjs';

const path = 'src/core/combat/resources/';
// 字段顺序由正式状态工厂确定，切面复制和通用属性读写沿用同一份状态。
const states = {
  Resources: `
    dashEnergy sp maxSp returnedSp spRecoveryPerSecond spRecoveryPauseDuration
    spRecoveryPauseRemaining ultimateEnergySystemUnlocked normalSkillUltimateEnergy
    squad operators baseUltimateRecoveryRestrictions ultimateRecoveryRestrictionHandles
    nextUltimateRecoveryRestrictionHandle sharedSpGainModifiers sharedSpRecoveryModifiers
  `
    .trim()
    .split(/\s+/),
  Vitals: `
    health poise poiseImmune maxHealth maxPoise poiseKnotThresholds poiseRecoveryTime
    poiseRecoveryTimeMultiplier poiseBrokenEndTime stopPoiseRecovery hasPoiseBrokenTag
    poiseRecoveryTimer poiseBrokenEndTimer healthFloors nextHealthFloorId
  `
    .trim()
    .split(/\s+/),
};
export const resourceFields = Object.values(states).flat();

// 保留工厂对构筑的校验、队伍成员共享引用、计时器和限制集合的创建。
// 只改变最后一个对象字面量的表示。通过对应 Rust 字段类型解析每个初始化值。
function stateFactory(e, f, kind) {
  const statements = f.node.body.body;
  const result = statements.at(-1);
  const properties = result?.argument?.properties;
  if (
    result?.type !== 'ReturnStatement' ||
    result.argument?.type !== 'ObjectExpression' ||
    properties.length !== states[kind].length ||
    properties.some(
      (p, i) => p.type !== 'ObjectProperty' || p.computed || p.key.name !== states[kind][i],
    )
  )
    e.fail(f.node, 'Review resource state factory ' + kind);
  const setup = [
    e.slots(f.node),
    e.bind(f.node.params[0], 'arg(args,0)'),
    e.slots(f.node.body),
    ...statements.slice(0, -1).map(s => e.statement(s)),
  ];
  const values = properties.map(
    p =>
      `${snake(p.key.name)}: crate::state_fields::Field::decode(${e.expr(p.value)}).ok_or_else(||h.error("invalid ${kind}.${p.key.name}"))?`,
  );
  return [
    ...setup,
    `Ok(h.alloc(Data::${kind}(Box::new(battle::resources::${kind}{${values.join(',')}}))))`,
  ].join('\n');
}

const functions = {
  combatResourceInitialization: { createCombatResourceState: 'snapshot' },
  combatVitals: { createCombatVitalsState: 'snapshot' },
  sharedSpGainModifiers: {
    resolveSharedSpGain: 'state settings source method',
    resolveSharedSpRecovery: 'state baseValue',
  },
  combatResourceExecution: {
    gainSp: 'state settings value gainKind="gain" source',
    advanceInCombatSpRecovery: 'state settings deltaSeconds',
    getUltimateEnergy: 'state operatorId',
    getMaxUltimateEnergy: 'state operatorId resolvers={}',
    changeUltimateEnergy: 'state resolvers operatorId baseValue options={}',
    canPay: 'state operatorId costs',
    pay: 'state operatorId costs options={} resolvers={}',
    gainSquadUltimateEnergyFromSkillCost:
      'state resolvers sourceOperatorId nonReturnedSpCost coefficient',
    refreshUltimateEnergyRecoveryRestriction: 'state operatorId',
    trySetUltimateEnergy: 'state operator value maxUltimateEnergy recoveryTag',
  },
  combatVitalsExecution: {
    hasVitalsPoise: 'state',
    inVitalsPoiseRecovery: 'state',
    takeVitalsDamage: 'state value',
    healVitals: 'state value',
    applyVitalsPoiseDelta: 'state delta',
    beginVitalsPoiseBreak: 'state',
    tickVitals: 'state deltaTime onTransition',
    registerVitalsHealthFloor: 'state value',
    removeVitalsHealthFloor: 'state id',
  },
};

const methods = {
  CombatResourceRuntime: { advance: ['deltaSeconds', 'advance'] },
  CombatResources: {
    consumeDashEnergy: [''],
    recoverDashEnergy: ['amount canRecoverWhenOverdraft'],
  },
  CombatVitalsRuntime: { advance: ['deltaSeconds', 'advance_vitals'] },
  CombatVitals: {
    brokenPoiseKnotCount: [''],
    takeDamage: ['value recordChange'],
    heal: ['value recordChange'],
    synchronizeMaxHealth: ['maxHealth previousMaxHealth'],
    synchronizeMaxPoise: ['maxPoise previousMaxPoise'],
  },
};

// 回执字段次序与 TS 账本一致。只在确实需要向调用方返回结果时构造对象。
const records = {
  efficiency: 'gainEfficiency sourceEfficiency totalEfficiency',
  sp: 'baseValue requestedValue actualValue previousValue currentValue gainKind',
  spData:
    'recipient baseValue requestedValue actualValue previousValue currentValue gainKind source',
  receipt: 'frame time event data',
  energy: 'operatorId baseValue requestedValue applied actualValue previousValue currentValue',
  spCost: 'resource baseValue requestedValue actualValue previousValue currentValue',
  energyCost:
    'resource operatorId baseValue requestedValue applied actualValue previousValue currentValue',
  payment: 'paid nonReturnedSpCost changes',
  dash: 'accepted legalityKnown',
  dashRecovery:
    'requestedValue actualValue previousSpent currentSpent capacity wasInOverdraft isInOverdraft',
  damage: 'requestedDamage actualDamage previousHealth currentHealth',
  heal: 'requestedHealing actualHealing overhealing previousHealth currentHealth',
  previousHealth: 'previousHealth previousMaxHealth',
};

function signature(param) {
  if (param.type === 'Identifier') return param.name;
  if (param.type !== 'AssignmentPattern' || param.left.type !== 'Identifier') return '?';
  if (param.right.type === 'StringLiteral')
    return param.left.name + '=' + JSON.stringify(param.right.value);
  if (param.right.type === 'ObjectExpression' && !param.right.properties.length)
    return param.left.name + '={}';
  return '?';
}

export class Resources {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.pending = new Map();
    const classes = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    if (!classes.has('CombatResourceRuntime') || !classes.has('CombatVitalsRuntime')) return;
    for (const [file, members] of Object.entries(functions)) {
      for (const [name, params] of Object.entries(members)) {
        this.pending.set(name, [path + file + '.ts', params, snake(name)]);
      }
    }
    for (const [cls, members] of Object.entries(methods)) {
      const file = cls[0].toLowerCase() + cls.slice(1);
      for (const [name, [params, target]] of Object.entries(members)) {
        this.pending.set(cls + '.' + name, [path + file + '.ts', params, target ?? snake(name)]);
      }
    }
    this.enabled = true;
  }

  method(f) {
    if (!this.enabled) return;
    const method = f.node.type === 'ClassMethod';
    if (!method && (f.node.type !== 'FunctionDeclaration' || f.outer !== this.emitter.info.top))
      return;
    const name = method ? f.parentClass.name.name + '.' + f.name : f.name;
    const spec = this.pending.get(name);
    if (!spec) return;
    const [source, params, target] = spec;
    if (
      f.source !== source ||
      f.node.static ||
      f.captures.length ||
      f.visitor ||
      f.local ||
      f.node.params.map(signature).join(' ') !== params
    )
      this.emitter.fail(f.node, 'Review native resource binding ' + name);
    this.pending.delete(name);
    if (name === 'createCombatResourceState') return stateFactory(this.emitter, f, 'Resources');
    if (name === 'createCombatVitalsState') return stateFactory(this.emitter, f, 'Vitals');
    const args = method ? ['h', 's'] : ['h'];
    f.node.params.forEach((_, i) => args.push(`arg(args,${i})`));
    return `resources::${target}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size)
      throw Error('Missing resource bindings: ' + [...this.pending.keys()].join(', '));
    const e = this.emitter;
    const layouts = Object.entries(records).map(([name, fields]) => {
      const id = e.layouts.record(fields.split(' ').map(k => e.literal(k)));
      return `pub const ${snake(name).toUpperCase()}:u16=${id};`;
    });

    const integration = e.native.engine
      ? `pub(super) fn frame(h:&Heap,clock:V)->R { Ok(V::num(super::frames::clock(h,clock).frame)) }
         pub(super) fn time(h:&Heap,clock:V)->R { Ok(V::num(super::frames::clock(h,clock).time())) }
         pub(super) fn record_team(h:&Heap,sink:V,frame:V,time:V,event:V,data:V)->Result<bool,V>{
           super::receipts::record_team(h,sink,frame,time,event,data)
         }`
      : `pub(super) use super::resources_ports::read::{frame,time};
         pub(super) fn record_team(_: &Heap,_:V,_:V,_:V,_:V,_:V)->Result<bool,V>{Ok(false)}`;
    return (
      `mod resource_records { use super::*; ${layouts.join('\n')} ${integration} }` +
      this.ports.emit('resources', {
        read: `
        frame time runtimeState modifiers value baseGainEfficiency attribute operation applyToReturnSpGain
        operatorId ultimateEnergy maxUltimateEnergy ultimateEnergyGainMultiplier allowedUltimateEnergyRecoveryTags
        allowed selfGainPerSp otherGainPerSp
        coefficient ignoreGainMultiplier isPercentValue recoveryTag forceTimelinePayment resource
        capacity spent inOverdraft currentHealth previousHealth healthChanged vitals
      `,
        write: 'ultimateEnergy allowedUltimateEnergyRecoveryTags spent inOverdraft',
        keys: `
        name RangeError TypeError gain refund return addition multiplier gainEfficiency
        normalAttack powerAttack normalAttackEfficiency powerAttackEfficiency
        team autoRecovery SpChanged sp ultimateEnergy poiseRecovered poiseBrokenTagEnded
      `,
        call: 'record',
        classes: {
          CombatResourceRuntime: { slots: 'resources clock receipt' },
          CombatResources: { slots: 'runtimeState' },
          CombatVitalsRuntime: { slots: 'dependencies', methods: '#publish' },
        },
      })
    );
  }
}
