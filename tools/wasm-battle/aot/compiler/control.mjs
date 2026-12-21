import { NativePorts } from './ports.mjs';
import { moduleAt, snake } from './symbols.mjs';

// 涉及动作回调装配的低频入口继续从 TS 生成。这里声明需要直连的查询和帧推进方法。
const classes = {
  AbilitySkillSlots: {
    module: 'slots',
    source: 'src/core/combat/abilities/abilitySkillSlots.ts',
    slots: 'state #keyBySkill',
    calls: 'change',
    methods: {
      keyForSkill: 'skillId',
      resolve: 'skillId',
      require: 'key',
      finish: 'key registrationId',
      advance: 'deltaSeconds',
    },
  },
  ComboWindowRuntime: {
    module: 'windows',
    source: 'src/core/combat/skills/comboWindowRuntime.ts',
    slots: 'runtimeState clock receipt #operatorOrder',
    methods: {
      pending: '',
      first: '',
      hasPending: 'operatorId',
      isLocked: '',
      isPerfect: 'qte remainingFrames',
      perfectOperators: '',
      recordPerfectChanges: 'previous',
      orderedRecords: '',
      advanceFrame: '',
      advance: 'deltaSeconds',
    },
  },
  OperatorControlRuntime: {
    module: 'operators',
    source: 'src/core/combat/skills/operatorControlRuntime.ts',
    slots: 'runtimeState options',
    methods: {
      currentOperatorId: '',
      isControlled: 'operatorId',
      nextLivingOperator: 'order alive',
      advanceFrame: 'controlledOperatorId',
      applyInput: 'controlledOperatorId',
      select: 'controlledOperatorId input',
      apply: 'readControl input',
    },
  },
  PlayerMultiDashRuntime: {
    module: 'dash',
    source: 'src/core/combat/skills/playerMultiDashRuntime.ts',
    slots: 'runtimeState timing',
    methods: {
      recordDash: '',
      advanceFrame: 'globalDeltaFrames',
      inspect: 'limitOverride',
      inputBoundary: '',
      secondDashBoundary: '',
    },
  },
  OperatorCenterStateRuntime: {
    module: 'center',
    source: 'src/core/combat/skills/operatorCenterStateRuntime.ts',
    slots: 'runtimeState #options',
    calls: 'recordDodge enterPerfectDodgeSkill',
    methods: {
      onPostSkillCastResolved: '',
      canDeclarePerfectDodgeSuccess: 'dashId',
      leaveDash: '',
      onSkillChanged: 'type',
      shouldLeaveDashForFree: 'facts',
      advanceFrame: 'deltaFrames',
      inspect: '',
    },
  },
  DodgeInputRuntime: {
    module: 'dodge',
    source: 'src/core/combat/skills/dodgeInputRuntime.ts',
    slots: 'options',
    methods: {
      applyInputs: 'state inputs',
      applyInput: 'state input',
      applyDash: 'state input recordedPressIndex',
    },
  },
};

const records = {
  DASH: 'canStartMultiDash repeatDashTooEarly multiDashLimitReached multiDashCount multiDashLimit',
  CENTER: 'canConsumeAttack canLeaveForAttack perfectDodgeDashAvailable',
  RECEIPT: 'frame time event sourceId data',
  LOCK_RECEIPT: 'frame time event data',
  EXPIRED: 'windowSequence nextSkillKey',
  TARGET: 'sourceId targetId',
};

export class Control {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.enabled = [...emitter.info.classes.values()].some(
      cls =>
        cls.name.name === 'ComboWindowRuntime' &&
        moduleAt(emitter.code, cls.node) === classes.ComboWindowRuntime.source,
    );
    this.pending = new Set(
      Object.entries(classes).flatMap(([name, spec]) =>
        Object.keys(spec.methods).map(method => name + '.' + method),
      ),
    );
  }

  method(f) {
    if (!this.enabled || !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)) return;
    const name = f.parentClass?.name.name;
    if (!Object.hasOwn(classes, name)) return;
    const spec = classes[name];
    if (spec.source !== f.source || !Object.hasOwn(spec.methods, f.name)) return;
    const key = name + '.' + f.name;
    const params = f.node.params.map(p => p.name ?? p.left?.name).join(' ');
    if (f.captures.length || params !== spec.methods[f.name] || !this.pending.delete(key))
      this.emitter.fail(f.node, 'Review control binding ' + key);
    const args = ['h', 's', ...f.node.params.map((_, i) => `arg(args,${i})`)];
    return `control::${spec.module}::${snake(f.name)}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size) throw Error('Missing control bindings ' + [...this.pending].join(', '));
    const e = this.emitter;
    const limit = e.info.globals.find(sym => sym.name === 'DEFAULT_MULTI_DASH_LIMIT');
    if (!limit || limit.mutable) throw Error('Expected immutable multi-dash limit');
    const layouts = Object.entries(records).map(([name, fields]) => {
      const id = e.layouts.record(fields.split(' ').map(k => e.literal(k)));
      return `pub const ${name}:u16=${id};`;
    });
    const ports = this.ports.emit('control', {
      classes: Object.fromEntries(
        Object.entries(classes).map(([name, spec]) => [
          name,
          { source: spec.source, slots: spec.slots, methods: spec.calls },
        ]),
      ),
      read: `skillSlotGroups skillSlotReplacements registrationId revertedSkillKey
        inheritOriginSkillCooldownProgress currentSkillKey baseSkillKey stableInputSkillKeys remainingSeconds
        globallyPaused pausedOperators locks records ringQtes operatorId candidates openedFrame activationSequence
        sequence remainingFrames nextSkillKey startRemainingFrames earlyDurationFrames activeDurationFrames listening
        frame time receipt clock configuration readControl kind castId skillId
        dashInputCooldownFrames dashSecondDashIntervalFrames framesSinceLastDash count
        state dashId dashBuffReferences dashTimingKnown perfectDodgeConsumed perfectDodgeActive pendingPerfectDodgeId
        attackBlockRemainingFrames attackAllowRemainingFrames perfectDodgeDashBlockRemainingFrames
        hasMoveCommand sharedExitCondition movementModeIsDash movementBlocksFreeTransition
        declaredSuccessIds executedDashIds dodgeId`,
      write: `remainingSeconds remainingFrames framesSinceLastDash count state dashId perfectDodgeActive
        pendingPerfectDodgeId attackBlockRemainingFrames attackAllowRemainingFrames perfectDodgeDashBlockRemainingFrames`,
      call: `record readControl isInPresentation controlSwitchBlocker switching controlChanged emit
        clearDashBuffs executeDash declarePerfectDodgeSuccess`,
      keys: `name RangeError active lockSequence ComboLockExpired ComboWindowExpired ComboRingQteActiveChanged
        manual skill automatic recorded switchKind castId skillId blocker ControlInputBlockedByPresentation
        ControlSwitchBlockedByTag frame time event sourceId targetId data ownerSwitchToCenter ownerSwitchToGuard
        free dash attack dodge perfectDodgeSuccess PerfectDodgeDeclarationRejected reason nativeSkillNotStarted`,
    });
    return `${ports}
      mod control_records {
        use super::*;
        ${layouts.join('\n')}
        #[inline] pub fn default_dash_limit(h:&Heap)->V { ${e.read(limit)} }
      }`;
  }
}
