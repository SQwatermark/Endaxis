import { NativePorts } from './ports.mjs';

const first = 'arg(args,0)';
const second = 'arg(args,1)';
const timeline = (variant, ...parameters) => {
  const args = parameters.length ? `(${parameters.map(p => `h.num(${p})`).join(',')})` : '';
  return `timelines::perform(h,s,timelines::Operation::${variant}${args})`;
};

// 执行计划只随装配对象创建。恢复切面也走构造器，不能把旧分支的回调带入新分支。
const classes = {
  CombatInputRuntime: {
    source: 'runtime/combatInputRuntime',
    methods: {
      hasPendingContinuation: ['', 'skill_inputs::pending(h,s).map(V::bool)'],
      applyCurrentFrame: ['phase', 'skill_inputs::apply(h,s,arg(args,0))'],
    },
  },
  CombatClock: {
    source: 'time/combatClock',
    bind: 'frames',
    methods: {
      frame: ['', 'Ok(V::num(frames::clock(h,s).frame))'],
      time: ['', 'Ok(V::num(frames::clock(h,s).time()))'],
      advanceFrame: ['', 'frames::advance_clock(h,s)'],
    },
  },
  CombatRuntimeAssembly: {
    source: 'runtime/combatRuntimeAssembly',
    methods: {
      '#createFramePipeline': [
        'boundBattleRuntimes enemyLifecycle',
        `frames::create(h,s,${first},${second})`,
      ],
      advanceEmptyInputFrames: ['count', `frames::advance_empty(h,s,h.num(${first}))`],
    },
  },
  CombatFramePipeline: {
    source: 'runtime/combatFramePipeline',
    methods: {
      advanceFrame: ['inputs', `frames::advance(h,s,${first},1.)`],
      advanceFrames: ['count inputs', `frames::advance(h,s,${second},h.num(${first}))`],
    },
  },
  TimelineActionProcessor: {
    source: 'timeline/timelineActionProcessor',
    methods: {
      'static bind': ['actions bind lifecycle saved', 'timelines::bind(h,args)'],
      isComplete: ['', timeline('Complete')],
      reset: ['', timeline('Reset')],
      tick: ['currentFrame deltaTime', timeline('Tick', first, second)],
      jumpTo: ['destinationFrame currentFrame', timeline('Jump', first, second)],
      finish: ['currentFrame', timeline('Finish', first)],
      end: ['currentFrame', timeline('End', first)],
    },
  },
  SkillRuntime: {
    source: 'skills/skillRuntime',
    omitted: ['executionHost'],
    methods: {
      '#createTimeline': ['state', 'timelines::skill(h,s,arg(args,0))'],
      advance: [
        'timelineDeltaSeconds cooldownDeltaSeconds',
        `skills::advance(h,s,h.num(${first}),h.num(${second}))`,
      ],
      '#tick': ['deltaTime', `skills::tick(h,s,h.num(${first}))`],
      '#finish': ['reason', `skills::finish(h,s,${first})`],
      record: ['event data targetId producedBy', 'skills::record(h,s,args)'],
    },
  },
  AbilitySystemRuntime: {
    source: 'abilities/abilitySystemRuntime',
    bind: 'abilities',
    omitted: ['tickBindings', 'unsharedActiveSkills'],
    methods: {
      '#bindSkillTick': [
        'skill order',
        `abilities::register(h,s,${first},h.num(${second}) as usize)`,
      ],
      '#activateSkill': ['skill', `abilities::activate(h,s,${first})`],
      advanceFrame: ['', 'abilities::advance(h,s)'],
    },
  },
};

const functions = {
  bindOperatorAbilitySystem: [
    'runtime/operatorAbilitySystem',
    'options',
    `abilities::operator(h,${first})`,
  ],
  createTimelineActionState: [
    'state/actionState',
    '',
    'Ok(h.alloc(Data::Timeline(Box::default())))',
  ],
  createSkillExecutionState: ['state/abilityState', '', 'skills::create(h)'],
  createAbilitySystemState: ['state/abilityState', '', 'abilities::create(h)'],
  createTimeDilationState: ['state/environmentState', '', 'dilation::create(h)'],
  beginSkillCast: [
    'skills/skillExecution',
    'state frame allocateCastId',
    `skills::begin(h,${first},h.num(${second}),arg(args,2))`,
  ],
};

export class Engine {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.pending = new Set(Object.keys(functions));
    for (const [name, cls] of Object.entries(classes)) {
      for (const member of Object.keys(cls.methods)) this.pending.add(name + '.' + member);
      for (const field of cls.omitted ?? []) this.pending.add(name + '.#' + field);
      if (cls.bind) this.pending.add(name + '.constructor');
    }
  }

  initializer(cls, field) {
    if (
      field.key.type === 'PrivateName' &&
      classes[cls.name.name]?.omitted?.includes(field.key.id.name)
    ) {
      this.pending.delete(cls.name.name + '.#' + field.key.id.name);
      return 'V::U';
    }
  }

  // 手写执行计划取代了这些私有字段。新增的普通方法不能读到一个未初始化的占位值。
  checkPrivateAccess(cls, field) {
    const name = cls.name.name;
    if (classes[name]?.omitted?.includes(field.id.name))
      this.emitter.fail(field, 'Review access to replaced field ' + name + '.#' + field.id.name);
  }

  bind(f) {
    const name = f.parentClass.name.name;
    const cls = classes[name];
    if (!cls?.bind) return;
    this.check(f, name + '.constructor', cls.source);
    return `${cls.bind}::bind(h,s)?;`;
  }

  check(f, key, source, signature) {
    if (
      !this.pending.delete(key) ||
      f.source !== `src/core/combat/${source}.ts` ||
      (signature !== undefined && f.node.params.map(p => p.name ?? '?').join(' ') !== signature)
    )
      this.emitter.fail(f.node, 'Review native execution binding ' + key + ' in ' + f.source);
  }

  method(f) {
    if (
      f.node.type === 'FunctionDeclaration' &&
      f.outer === this.emitter.info.top &&
      Object.hasOwn(functions, f.name)
    ) {
      const [source, params, body] = functions[f.name];
      this.check(f, f.name, source, params);
      return body;
    }
    if (
      !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type) ||
      f.node.kind === 'constructor'
    )
      return;
    const owner = f.parentClass.name.name;
    const cls = classes[owner];
    const field = f.node.key;
    const key =
      (f.node.static ? 'static ' : '') +
      (field.type === 'PrivateName' ? '#' + field.id.name : field.name);
    if (!cls || !Object.hasOwn(cls.methods, key)) return;
    const [params, body] = cls.methods[key];
    this.check(f, owner + '.' + key, cls.source, params);
    return body;
  }

  emit() {
    if (this.pending.size)
      throw Error('Missing execution bindings ' + [...this.pending].join(', '));
    const ports = this.ports;
    return [
      ports.emit('sessions', {
        read: 'kind frame endFrame inputs history plan receiptBaseId id',
        keys: 'advance collect save restore replaceFuture release reset history id receiptPrefix entries frame boundary',
        classes: {
          CombatInputSchedule: {
            slots: 'session #plan #skills #inputBoundary #nextIndex #customSkillProgramsByCastId',
            methods: '#assertCurrent #frameInput save',
          },
          CombatInputScheduleCheckpoint: { methods: 'fork replaceFuture' },
          StandardPlayerDamageCombatSession: { slots: 'runtime', methods: 'collectResult' },
          CombatRuntimeSession: {
            slots: '#current',
            methods:
              'advanceFrames applyInitialInput advanceInputFrame frame initialInputPending nextInputFrame #applyLiveInput',
          },
        },
        functions: 'start',
      }),
      ports.emit('skill_inputs', {
        read: 'continuation order inputs state nextIndex previous stopped frame mode operatorId skillId castId',
        write: 'nextIndex previous stopped frame skillId',
        call: 'canContinue resolveContinuation submit',
        keys: 'recursive compact inputRejected',
        classes: {
          CombatInputRuntime: {
            slots:
              'runtimeState #nextInputIndex #inputs #plan #continuationInputs #declarationOrder #activeGroups #groupByCastId',
            methods: '#submitContinuation #stopGroup #deactivate #stopOtherGroupsForInput',
          },
        },
      }),
      ports.emit('frames', {
        read: `enemyInstances buffRuntime knockDown vitalsRuntime ownerId ability center runtimeState freeJump frame typhoeaArcherySelection registrations
          instances nextInstanceId instanceId remainingDuration
          frameEndEvents controlInputs skillInputs externalEvents
          inputs recordedAttack heldPressIndex pending heldSlotButtons pendingSlotSkill`,
        keys: 'other',
        write: 'remainingDuration',
        call: 'advanceFrame advance recycleFinishedBuffs advanceWithDeltas',
        classes: {
          CombatFramePipeline: { construct: true, slots: 'clock #systems' },
          CombatRuntimeAssembly: {
            slots: `stateGraph sharedState simulation clock resources receipt globalBuffs timeDilation comboWindows abilityEntities projectileLifetimes
              #options #operatorControl #operatorOrder #operatorSystems #playerMultiDash #inputExecution`,
            methods:
              '#requireInitialInputApplied #requireLiveInputs #liveFrameInputs #advanceTyphoeaArchery #requireAbilitySystem',
          },
          GlobalBuffRuntime: { slots: 'runtimeState', methods: 'finishInstance' },
          CombatResourceRuntime: { construct: true },
          AbilitySystemRuntime: { methods: 'advanceFreeJump' },
          CombatClock: { slots: 'runtimeState' },
          BuffDefinitionOperationTarget: { slots: 'container' },
        },
      }),
      ports.emit('timelines', {
        read: 'sequence endFrame startFrame started ended scheduling sequences timelineActions runtimeState',
        call: 'execute reset tick end',
        records: { state: 'scheduling sequences' },
        keys: 'sequence TimelineActionStarted TimelineActionEnded',
        classes: {
          TimelineActionProcessor: { construct: true, slots: '#host runtimeState' },
          SkillRuntime: { slots: '#program', methods: '#sequenceRuntime' },
          CombatActionSequenceRuntime: { methods: 'createSequence' },
          ActionGraphExecution: {},
        },
      }),
      ports.emit('skills', {
        read: `costFrame naturalDurationFrames exclusiveFrame offsetRecordFrame onSkillExclusiveTimeExecuted nextCastId emitSkillInterrupted clock markedCanInterrupt
          receipt skillId castId eventSourceId
          inputTargets skipApplyCost forceTimelinePayment inheritedSkillCastInfo nonReturnedSpCost skillCastId`,
        write: 'timeline',
        keys: 'SkillCooldownReady SkillCooldownRefunded SkillEnded SkillInterrupted reason nextCastId take skillId castId frame time event sourceId producedBy targetId data',
        call: 'record',
        records: {
          skill: 'frame time event sourceId data',
          targeted: 'frame time event sourceId targetId data',
          produced: 'frame time event sourceId producedBy data',
          targetedProduced: 'frame time event sourceId producedBy targetId data',
          interval: 'skillId startFrame',
          castInterval: 'skillId castId startFrame',
          instance: 'skillId castId',
          definition: 'skillId',
        },
        classes: {
          SkillRuntime: {
            slots:
              'runtimeState #execution #dependencies #program #timeline #cooldown #advancesCooldown #pendingTransition #hostIdentity',
            methods:
              '#applyCost canInterrupt transitionSkillId record #captureAttachedBuffs #finishAttachedBuffs #skillEventPayload #emitSkillEnd',
          },
        },
        functions: 'createRuntimeTargetContextState',
      }),
      ports.emit('abilities', {
        read: `advanceCooldown skillId state startedInCurrentFrame cooldown ready buffRuntime actionRuntime
          pendingByCastId resolveActualFrame onSkillOperableBoundaryReached onCurrentSkillChanged
          actualStartFrame durationFrames accumulatedFrames
          selfScaledDeltaSeconds skillCooldownDeltaSeconds globalScaledDeltaSeconds
          operator runtime skills cooldowns program skillType runtimeState timer skillSlotGroups playerActionRoutes playerActionModes operatorId onCooldownReady`,
        write: 'accumulatedFrames',
        records: { boundary: 'castId durationFrames reachedAtFrame' },
        call: 'advance advanceFrame getAttributeValue',
        keys: `casting comboSkill ComboSkillCooldownRecoveryScalar buffRuntime skills skillDefinitions skillTickPlan
          skillId skillSlotGroups playerActionRoutes playerActionModes actionRuntime castId durationFrames reachedAtFrame`,
        classes: {
          AbilitySystemRuntime: {
            construct: true,
            slots:
              'runtimeState skillSlots #bindings #resolveTickDeltas #skillTickPlan #instancesByKey',
            methods:
              '#advancePlungingAttack #commitComboOffsetTargetAtRecordFrame #advanceComboOffset #flushPostSkillCastRequest #publishRuntimeOperableBoundary',
          },
        },
        functions: 'abilitySkillKey createSkillOperableBoundaryState',
      }),
    ].join('\n');
  }
}
