import { encodeBattle } from './codec.mjs';
import { compileReactions } from './infliction.mjs';
import { commands } from './commands.mjs';
import { ABI, tag, values } from './schema.mjs';
import {
  prepareRuntime,
  DAMAGE_RESISTANCE_ATTRIBUTES,
  resolveCombatSkillCooldownConfiguration,
  resolveCatalogProgram,
  POISE_BREAK_BUFF_ID,
  FINISHER_ELIGIBILITY_BUFF_ID,
  nativeSkillInterruptPriority,
  fallbackNativeSkillType,
  createOperatorAttackAttributes,
  equipmentEventActionId,
  OPERATOR_ATTRIBUTES,
  ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE,
  summarizeModifierCondition,
  ABILITY_EVENT_ACTION_CONTEXT_BINDINGS,
} from '../compiled/reference.mjs';

import { Unsupported, requireRule } from './errors.mjs';
import { literal, expr, pascal, elements, elemental } from './operands.mjs';
export { Unsupported };
const isFiniteNumber = Number.isFinite;

function initialSeed(n) {
  for (const ch of 'critical:global') n = Math.imul(n ^ ch.charCodeAt(0), 0x01000193) >>> 0;
  return n;
}

// 编号在程序内唯一，0 留给缺省值。动态实体、Buff 和施放另有各自的运行时身份。
export class Builder {
  constructor(compiled) {
    this.compiled = compiled;
    this.enemy = compiled.enemyPrograms.values().next().value;
    this.code = [];
    this.skills = [];
    this.summons = [];
    this.effects = [];
    this.hits = [];
    this.curves = [];
    this.meta = {
      actorIds: compiled.operators.map(o => o.operatorId),
      enemy: this.enemy?.id,
      strings: [null],
      origins: [null],
      instructions: [null],
      skills: [null],
      summons: [null],
      buffs: [null],
      curves: [null],
      hits: [null],
      errors: [null],
      actors: [null],
      casts: [null],
    };
    this.keys = new Map();
    this.errors = new Map();
    this.byId = new Map();
    this.attributes = new Set();
    this.combos = [];
    this.skillCache = new Map();
    this.entityCache = new Map();
    this.buffCache = new Map();
    this.inflictions = new Map();
  }
  key(text) {
    if (typeof text !== 'string') throw Error('Missing identifier ' + text);
    let i = this.keys.get(text);
    if (!i) {
      i = this.meta.strings.push(text) - 1;
      this.keys.set(text, i);
    }
    return i;
  }
  gameplayTags(items = []) {
    const tags = new Set();
    for (const item of items) {
      const path = item.split('/');
      while (path.length) {
        tags.add(this.key(path.join('/')));
        path.pop();
      }
    }
    return [...tags];
  }
  failure(why) {
    if (!this.errors.has(why)) this.errors.set(why, this.meta.errors.push(why) - 1);
    return this.errors.get(why);
  }
  origin(kind, key, action) {
    return this.meta.origins.push({ kind, key, action }) - 1;
  }
  value(node, fallback = 0) {
    const x = expr(node);
    if (isFiniteNumber(x)) return literal(x);
    if (x?.kind === 'constant') return literal(x.value);
    if (x?.kind === 'blackboard' || x?.blackboardKey !== undefined)
      return {
        kind: 'Variable',
        key: this.key(x.key ?? x.blackboardKey),
        fallback: x.fallback ?? fallback,
        negate: !!x.negate,
      };
    throw new Unsupported('numeric operand ' + (x?.kind ?? JSON.stringify(x)));
  }
  assignments(values = {}) {
    return Object.entries(values)
      .filter(([, v]) => typeof v !== 'string')
      .map(([k, v]) => ({
        key: this.key(k),
        value: this.value(v),
      }));
  }
  binding(name) {
    const binding = ABILITY_EVENT_ACTION_CONTEXT_BINDINGS[name];
    return {
      input_source: binding?.inputTarget === 'eventSource',
      trigger: !binding?.triggerTarget ? 0 : binding.triggerTarget === 'eventSource' ? 1 : 2,
    };
  }
  hook(handler, scope, origin, board) {
    const name = handler.event ?? handler.abilityEvent;
    return {
      ...this.binding(name),
      event: tag('Signal', name),
      priority: handler.priority ?? 0,
      origin,
      pc: this.sequence(handler.sequence, scope),
      board,
    };
  }
  passive(def, scope, initializers, hooks) {
    const origin = this.origin('passive', def.key, 'passive:' + def.key);
    const board = this.assignments(def.initialBlackboard);
    initializers.push({
      origin,
      passive: true,
      enable: this.sequence(def.enableSequence, scope),
      entry: 0,
      board,
    });
    for (const h of def.abilityEventResponses ?? []) hooks.push(this.hook(h, scope, origin, board));
  }
  effect(id, scope, strings = {}) {
    const cache = JSON.stringify([scope.who, id, strings]);
    if (this.buffCache.has(cache)) return this.buffCache.get(cache);
    const actor = this.compiled.operators[scope.who - 1];
    const roleDef = elements.find(b => b.id === id);
    const catalog = roleDef?.role.kind === 'compoundStatus';
    const def = catalog
      ? resolveCatalogProgram(roleDef, 'kernel')
      : roleDef?.role.kind === 'elementalAttachment'
        ? roleDef
        : actor.buffDefinitions[id];
    requireRule(def, 'missing definition ' + id);
    const idx = this.effects.push(null);
    this.buffCache.set(cache, idx);
    const {
      presentation,
      childPresentations,
      maxStackCount,
      stackingType,
      attributeModifiers,
      damageModifiers,
    } = def;
    this.meta.buffs.push({
      id,
      role: roleDef?.role.kind,
      def: {
        id,
        presentation,
        childPresentations,
        maxStackCount,
        stackingType,
        attributeModifiers,
        damageModifiers: damageModifiers?.map(({ processors, enabledSide }) => ({
          processors,
          enabledSide,
        })),
      },
    });
    const inner = {
      who: scope.who,
      buff: id,
      snapshots: [],
      strings: { ...def.blackboard, ...strings },
      burst: roleDef?.role.kind === 'elementalBurst' ? roleDef.role.element : null,
    };
    const lifecycle = def.lifecycleSequences ?? {};
    const programs = name => {
      if (catalog && roleDef.actions?.[name]) {
        const calls = roleDef.actions[name].filter(
          a => !['visualOnly', 'simulationNoEffect'].includes(a.kind),
        );
        return calls.map(action => {
          const op = commands(
            this,
            { kind: action.kind, parameters: action },
            null,
            inner,
            {},
            id,
            name,
          );
          this.meta.instructions.push({ name: action.kind });
          return this.code.push({ op, next: 0 });
        });
      }
      return (lifecycle[name] ?? []).map(seq => this.sequence(seq, { ...inner, phase: name }));
    };
    const effect = {
      snapshots: inner.snapshots,
      timeline: [],
      replacements: [],
      id: this.key(id),
      group: this.key(def.stackingKey ?? id),
      shields: [],
      ignite: [],
      stack: { kind: pascal(def.stackingType) },
      max: this.value(def.maxStackCount ?? 0),
      priority: this.value(def.priority ?? 0),
      duration: this.value(def.durationSeconds ?? -1),
      interval: this.value(def.triggerIntervalSeconds ?? -1),
      wait: !!def.waitFirstTriggerInterval,
      count: this.value(def.maxTriggerCount ?? 0),
      initial: this.assignments(def.blackboard),
      modifiers: [],
      damage: [],
      tags: this.gameplayTags(def.applyTags),
      start: [],
      enable: [],
      enhanced: [],
      after: [],
      trigger: [],
      finish: [],
      hooks: [],
      attachment: roleDef?.role.kind === 'elementalAttachment' ? this.key(roleDef.role.element) : 0,
    };
    this.effects[idx - 1] = effect;
    try {
      requireRule(
        !def.healModifiers?.length && !def.poiseModifiers?.length,
        'non-damage modifiers ' + id,
      );
      effect.timeline = this.timeline(def.scheduledSequences ?? [], inner);
      for (const slot of def.skillSlotReplacements ?? []) {
        requireRule(slot.revertedSkillKey, 'missing replacement revert');
        effect.replacements.push({
          inherit: !!slot.inheritOriginSkillCooldownProgress,
          slot: this.key(slot.skillSlotKey),
          target: this.key(slot.targetSkillKey),
          revert: this.key(slot.revertedSkillKey),
        });
      }
      for (const shield of def.shields ?? []) {
        requireRule(
          !shield.infinityValue && shield.absorbCount === -1 && !shield.damageAbsorptions.length,
          'special shield',
        );
        effect.shields.push(this.value(shield.value));
      }
      const damageInfo = [];
      this.meta.buffs[idx].damageInfo = damageInfo;
      for (const mod of def.damageModifiers ?? []) {
        const condition = mod.condition;
        const pc = this.sequence(condition, inner);
        const check = condition?.entry ? condition.graph.nodes.get(condition.entry) : null;
        const next = check?.next ? condition.graph.nodes.get(check.next) : null;
        const cmp =
          next?.action.kind === 'checkCondition' && !next.next
            ? expr(next.action.parameters.condition)
            : null;
        const guard =
          check?.action.kind === 'checkCondition' &&
          cmp?.kind === 'actionValueCompare' &&
          expr(cmp.left)?.kind === 'blackboard' &&
          expr(cmp.right)?.kind === 'constant';
        const leaf =
          check?.action.kind === 'checkCondition' ||
          (check?.action.kind === 'conditional' &&
            !check.action.whenFalse &&
            !check.action.parameters.alwaysNext &&
            check.action.whenTrue.$sequence === null);
        const gate =
          leaf && (!check.next || guard) ? expr(check.action.parameters.condition) : null;
        damageInfo.push(
          condition
            ? {
                summary: summarizeModifierCondition(condition),
                damageTypes: gate?.kind === 'eventDamageTypeIn' ? gate.damageTypes : undefined,
              }
            : undefined,
        );
        effect.damage.push({
          gate: guard && gate?.kind === 'eventDamageTypeIn' ? this.code[pc - 1].next : 0,
          side: tag('Side', mod.enabledSide),
          condition: pc,
          processors: mod.processors.map(proc => {
            requireRule(proc.kind === 'damageScale', 'damage processor ' + proc.kind);
            return {
              side: tag('Side', proc.side),
              zone: tag('Zone', proc.zone),
              addition: this.value(proc.addition),
            };
          }),
        });
      }
      for (const k of Object.keys(lifecycle))
        requireRule(
          ['start', 'duringEnable', 'trigger', 'finish', 'afterEnhance', 'enhanceChanged'].includes(
            k,
          ),
          'lifecycle ' + k,
        );
      for (const mod of def.attributeModifiers ?? []) {
        requireRule(
          (mod.slot === 'baseAddition' &&
            (/Increase$/.test(mod.attribute) ||
              [
                'UltimateSpGainScalar',
                'PhysicalAndSpellInflictionEnhance',
                'criticalRate',
                'shelterDamageMultiplier',
              ].includes(mod.attribute) ||
              Object.values(DAMAGE_RESISTANCE_ATTRIBUTES).some(
                v => v.resistance === mod.attribute,
              ))) ||
            (mod.attribute === 'SlowActionSpeedScalar' && mod.slot === 'addition') ||
            (mod.attribute === 'weaknessDamageMultiplier' && mod.slot === 'finalMultiplier') ||
            (OPERATOR_ATTRIBUTES.includes(mod.attribute) &&
              ['baseMultiplier', 'baseAddition', 'addition'].includes(mod.slot)) ||
            (Object.values(ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE).includes(mod.attribute) &&
              ['baseAddition', 'addition'].includes(mod.slot)) ||
            (mod.attribute === 'Atk' &&
              ['baseMultiplier', 'baseAddition', 'baseFinalAddition', 'addition'].includes(
                mod.slot,
              )),
          'modifier ' + mod.attribute + ' ' + mod.slot,
        );
        effect.modifiers.push({
          attribute: this.key(mod.attribute),
          slot: { kind: pascal(mod.slot) },
          value: this.value(mod.value),
        });
      }
      effect.ignite = (def.igniteEventResponses ?? []).map(r => ({
        signal: this.key(r.igniteType),
        end: !!r.finishAfterIgnited,
        entries: r.sequences.map(seq => this.sequence(seq, inner)),
      }));
      effect.start = programs('start');
      effect.enable = programs('duringEnable');
      effect.enhanced = programs('enhanceChanged');
      effect.after = programs('afterEnhance');
      effect.trigger = programs('trigger');
      effect.finish = programs('finish');
      effect.hooks = (def.abilityEventResponses ?? []).map(h => this.hook(h, inner, 0, []));
    } catch (err) {
      if (!(err instanceof Unsupported)) throw err;
      effect.start = [this.fail(err.message)];
    }
    return idx;
  }
  summon(id, scope) {
    const cache = scope.who + ':' + id;
    if (this.entityCache.has(cache)) return this.entityCache.get(cache);
    const def = this.compiled.operators[scope.who - 1].abilityEntityDefinitions[id];
    requireRule(def, 'unknown summon ' + id);
    const idx = this.summons.push(null);
    this.entityCache.set(cache, idx);
    this.meta.summons.push({ id, def });
    const inner = { who: scope.who, entity: id },
      initializers = [],
      hooks = [];
    for (const ps of def.passiveSkills ?? []) this.passive(ps, inner, initializers, hooks);
    requireRule(
      def.lifetime.kind === 'limited' || def.lifetime.kind === 'infinite',
      'summon lifetime',
    );
    this.summons[idx - 1] = {
      id: this.key(id),
      release: def.deathReleaseDelaySeconds ?? 0,
      ttl: this.value(def.lifetime.durationSeconds ?? -1),
      max: this.value(def.maxStackingCount ?? -1),
      board: this.assignments(def.blackboard),
      tags: this.gameplayTags(def.bornTags),
      initializers,
      hooks,
    };
    return idx;
  }
  fail(why) {
    const id = this.code.push({ next: 0, op: { kind: 'Fail', error: this.failure(why) } });
    this.meta.instructions.push({ name: 'unsupported' });
    return id;
  }
  sequence(seq, scope) {
    if (!seq?.entry) return 0;
    const map = new Map();
    const active = new Set();
    const visit = (entry, site = seq.callSite) => {
      if (entry == null) return 0;
      if (active.has(entry)) throw new Unsupported('recursive action graph');
      const key = JSON.stringify([site, entry]);
      if (map.has(key)) return map.get(key);
      active.add(entry);
      const node = seq.graph.nodes.get(entry);
      if (!node) throw Error('No action at ' + entry);
      const { action, next } = node;
      const pc = this.code.push(null);
      map.set(key, pc);
      const meta = { name: action.kind };
      this.meta.instructions.push(meta);
      let op;
      try {
        const child = (next, port = 0, id = entry) =>
          visit(next, site + '/' + encodeURIComponent(id) + ':' + port);
        op = commands(this, action, child, scope, meta, site, entry);
      } catch (error) {
        if (!(error instanceof Unsupported)) throw error;
        // 未进入的条件分支允许编译；实际走到未支持的操作时整场拒绝。
        op = {
          kind: 'Fail',
          error: this.failure(seq.callSite + ' / ' + action.kind + ': ' + error.message),
        };
      }
      this.code[pc - 1] = { op, next: visit(next, site) };
      active.delete(entry);
      return pc;
    };
    return visit(seq.entry);
  }
  skill(def, who, root = null) {
    requireRule(def, 'missing skill program');
    // 同名子技能可挂在不同的发射节点上。匿名命中标识包含调用点，不能按技能 ID 合并。
    const cache = JSON.stringify([
      who,
      def.skillId,
      def.skillLevel,
      def.initialBlackboard,
      root?.skillId,
      def.costs,
      def.statModifiers,
      def.timelineActions.map(a => a.sequence.callSite),
    ]);
    if (this.skillCache.has(cache)) return this.skillCache.get(cache);
    const costs = def.costs ?? [];
    requireRule(!root || !def.castResource?.cost?.value, 'nonzero auxiliary cost');
    requireRule(
      costs.every(c => ['sp', 'ultimateEnergy'].includes(c.resource)) && costs.length <= 1,
      'skill cost',
    );
    const category = root ? 'auxiliary' : def.skillType;
    requireRule(
      [
        'auxiliary',
        'basicAttack',
        'battleSkill',
        'comboSkill',
        'ultimate',
        'finisher',
        'plungingAttack',
      ].includes(category),
      'skill type ' + category,
    );
    const id = this.skills.push(null);
    this.skillCache.set(cache, id);
    const scope = { who, skill: id, root: root ?? def };
    this.meta.skills.push({
      id: def.skillId,
      level: def.skillLevel,
      who,
      category,
      initial: def.initialBlackboard,
    });
    const timeline = this.timeline(def.timelineActions, scope);
    this.skills[id - 1] = {
      element: def.element ? this.key(def.element) : 0,
      order: this.meta.actors[who].order.get(def.skillId) ?? 0,
      follow: def.timelineBlockFollowUpSkillId ? this.key(def.timelineBlockFollowUpSkillId) : 0,
      preserve: !!def.dontInterruptCombo,
      record: def.offsetRecordFrame ?? -1,
      attack: category === 'basicAttack' && (def.nativeSkillType ?? 'attack') === 'attack',
      enemy: def.smartTarget === 'enemy',
      default_owner: def.defaultTarget === 'owner',
      use_trigger: def.smartTarget === 'trigger',
      smart: ['input', 'enemy', 'trigger'].includes(def.smartTarget) ? this.key('smart_target') : 0,
      id: this.key(def.skillId),
      priority: root
        ? 0
        : nativeSkillInterruptPriority(
            def.nativeSkillType ?? fallbackNativeSkillType(def.skillType),
          ),
      category: tag('Category', category),
      duration: def.naturalDurationFrames,
      exclusive: def.exclusiveFrame ?? -1,
      cost_frame: def.costFrame ?? def.castResource?.costFrame ?? 0,
      sp: costs.find(a => a.resource === 'sp')?.value ?? 0,
      energy: costs.find(a => a.resource === 'ultimateEnergy')?.value ?? 0,
      board: this.assignments(def.initialBlackboard),
      timeline,
    };
    return id;
  }
  timeline(actions, scope) {
    return actions.map(a => ({
      begin: a.startFrame,
      end: a.endFrame,
      pc: this.sequence(a.sequence, scope),
    }));
  }
  actor(o, index) {
    const who = index + 1,
      scope = { who },
      initializers = [],
      hooks = [];
    const member = this.compiled.resources.squad.find(x => x.operatorId === o.operatorId);
    const attrs = createOperatorAttackAttributes(o.panel);
    attrs.define('MaxHp', o.panel.health, { minimum: 0 });
    attrs.define('Level', o.panel.level, {});
    const order = new Map(),
      catalog = [];
    for (const p of [
      ...(o.skillCooldownPrograms ?? o.definitionSkillPrograms ?? []),
      ...o.skills,
      ...(o.skillCasts ?? []).map(s => s.program),
    ]) {
      let index = order.get(p.skillId);
      if (index === undefined) {
        const native = p.nativeSkillType ?? fallbackNativeSkillType(p.skillType);
        const { periodFrames } = resolveCombatSkillCooldownConfiguration(o, p);
        index = catalog.length + 1;
        catalog.push({
          skill: this.key(p.skillId),
          order: index,
          priority: nativeSkillInterruptPriority(native),
          native: this.key(native),
          aliases: [],
          period: periodFrames ?? -1,
        });
        order.set(p.skillId, index);
      }
      if (p.executionSkillId) {
        const aliases = catalog[index - 1].aliases,
          k = this.key(p.executionSkillId);
        if (!aliases.includes(k)) aliases.push(k);
      }
    }
    this.meta.actors.push({ operator: o, attrs, order });
    for (const program of o.initializationPrograms) {
      if (!program.enableSequence?.entry && !program.sequence?.entry) continue;
      const origin = this.origin(
        'initialization',
        program.key,
        'upgrade-initialization:' + program.key,
      );
      const eq = o.equipmentContributions[program.equipmentContributionIndex];
      initializers.push({
        origin,
        passive: false,
        enable: this.sequence(program.enableSequence, scope),
        entry: this.sequence(program.sequence, scope),
        board: this.assignments(eq?.blackboard ?? program.initialBlackboard),
      });
    }
    for (const eq of o.equipmentContributions)
      for (const h of eq.eventHandlers) {
        const origin = this.origin(
          'equipment',
          h.key,
          equipmentEventActionId({ source: eq.source, handlerKey: h.key }),
        );
        hooks.push(this.hook(h, scope, origin, this.assignments(eq.blackboard)));
      }
    for (const ps of o.passivePrograms) this.passive(ps, scope, initializers, hooks);
    requireRule(!o.upgradeEventPrograms.length, 'upgrade events');
    for (const h of o.comboConditionPrograms ?? []) {
      const binding = ABILITY_EVENT_ACTION_CONTEXT_BINDINGS[h.event];
      requireRule(!h.immediately && binding, 'combo subscription ' + h.event);
      this.combos.push({
        origin: this.origin('combo', h.key, 'native-combo-condition:' + h.key),
        owner: who,
        skill: this.key(h.skillKey),
        event: tag('Signal', h.event),
        entry: this.sequence(h.sequence, scope),
        initial: this.assignments(h.initialValues ?? {}),
        capture: h.initialValues !== null,
        ...this.binding(h.event),
      });
    }
    for (const cast of o.skillCasts ?? []) this.byId.set(cast.castId, cast.program);
    const breaking = o.playerActionRoutes.basicAttack.skillKeys.find(key =>
      o.definitionSkillPrograms.some(
        p => p.skillId === key && p.nativeSkillType === 'breakingAttack',
      ),
    );
    const slots = o.skillSlotGroups
      .filter(g => values.Category[g.input])
      .map(g => ({
        category: tag('Category', g.input),
        key: this.key(g.key),
        skill: this.key(g.baseSkillKey),
      }));
    const base = o.panel.attackBase;
    const stats = OPERATOR_ATTRIBUTES.map(k => {
      const attr = ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE[k];
      return {
        deck: o.panel.attributes[k],
        id: this.key(k),
        factor: this.key(attr),
        value: attrs.get(k),
        coefficient: attrs.get(attr),
      };
    });
    const poiseBuff = id => (o.buffDefinitions[id] ? this.effect(id, scope) : 0);
    return {
      vulnerable: poiseBuff(POISE_BREAK_BUFF_ID),
      finisher: poiseBuff(FINISHER_ELIGIBILITY_BUFF_ID),
      poise_factor: 1 + o.panel.staggerDamagePercent,
      attack_key: this.key('Atk'),
      base: base?.rawValue ?? o.panel.attackBeforeAttributeScalar,
      percent: base?.baseMultiplier ?? 0,
      flat: base?.baseFinalAddition ?? 0,
      stats,
      physical: attrs.get('PhysicalInflictionDamageScalar'),
      chance: o.panel.criticalRate,
      critical: o.panel.criticalDamage,
      arts: attrs.get('PhysicalAndSpellInflictionEnhance'),
      ignite: attrs.get('IgniteDamageScalar'),
      role: o.operatorRole ? this.key(o.operatorRole) : 0,
      weapon: o.weaponType ? this.key(o.weaponType) : 0,
      energy: member.ultimateEnergy,
      max_energy: member.maxUltimateEnergy,
      efficiency: member.ultimateEnergyGainMultiplier,
      basic: this.key(o.playerActionRoutes.basicAttack.defaultSkillKey),
      chain: (o.playerActionRoutes.basicAttack.normalAttackSkillKeys ?? []).map(k => this.key(k)),
      breaking: breaking ? this.key(breaking) : 0,
      slots,
      catalog,
      board: this.assignments(o.initialEntityBlackboard),
      initializers,
      hooks,
    };
  }
  control() {
    const c = this.compiled;
    const query = name => {
      const q = c.skillAvailabilityTags?.getQuery(name);
      return {
        mode: { kind: pascal(q?.queryType ?? 'hasAny') },
        tags: (q?.tags ?? []).map(t => this.key(t)),
      };
    };
    // 同帧手动切人使用最后一次标记。0 表示清空主控。
    const scheduled = new Map();
    for (const { frame, operatorId } of c.operatorControl.scheduledSwitches) {
      const actor = operatorId === null ? 0 : this.meta.actorIds.indexOf(operatorId) + 1;
      requireRule(operatorId === null || actor !== 0, 'unknown control target');
      if (frame >= c.initialFrame) scheduled.set(frame, actor);
    }
    const switches = [...scheduled]
      .sort((a, b) => a[0] - b[0])
      .map(([frame, actor]) => ({ frame, actor }));
    return {
      switches,
      enter: query('CantSwitchToCenter'),
      leave: query('CantMainCharSwitched'),
      keep: query('DontInterruptSkillBySwitchIn'),
    };
  }
  build(scenario, end) {
    const c = this.compiled,
      r = c.resources,
      e = this.enemy;
    requireRule(c.operators.length <= 4 && c.enemyPrograms.size === 1, 'team or targets');
    requireRule(!c.dodgeInputs.length, 'dash input');
    requireRule(
      !c.externalEvents.length && !c.consumableUses.length,
      'external event or consumable',
    );
    requireRule(
      scenario.markers.every(m => m.kind === 'cycleBoundary' || m.kind === 'controlSwitch'),
      'other battle marker',
    );
    requireRule(
      !scenario.mechanics.selections.length && !Object.keys(scenario.globalConfig).length,
      'scenario special rules',
    );
    requireRule(
      e.lifecycle.spawnFrame === c.initialFrame &&
        e.lifecycle.deathFrame === null &&
        !e.lifecycle.presenceChanges.length,
      'enemy lifecycle',
    );
    requireRule(
      Number.isInteger(end) && end <= 2147483647 && end >= c.initialFrame,
      'invalid range',
    );
    const first = this.meta.actorIds.indexOf(c.operatorControl.initialOperatorId) + 1;
    requireRule(first || c.operatorControl.initialOperatorId === null, 'initial control');
    const control = this.control();
    const actors = c.operators.map((o, i) => this.actor(o, i));
    const inputs = c.inputs.map((press, i) => {
      const actor = this.meta.actorIds.indexOf(press.operatorId) + 1,
        skill = this.byId.get(press.castId);
      requireRule(
        actor && skill && skill.operatorId === press.operatorId && skill.skillId === press.skillId,
        'input identity',
      );
      requireRule(
        !press.seed &&
          Number.isInteger(press.frame) &&
          press.frame >= c.initialFrame &&
          (!i || press.frame >= c.inputs[i - 1].frame),
        'input ordering or seeding',
      );
      const id = this.skill(skill, actor);
      this.meta.casts.push({ actor, skill: id, id: press.castId, frame: press.frame });
      const automatic =
        c.operatorControl.automaticSwitches &&
        (press.action === 'basicAttack' ||
          ['finisher', 'plungingAttack'].includes(skill.skillType));
      return {
        automatic,
        by_skill: !!skill.switchToCenterBeforeCast,
        origin: this.origin('cast', press.castId, press.castId),
        frame: press.frame,
        actor,
        skill: id,
      };
    });
    const reactions = compileReactions(this);
    for (const [i, actor] of actors.entries()) {
      const { attrs } = this.meta.actors[i + 1];
      actor.attributes = Array.from(this.attributes)
        .filter(k => attrs.has(k))
        .map(k => ({ key: this.key(k), base: attrs.get(k), armed: attrs.getArmed(k) }));
    }
    const random = scenario.battle.random;
    const program = {
      initial: c.initialFrame,
      end,
      control,
      first,
      sampled: random?.mode === 'sampled',
      seed: initialSeed(random?.globalSeed ?? 0),
      sp: r.sp,
      max_sp: r.maxSp,
      returned: r.returnedSp,
      sp_efficiency: r.sharedSpGain.baseGainEfficiency,
      regen: r.spRecovery.valuePerSecond,
      pause: r.spRecovery.pauseDuration,
      paused: r.spRecovery.pauseRemaining,
      energy_self: r.normalSkillUltimateEnergy.selfGainPerSp,
      energy_other: r.normalSkillUltimateEnergy.otherGainPerSp,
      energy_on: r.ultimateEnergySystemUnlocked,
      armor: e.superArmor ?? 0,
      rank: this.key(e.rank),
      hp: e.health,
      poise: e.stagger.maximum,
      knots: e.stagger.knotThresholds,
      recovery: e.stagger.brokenDurationFrames * (1 / 30),
      break_origin: this.origin('environment', 'poise', 'poise-break'),
      enemy_tags: [],
      arts_key: this.key('PhysicalAndSpellInflictionEnhance'),
      energy_key: this.key('UltimateSpGainScalar'),
      offset_frames: c.dashTiming?.skillOffsetFrames ?? 0,
      combos: this.combos,
      combo_duration: c.comboSkillPendingInterval * 30,
      trigger_key: this.key('trigger'),
      count_key: this.key('count'),
      entity_keys: [...this.keys].filter(([k]) => k.startsWith('EntityBB_')).map(([, id]) => id),
      chance_key: this.key('criticalRate'),
      critical_key: this.key('criticalDamageIncrease'),
      shelter_key: this.key('shelterDamageMultiplier'),
      reactions,
      consumed_type: this.key('consumed_type'),
      consumed_layer: this.key('consumed_layer'),
      corrosion_key: this.key('def_decrease'),
      actors,
      inputs,
      skills: this.skills,
      summons: this.summons,
      effects: this.effects,
      code: this.code,
      hits: this.hits,
      curves: this.curves,
    };
    const data = encodeBattle(program);
    // 不把程序调用图和 TS 运行时闭包留在发布端。此对象可直接结构化克隆给 Worker。
    const { actors: sourceActors, summons, ...meta } = this.meta;
    meta.statOrder = OPERATOR_ATTRIBUTES.flatMap(k => [
      k,
      ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE[k],
    ]);
    meta.summons = summons.map(v => v && { id: v.id });
    const compiled = {
      initialFrame: c.initialFrame,
      resources: c.resources,
      enemyPrograms: c.enemyPrograms,
      operators: c.operators.map(({ panel }) => ({ panel })),
    };
    return { abi: ABI, data, words: data.length, meta, compiled, end, initial: c.initialFrame };
  }
}
export function prepareBattle(repository, scenario, end) {
  const { compiled } = prepareRuntime(repository, scenario, end);
  return new Builder(compiled).build(scenario, end);
}
