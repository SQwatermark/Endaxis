import { NativePorts } from './ports.mjs';
import { moduleAt, snake } from './symbols.mjs';

const timerSource = 'src/core/combat/time/periodicTimerExecution.ts';
const executionSource = 'src/core/combat/skills/skillCooldownExecution.ts';
const source = 'src/core/combat/skills/skillCooldown.ts';
const timer = {
  isPeriodicTimerValid: 'state',
  isPeriodicTimerReady: 'state',
  readPeriodicTimerProgress: 'state',
  resetPeriodicTimer: 'state period waitFirstPeriod',
  setPeriodicTimerRemaining: 'state remaining',
  invalidatePeriodicTimer: 'state',
  updatePeriodicTimer: 'state deltaTime',
};
const execution = {
  isSkillCooldownReady: 'cooldown',
  compileSkillCooldown: 'periodFrames commitFrame',
  createSkillCooldownState: 'program',
  readSkillCooldown: 'state',
  reserveSkillCooldown: 'state program resolvePeriodFrames',
  advanceSkillCooldown: 'state deltaFrames=1',
  reduceSkillCooldownByRatio: 'state ratio',
  reduceSkillCooldownByFrames: 'state frames',
  setSkillCooldownByRatio: 'state ratio',
  setSkillCooldownProgress: 'state progress',
  overrideSkillCooldown: 'state program ready',
  setSkillCooldownFrames: 'state frames',
  finishSkillCooldownCast: 'state program',
  prepareReadySkillCooldownSet: 'state periodFrames',
};
const methods = {
  constructor: 'periodFrames commitFrame resolvePeriodFrames state',
  snapshot: '',
  ready: '',
  canCast: '',
  runtimeState: '',
  castReadiness: '',
  tryReserve: '',
  advanceFrame: '',
  advance: 'deltaFrames=1',
  reduceByPeriodRatio: 'ratio',
  reduceByFrames: 'frames',
  setByPeriodRatio: 'ratio',
  setProgress: 'progress',
  overrideByTimeline: 'ready',
  setRemainingFrames: 'frames',
  prepareSet: '',
  finishCast: '',
};
const changes = {
  reduceSkillCooldownByRatio: 'ReduceRatio',
  reduceByPeriodRatio: 'ReduceRatio',
  reduceSkillCooldownByFrames: 'ReduceFrames',
  reduceByFrames: 'ReduceFrames',
  setSkillCooldownByRatio: 'SetRatio',
  setByPeriodRatio: 'SetRatio',
  setSkillCooldownProgress: 'SetProgress',
  setProgress: 'SetProgress',
  setSkillCooldownFrames: 'SetFrames',
  setRemainingFrames: 'SetFrames',
};

const layouts = {
  EMPTY_PROGRAM: 'periodFrames configured',
  PROGRAM: 'periodFrames commitFrame configured',
  STATE: 'timer reservedByCurrentCast',
  SNAPSHOT: 'configured ready remainingFrames progress',
  READINESS: 'oneReady maxPassedTime startCdFrame',
};

/** 类和独立函数共享一份计时算法。现成的账本按引用传入构造器。 */
export class Timers {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.enabled = [...emitter.info.classes.values()].some(
      cls => cls.name.name === 'SkillCooldown' && moduleAt(emitter.code, cls.node) === source,
    );
    this.pending = new Set([
      ...Object.keys(timer),
      ...Object.keys(execution),
      ...Object.keys(methods),
    ]);
  }

  method(f) {
    const e = this.emitter;
    const top = f.outer === e.info.top && f.node.type === 'FunctionDeclaration';
    if (
      top &&
      f.source === 'src/core/combat/state/environmentState.ts' &&
      f.name === 'createPeriodicTimerState'
    ) {
      if (f.node.params.length || f.captures.length)
        e.fail(f.node, 'Review periodic timer factory');
      return 'Ok(h.alloc(Data::Timer(Default::default())))';
    }
    if (!this.enabled) return;
    let spec;
    if (top && f.source === timerSource) spec = timer;
    else if (top && f.source === executionSource) spec = execution;
    else if (
      f.source === source &&
      f.parentClass?.name.name === 'SkillCooldown' &&
      ['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)
    )
      spec = methods;
    else return;
    if (!Object.hasOwn(spec, f.name)) return;
    const params = f.node.params
      .map(p => (p.type === 'AssignmentPattern' ? p.left.name + '=' + p.right.value : p.name))
      .join(' ');
    if (f.captures.length || params !== spec[f.name] || !this.pending.delete(f.name))
      e.fail(f.node, 'Review timer binding ' + f.name);
    const args = f.node.params.map((_, i) => `arg(args,${i})`);
    if (Object.hasOwn(changes, f.name)) {
      const mode = changes[f.name];
      const prepare =
        spec === methods && mode.startsWith('Set') ? 'timers::prepare_set(h,s)?;' : '';
      const state = spec === methods ? 'timers::state(h,s)' : args[0];
      return `${prepare}timers::change(h,${state},timers::Change::${mode}(timers::number(${args.at(-1)}))).map(V::bool)`;
    }
    if (spec === methods) {
      switch (f.name) {
        case 'runtimeState':
          return 'Ok(timers::state(h,s))';
        case 'snapshot':
          return 'timers::read_skill_cooldown(h,timers::state(h,s))';
        case 'ready':
        case 'canCast':
        case 'tryReserve':
        case 'finishCast':
          return `timers::${snake(f.name)}(h,s).map(V::bool)`;
        case 'advanceFrame':
          return 'timers::advance(h,s,1.0).map(V::bool)';
        case 'advance':
          return 'timers::advance(h,s,timers::delta(arg(args,0))).map(V::bool)';
      }
      args.unshift('s');
    }
    return `timers::${snake(f.name)}(h,${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size) throw Error('Missing timer bindings ' + [...this.pending].join(', '));
    const e = this.emitter;
    const fps = e.info.globals.find(sym => sym.name === 'COMBAT_FRAMES_PER_SECOND');
    if (!fps || fps.mutable) throw Error('Expected immutable combat frame rate');
    const records = Object.entries(layouts).map(([name, fields]) => {
      const id = e.layouts.record(fields.split(' ').map(k => e.literal(k)));
      return `pub const ${name}:u16=${id};`;
    });
    const ports = this.ports.emit('timers', {
      classes: { SkillCooldown: { source, slots: '#program #state #resolvePeriodFrames' } },
      read: 'period remaining passed periodFrames commitFrame configured timer reservedByCurrentCast oneReady maxPassedTime startCdFrame',
      write: 'period remaining passed reservedByCurrentCast',
    });
    return `${ports}
      mod timer_records{
        use super::*;
        ${records.join('\n')}
        #[inline] pub fn frames_per_second(h:&Heap)->f64{h.num(${e.read(fps)})}
      }`;
  }
}
