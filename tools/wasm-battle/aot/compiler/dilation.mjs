import { NativePorts } from './ports.mjs';
import { moduleAt, snake } from './symbols.mjs';

const source = 'src/core/combat/time/timeDilationRuntime.ts';
const curveSource = 'src/core/combat/time/timeScaleCurve.ts';

const methods = {
  currentGlobalScale: '',
  time: '',
  getEntityClock: 'entityId',
  getEntityScale: 'entityId',
  getOperatorScale: 'operatorId',
  getAbilityTickDeltas: 'operatorId rawDeltaSeconds',
  advanceFrame: '',
  stop: 'instanceId',
  tryAddGlobal: 'candidate',
  tryAddEntity: 'candidate ignoreSlotCheck',
};
const functions = {
  advanceTimeDilation: 'state curves observer',
  localTimeScale: 'state entityId',
  entityIgnoresGlobalTimeScale: 'state entityId',
  refreshInheritedEntityScales: 'state',
  entityTimeScale: 'state entityId globalScale localScale',
  selectActiveGlobalTimeDilation: 'state',
  tickGlobalTimeDilation: 'curves instance deltaSeconds',
  tickEntityTimeDilation: 'curves instance deltaSeconds globalScale',
};
const curve = {
  compileTimeScaleCurve: 'keys',
  evaluateTimeScaleCurve: 'keys time',
  evaluateSegment: 'left right time',
};
const deltaFields = [
  'defaultDeltaSeconds',
  'globalScaledDeltaSeconds',
  'selfScaledDeltaSeconds',
  'globalAndSelfScaledDeltaSeconds',
  'skillCooldownDeltaSeconds',
];

const states = {
  startGlobal: {
    variant: 'GlobalDilation',
    type: 'Global',
    fields: 'id durationSeconds elapsedSeconds slot priority currentScale active',
  },
  startEntity: {
    variant: 'EntityDilation',
    type: 'Entity',
    fields:
      'id entityId durationSeconds elapsedSeconds slot priority currentScale active curveId lifetimeUsesGlobalScale',
  },
  inheritEntityScale: {
    variant: 'ScaleInheritance',
    type: 'Inheritance',
    fields: 'sourceId inheritedScale sourceFinalScale sourceIgnoresGlobal',
  },
};

export const dilationFields = Object.values(states).flatMap(state => state.fields.split(' '));

// 沿用 TS 创建实例的求值顺序、准入和通知。只将已知的常驻字段装进原生状态。
function bindState(e, f, { variant, type, fields }) {
  const statements = f.node.body.body;
  const node =
    type === 'Inheritance'
      ? statements.find(s => s.expression?.callee?.property?.name === 'set')?.expression
          .arguments[1]
      : statements.flatMap(s => s.declarations ?? []).find(d => d.id.name === 'instance')?.init;
  const names = fields.split(' ');
  if (
    node?.type !== 'ObjectExpression' ||
    names.some((name, i) => node.properties[i]?.key?.name !== name || node.properties[i].computed)
  )
    e.fail(f.node, 'Review time dilation state ' + type);
  const replacements = (e.nativeExpressions ??= new Map());
  replacements.set(node, () => {
    const values = names.map((name, index) => {
      const value = e.expr(node.properties[index].value);
      const native = ['sourceId', 'entityId', 'slot'].includes(name)
        ? value
        : ['active', 'sourceIgnoresGlobal', 'lifetimeUsesGlobalScale'].includes(name)
          ? `(${value})==V::T`
          : `h.num(${value})`;
      return `${snake(name)}:${native}`;
    });
    const define = p => {
      if (p.type !== 'ObjectProperty' || p.computed || names.includes(p.key.name))
        e.fail(p, 'Review optional time dilation field');
      return `h.define(instance,${e.key(p.key, false)},${e.expr(p.value)});`;
    };
    const extra = node.properties.slice(names.length).map(p => {
      if (p.type !== 'SpreadElement') return define(p);
      const branch = p.argument;
      if (
        branch.type !== 'ConditionalExpression' ||
        branch.consequent.type !== 'ObjectExpression' ||
        branch.alternate.type !== 'ObjectExpression'
      )
        e.fail(p, 'Review time dilation field condition');
      return `if h.truth(${e.expr(branch.test)}) {
          ${branch.consequent.properties.map(define).join('\n')}
        } else {
          ${branch.alternate.properties.map(define).join('\n')}
        }`;
    });
    return `{let instance=h.alloc(Data::${variant}(Box::new(battle::dilation::${type}{
      ${values.join(',')}
    })));${extra.join('\n')}instance}`;
  });
}

/** 切面仍由运行时的实例数组和继承表持有。帧计算只读写已有字段。 */
export class Dilation {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.enabled = [...emitter.info.classes.values()].some(
      cls => cls.name.name === 'TimeDilationRuntime' && moduleAt(emitter.code, cls.node) === source,
    );
    this.pending = new Set([
      ...Object.keys(methods),
      ...Object.keys(functions),
      ...Object.keys(curve),
      ...Object.keys(states),
    ]);
  }

  method(f) {
    if (!this.enabled) return;
    const e = this.emitter;
    const top = f.outer === e.info.top && f.node.type === 'FunctionDeclaration';
    let signature;
    if (f.source === curveSource && top) signature = curve;
    else if (f.source === source && top) signature = functions;
    else if (
      f.source === source &&
      f.parentClass?.name.name === 'TimeDilationRuntime' &&
      ['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)
    )
      signature = methods;
    else return;
    if (signature === methods && Object.hasOwn(states, f.name)) {
      if (!this.pending.delete(f.name)) e.fail(f.node, 'Duplicate time dilation constructor');
      bindState(e, f, states[f.name]);
      return;
    }
    if (!Object.hasOwn(signature, f.name)) return;
    const actual = f.node.params.map(p => p.name ?? p.left?.name).join(' ');
    if (f.captures.length || actual !== signature[f.name] || !this.pending.delete(f.name))
      e.fail(f.node, 'Review time dilation binding ' + f.name);
    const args = f.node.params.map((_, i) => `arg(args,${i})`);
    if (signature === methods) args.unshift('s');
    return `dilation::${snake(f.name)}(h,${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size)
      throw Error('Missing time dilation bindings ' + [...this.pending].join(', '));
    const e = this.emitter;
    const interval = e.info.globals.find(sym => sym.name === 'COMBAT_FRAME_INTERVAL');
    if (!interval || interval.mutable) throw Error('Expected immutable combat frame interval');
    const layout = e.layouts.record(deltaFields.map(name => e.literal(name)));
    const ports = this.ports.emit('dilation', {
      classes: {
        TimeDilationRuntime: { source, slots: 'runtimeState programs #observer' },
        ProgramIndex: { source: 'src/core/combat/runtime/programIndex.ts', slots: '#values' },
      },
      read: `globalInstances entityInstances entityScaleInheritance ignoreGlobalTimeScaleEntityIds
        globalScaledTime entityScaledTimes currentScale active durationSeconds elapsedSeconds
        entityId id slot priority curveId constantScale lifetimeUsesGlobalScale ignoredOperatorIds
        influenceSkillCooldownSeconds sourceId sourceFinalScale sourceIgnoresGlobal inheritedScale
        time value weightedMode inWeight outWeight inTangent outTangent`,
      write: `globalScaledTime currentScale active elapsedSeconds sourceFinalScale sourceIgnoresGlobal inheritedScale`,
      call: 'ended',
      keys: 'entity global natural replaced stopped time curveId ignoredOperatorIds constantScale influenceSkillCooldownSeconds',
      functions: 'snapshotInstance uniformAbilityTickDeltas validateKeys',
    });
    return `${ports}
      const ABILITY_TICK_DELTAS_LAYOUT:u16=${layout};
      #[inline] fn combat_frame_interval(h:&Heap)->f64 { h.num(${e.read(interval)}) }`;
  }
}
