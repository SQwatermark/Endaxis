import {
  CombatReceiptCollector,
  createBuffReceipts,
  attributeModifierValues,
  CombatResources,
  collectScenarioResult,
  projectSkillDiagnostics,
} from '../compiled/reference.mjs';
import { events } from './session.mjs';
import { enums } from './schema.mjs';
import { damageReceipt } from './damage-receipt.mjs';

// 这里只展开已发生的事实。恢复切面时用同一帧的回执前缀和实例身份，绝不回放动作。
export function receiptStream(plan, prefix) {
  const meta = plan.meta,
    N = meta.actorIds.length;
  const collector = new CombatReceiptCollector(prefix?.history),
    buffs = new Map(prefix?.buffs);
  const host = n => (n > N ? 'ability-entity:' + (n - N) : n ? meta.actorIds[n - 1] : meta.enemy);
  const entity = n => ({ kind: 'abilityEntity', instanceId: n - N });
  const runtimeSource = n => (n > N ? entity(n) : { kind: 'operator', operatorId: host(n) });
  const root = n => meta.skills[meta.casts[n].skill];
  const info = n => (n ? { originCastId: meta.casts[n].id } : undefined);
  const producer = (n, cast, actor, actionId) =>
    n < 0
      ? entity(-n)
      : n > 0
        ? { kind: 'buff', ...buffs.get(n).reference }
        : {
            kind: 'action',
            ownerId: host(actor ?? meta.casts[cast].actor),
            actionId: actionId ?? meta.casts[cast].id,
          };
  const view = { meta, host, root, producer, buffs, collector };
  let frame = 0,
    time = 0;
  const add = entry => collector.record({ frame, time, ...entry }, 'take');
  const castKeys = cast => ({ skillId: root(cast).id, castId: meta.casts[cast].id });
  const command = (event, who, cast, skill, fields) =>
    add({
      event,
      sourceId: host(who),
      data: {
        skillId: meta.skills[skill].id,
        ...(who <= N && cast ? { castId: meta.casts[cast].id } : {}),
        ...fields,
      },
    });
  const input = (event, n, fields) =>
    command(event, meta.casts[n].actor, n, meta.casts[n].skill, fields);
  const hook = createBuffReceipts(add);
  function append(trace) {
    const calculations = [],
      pendingHits = [];
    let changes = [],
      mods = [],
      damageEffects = [],
      panel = null;
    for (const [name, f, r] of events(trace)) {
      frame = f;
      time = f / 30;
      const [a, b, c, d, k, g, h, i] = r;
      switch (name) {
        case 'PassiveUi':
          add({
            event: 'CharacterPassiveUiValueChanged',
            sourceId: host(a),
            targetId: host(b),
            data: { value: c },
          });
          break;
        case 'SpawnEnemy':
          add({
            event: 'EnemyLifecycleChanged',
            targetId: meta.enemy,
            data: { transition: 'spawn', previous: 'unspawned', current: 'present' },
          });
          break;
        case 'Initializer': {
          const { kind, key } = meta.origins[b],
            passive = kind === 'passive';
          add({
            event: passive ? 'PassiveSkillEnabled' : 'OperatorUpgradeInitialized',
            sourceId: host(a),
            data: passive
              ? { passiveKey: key, ...(c ? { abilityEntityId: meta.summons[c].id } : {}) }
              : { key },
          });
          break;
        }
        case 'ControlBlocked':
          add({
            event: 'ControlInputBlockedByPresentation',
            sourceId: host(a),
            data: { switchKind: 'manual' },
          });
          break;
        case 'ControlTag':
          add({
            event: 'ControlSwitchBlockedByTag',
            sourceId: host(a),
            targetId: host(b),
            data: {
              blocker: a === b ? 'CantSwitchToCenter' : 'CantMainCharSwitched',
              switchKind: !c ? 'manual' : d ? 'skill' : 'automatic',
              ...(c ? castKeys(c) : {}),
            },
          });
          break;
        case 'Control':
          add({
            event: b ? 'SkillControlSwitched' : 'AutomaticControlSwitched',
            sourceId: host(meta.casts[a].actor),
            data: { castId: meta.casts[a].id },
          });
          break;
        case 'Sp': {
          const data = {
            recipient: 'team',
            baseValue: k,
            requestedValue: k,
            actualValue: h - g,
            previousValue: g,
            currentValue: h,
            ...(d ? { gainKind: 'gain' } : {}),
          };
          if (!a && !i) add({ event: 'SpChanged', data: { ...data, source: 'autoRecovery' } });
          else if (d)
            add({
              event: 'SpChanged',
              sourceId: host(b),
              producedBy: producer(c, a, b, a ? undefined : meta.origins[r[10]]?.action),
              data: {
                ...(a ? { skillId: root(a).id } : {}),
                ...data,
                requestedValue: r[9],
                gainKind: meta.strings[r[8]],
                spGainSource: meta.strings[i],
              },
            });
          else input('SpChanged', a, data);
          break;
        }
        case 'Energy': {
          const data = {
            recipient: 'operator',
            baseValue: k,
            requestedValue: g,
            applied: !!r[8],
            actualValue: i - h,
            previousValue: h,
            currentValue: i,
          };
          add({
            event: 'UltimateEnergyChanged',
            sourceId: host(b),
            targetId: host(c),
            ...(r[9] ? {} : { producedBy: producer(d, a) }),
            data: { ...(r[9] ? castKeys(a) : { skillId: root(a).id }), ...data },
          });
          break;
        }
        case 'ComboMissing':
          input('ComboWindowUnavailableAtStart', a, {
            reason: b ? 'releaseOrderMismatch' : 'windowMissing',
            expectedOperatorId: b ? host(b) : null,
            expectedSkillId: c ? meta.strings[c] : null,
          });
          break;
        case 'ComboOpened':
        case 'ComboExpired':
        case 'ComboConsumed':
          add({
            event: name.replace('Combo', 'ComboWindow'),
            sourceId: host(a),
            data: {
              windowSequence: b,
              nextSkillKey: meta.strings[c],
              ...(name === 'ComboOpened' ? { blackboardValueCount: 0, remainingFrames: d } : {}),
            },
          });
          break;
        case 'CooldownSet':
          add({
            event: 'SkillCooldownAdjusted',
            sourceId: host(a),
            data: {
              skillId: meta.strings[b],
              operation: c ? 'reduce' : 'set',
              basis: d ? 'baseDurationRatio' : 'absoluteFrames',
              value: k,
              remainingFrames: g,
              ready: !!h,
            },
          });
          break;
        case 'Instant': {
          const buff = k > 0 ? buffs.get(k) : undefined;
          mods.push({
            kind: 'attribute',
            sourceId: host(a),
            ...(buff
              ? { buffId: buff.definition.id, buff: buff.reference, sourceActionId: undefined }
              : { sourceActionId: meta.casts[b].id }),
            side: 'attacker',
            attribute: meta.strings[c],
            slot: g ? 'finalMultiplier' : 'baseAddition',
            value: d,
          });
          break;
        }
        case 'Ready':
          add({
            event: 'SkillCooldownReady',
            sourceId: host(a),
            data: { skillId: meta.strings[b] },
          });
          break;
        case 'Cooldown':
          input(c ? 'SkillCooldownReserved' : 'SkillCooldownUnavailableAtStart', a, {
            remainingFrames: b,
          });
          break;
        case 'Presentation':
          add({
            event: 'UltimatePresentationChanged',
            sourceId: host(a),
            data: {
              sourceActionId: root(b).id,
              active: !!c,
              showUi: !c,
              sourceCastId: meta.casts[b].id,
            },
          });
          break;
        case 'Start':
        case 'End':
          command(name === 'Start' ? 'SkillStarted' : 'SkillEnded', a, b, c);
          break;
        case 'Input':
          input('SkillInputProcessed', a, { accepted: true, scheduledActualFrame: frame });
          break;
        case 'SlotChanged':
          add({
            event: 'SkillSlotChanged',
            sourceId: host(a),
            data: {
              skillSlotKey: meta.strings[b],
              targetSkillKey: meta.strings[c],
              previousSkillKey: meta.strings[d],
              inheritOriginSkillCooldownProgress: !!k,
              ...(g >= 0 ? { inheritedCooldownProgress: g } : {}),
            },
          });
          break;
        case 'Mismatch':
          input('SkillInputResolvedToDifferentSkill', a, { actualSkillId: meta.strings[b] });
          break;
        case 'BlockedPresentation':
          input('SkillInputBlockedByPresentation', a, {});
          break;
        case 'Blocked':
          input('SkillInputCannotInterruptCurrentSkill', a, {
            assessedSkillId: meta.strings[d],
            currentCastId: meta.casts[b].id,
            currentSkillId: root(b).id,
            currentSkillTimelineFrame: c,
          });
          break;
        case 'Boundary':
          add({
            event: 'SkillOperableBoundaryReached',
            sourceId: host(meta.casts[a].actor),
            data: { castId: meta.casts[a].id, durationFrames: b },
          });
          break;
        case 'Interrupt':
          command(
            'SkillInterrupted',
            a,
            b,
            c,
            d
              ? { reason: 'castNextSkill', nextCastId: meta.casts[d].id }
              : { reason: k ? 'enterFreeState' : 'default' },
          );
          break;
        case 'Jumped':
          command('SkillTimelineJumped', a, b, c, { destinationFrame: d });
          break;
        case 'Opened':
        case 'Closed':
          command(name === 'Opened' ? 'TimelineActionStarted' : 'TimelineActionEnded', a, b, c, {
            startFrame: d,
          });
          break;
        case 'Cost':
          command('SkillCostApplied', a, b, c, {
            nonReturnedSpCost: d,
            ...(a > N ? {} : { remainingSp: k, remainingUltimateEnergy: g }),
          });
          break;
        case 'CostMissing':
          input(b ? 'SkillCostUnavailableAtPayment' : 'SkillCostUnavailableAtStart', a, {
            ...(c ? { spNeed: c, spCurrent: d } : {}),
            ...(k ? { ultimateEnergyNeed: k, ultimateEnergyCurrent: g } : {}),
          });
          break;
        case 'Step':
          command('CombatStepReached', a, b, c, { kind: meta.instructions[d].name });
          break;
        case 'Test':
          command('CombatConditionEvaluated', a, b, c, {
            kind: meta.instructions[d].checks?.[g] ?? meta.instructions[d].check,
            passed: !!k,
          });
          break;
        case 'Launch': {
          const who = meta.casts[a].actor;
          add({
            event: 'ProjectileLaunched',
            sourceId: host(who),
            subject: entity(b),
            producedBy: producer(d, a),
            runtimeSource: runtimeSource(who),
            data: { projectileId: meta.instructions[c].projectile, castId: meta.casts[a].id },
          });
          break;
        }
        case 'Spawn':
          add({
            event: 'AbilityEntitySpawned',
            subject: entity(a),
            producedBy: producer(d, c),
            runtimeSource: runtimeSource(b),
            sourceId: host(b),
            targetId: host(a),
            data: {
              abilityEntityId: meta.summons[k].id,
              castId: meta.casts[c].id,
              ...(g ? { childSkillId: meta.skills[g].id } : {}),
              remainingDurationSeconds: h,
            },
          });
          break;
        case 'Child':
          add({
            event: 'AbilityEntityChildSkillRequested',
            sourceId: host(b),
            targetId: host(a),
            data: { abilityEntityId: meta.summons[c].id, childSkillId: meta.skills[d].id },
          });
          break;
        case 'Dispose':
          add({
            event: 'AbilityEntityFinished',
            sourceId: host(b),
            targetId: host(a),
            data: { abilityEntityId: meta.summons[c].id, reason: enums.Reason[d - 1] },
          });
          break;
        case 'GlobalBuff':
          add({
            event: 'GlobalBuffCreated',
            subject: { kind: 'globalBuff', instanceId: a },
            producedBy: producer(k, d, c, meta.origins[g].action),
            sourceId: host(c),
            data: { buffId: meta.strings[b], sourceActionId: meta.origins[g].action },
          });
          break;
        case 'Buff': {
          const { role, damageInfo, def: definition } = meta.buffs[d],
            ownerId = host(b),
            sourceId = host(k);
          const sourceActionId =
            meta.strings[r[8]] === 'knockDown'
              ? sourceId
              : h
                ? (k > N ? sourceId + ':' : '') + meta.origins[h].action
                : role === 'elementalAttachment' || role === 'compoundStatus'
                  ? definition.id
                  : role === 'elementalBurst'
                    ? root(g).id
                    : meta.casts[g]?.id;
          const buff = {
            environment: meta.origins[h]?.kind === 'environment',
            role,
            damageInfo,
            definition,
            sourceId,
            sourceActionId,
            instanceId: c,
            reference: { ownerId, instanceId: c },
            owner: { ownerId },
            skillCastInfo: info(g),
            entity: b > N,
          };
          buffs.set(a, buff);
          hook.hooks.onBuffCreated(
            buff,
            buff.environment
              ? undefined
              : r[9]
                ? { kind: 'globalBuff', instanceId: r[9] }
                : producer(i, g, k, h ? sourceActionId : undefined),
          );
          break;
        }
        case 'Enable': {
          const buff = buffs.get(a);
          if (!buff.entity) hook.hooks.onBuffEnabledChanged({ ...buff, isEnabled: !!b });
          break;
        }
        case 'Changed': {
          const buff = buffs.get(a);
          const attributeModifiers = changes.flatMap(m => Array(b).fill(m));
          const instance = {
            ...buff,
            attributeModifiers,
            damageModifiers: damageEffects,
            enhanceCount: b,
            runtimeState: { ...buff.runtimeState },
          };
          hook.hooks.onBuffAttributeModifiersRefreshed(
            instance,
            buff.attributeModifiers ?? attributeModifiers,
          );
          buffs.set(a, instance);
          changes = [];
          damageEffects = [];
          break;
        }
        case 'Consumed': {
          const buff = buffs.get(a);
          add({
            event: 'BuffConsumed',
            sourceId: host(b),
            targetId: buff.owner.ownerId,
            data: {
              buffId: buff.definition.id,
              instanceId: buff.instanceId,
              layers: d,
              ...(c ? { castId: meta.casts[c].id } : {}),
            },
          });
          break;
        }
        case 'PriorEffect': {
          const buff = buffs.get(a),
            mod = buff.definition.attributeModifiers[b];
          const previous = (buff.attributeModifiers ??= []);
          previous.push({ attribute: mod.attribute, values: attributeModifierValues(mod.slot, c) });
          break;
        }
        case 'Effect': {
          const mod = buffs.get(a).definition.attributeModifiers[b];
          changes.push({ attribute: mod.attribute, values: attributeModifierValues(mod.slot, c) });
          break;
        }
        case 'DamageEffect': {
          const buff = buffs.get(a),
            m = buff.definition.damageModifiers[b];
          if (!c)
            damageEffects.push({
              condition: k ? buff.damageInfo[b] : { ...buff.damageInfo[b], damageTypes: [] },
              runtimeState: { definition: { ...m, processors: [] } },
            });
          damageEffects[b].runtimeState.definition.processors.push({
            ...m.processors[c],
            addition: d,
          });
          break;
        }
        case 'Apply': {
          const buff = buffs.get(a);
          const count = r[11];
          const instance = {
            ...buff,
            blackboard: { getNumber: key => (key === 'count' ? count : undefined) },
            remainingDuration: d ? 1 : null,
            enhanceCount: b,
            isEnabled: !!c,
            attributeModifiers: changes.flatMap(m => Array(b).fill(m)),
            damageModifiers: damageEffects,
            runtimeState: { ...buff.runtimeState },
          };
          buffs.set(a, instance);
          hook.applied(
            {
              sourceId: host(k),
              physicalInflictionType: r[8] ? meta.strings[r[8]] : undefined,
              skillCastInfo: info(g),
              iconDurationSourceTargetId: i ? host(i) : undefined,
              producedBy:
                buff.environment ||
                buff.role === 'elementalAttachment' ||
                buff.role === 'compoundStatus'
                  ? undefined
                  : r[9]
                    ? { kind: 'globalBuff', instanceId: r[9] }
                    : producer(h, g, k, r[10] ? meta.origins[r[10]].action : undefined),
            },
            instance,
          );
          changes = [];
          damageEffects = [];
          break;
        }
        case 'Attempt':
          hook.enhanceAttempted({ ...buffs.get(a), enhanceCount: b }, c, info(d));
          break;
        case 'Layer':
          hook.hooks.onBuffStackChanged(
            { ...buffs.get(a), enhanceCount: b },
            g ?? b - 1,
            g ? undefined : host(c),
            info(d),
            g ? undefined : producer(k, d),
          );
          break;
        case 'Remove':
          hook.removed(
            { ...buffs.get(a), enhanceCount: b },
            enums.Reason[c - 1],
            d ? 'BuffReleased' : 'BuffFinished',
          );
          break;
        case 'Converted': {
          const old = buffs.get(k),
            applied = buffs.get(g);
          add({
            event: 'ElementalAttachmentConverted',
            sourceId: host(a),
            targetId: host(c),
            producedBy: producer(i, b, a),
            data: {
              consumedBuffId: old.definition.id,
              consumedInstanceId: old.instanceId,
              outputBuffId: applied.definition.id,
              outputInstanceId: applied.instanceId,
              incomingElement: meta.strings[d],
              consumedLayers: h,
              ...(b ? { castId: meta.casts[b].id } : {}),
            },
          });
          break;
        }
        case 'Inflict': {
          const compound = g !== 0 && g !== d;
          add({
            event: 'ElementalInflictionApplied',
            sourceId: host(a),
            targetId: host(c),
            data: {
              ...castKeys(b),
              requestedElement: meta.strings[d],
              isExtra: !!k,
              previousElement: meta.strings[g],
              previousLayers: h,
              currentElement: meta.strings[i],
              currentLayers: r[8],
              outcomeKind: compound ? 'compoundStatus' : g ? 'burst' : 'attachmentOnly',
              ...(compound ? { consumedElement: meta.strings[g], consumedLayers: h } : {}),
              operationKinds: compound
                ? 'consumeAttachment,createCompoundStatus'
                : g
                  ? 'triggerBurst,addAttachment'
                  : 'addAttachment',
            },
          });
          break;
        }
        case 'BuffHit': {
          const buff = buffs.get(b);
          add({
            event: 'BuffDamageApplied',
            sourceId: host(a),
            targetId: buff.owner.ownerId,
            data: {
              buffId: buff.definition.id,
              buffOwnerId: buff.owner.ownerId,
              buffInstanceId: buff.instanceId,
              sourceActionId: buff.sourceActionId,
              damageType: meta.hits[c].base.damageType,
              attackScale: d,
              value: k,
              actualDamage: g,
              remainingHealth: h,
            },
          });
          break;
        }
        case 'Clock': {
          const def = meta.curves[h];
          add({
            event:
              a === 2
                ? 'TimeDilationRejected'
                : a === 1
                  ? 'TimeDilationStarted'
                  : 'TimeDilationEnded',
            sourceId: host(d),
            ...(a === 1 || a === 2 ? { producedBy: producer(g, k) } : {}),
            ...(def.global ? {} : { targetId: host(c) }),
            data: {
              instanceId: b,
              kind: def.global ? 'global' : 'entity',
              durationSeconds: r[8],
              slot: def.slot,
              priority: def.priority,
              currentScale: i,
              ...(def.key ? { curveKey: def.key } : {}),
              sourceActionId: root(k).id,
              sourceCastId: meta.casts[k].id,
              ...(a === 0 || a >= 3
                ? { reason: a === 3 ? 'replaced' : a === 4 ? 'stopped' : 'natural' }
                : {}),
            },
          });
          break;
        }
        case 'Adjustment': {
          const buff = buffs.get(a);
          mods.push({
            kind: 'damageScale',
            buff: buff.reference,
            buffId: buff.definition.id,
            sourceId: buff.sourceId,
            sourceActionId: buff.sourceActionId,
            side: enums.Side[b - 1],
            zone: enums.Zone[c - 1],
            addition: d,
            ...(k ? { consumedStacks: 1 } : {}),
          });
          break;
        }
        case 'Panel':
          panel = {
            attack: a,
            'attackDetailSlot:baseAddition': b,
            'attackDetailSlot:baseMultiplier': c,
            'attackDetailSlot:baseFinalAddition': d,
            'attackDetailSlot:addition': k,
            attackDetailArmedBase: g,
            attackDetailActualBase: h,
            attackDetailAttackPercent: c,
            attackDetailFlatAttack: d + k,
            attackDetailStrengthCoefficient: i,
            attackDetailAgilityCoefficient: r[8],
            attackDetailIntellectCoefficient: r[9],
            attackDetailWillCoefficient: r[10],
            attackDetailStrength: r[11],
            attackDetailAgility: r[12],
            attackDetailIntellect: r[13],
            attackDetailWill: r[14],
          };
          break;
        case 'ScaleSources':
          mods.push(...meta.hits[a].scaleSources[b - 1]);
          break;
        case 'Modifier': {
          const buff = buffs.get(a),
            mod = buff.definition.attributeModifiers[b];
          mods.push({
            kind: 'attribute',
            buff: buff.reference,
            buffId: buff.definition.id,
            sourceId: buff.sourceId,
            sourceActionId: buff.sourceActionId,
            side: enums.Side[d - 1],
            attribute: mod.attribute,
            slot: mod.slot,
            value: c,
            ...(k ? { zone: enums.Zone[k - 1] } : {}),
          });
          break;
        }
        case 'BeginHit':
          pendingHits.push([mods, panel]);
          mods = [];
          panel = null;
          break;
        case 'InitialValue': {
          const skill = meta.skills[a],
            key = meta.strings[b],
            v = skill.initial?.[key];
          calculations.push(
            v == null
              ? undefined
              : {
                  operation: 'assign',
                  left: 0,
                  right: v,
                  result: v,
                  sourceKind: 'skillBlackboard',
                  sourceSkillId: skill.id,
                  sourceSkillLevel: skill.level,
                  sourceKey: key,
                },
          );
          break;
        }
        case 'TableValue':
          calculations.push({
            operation: 'multiply',
            left: b,
            right: c,
            result: b * c,
            sourceKind: 'skillSetting',
            sourceColumn: a,
          });
          break;
        case 'Computed': {
          const { operation, leftKey, rightKey } = meta.instructions[a];
          const rightCalculation = g ? calculations.pop() : undefined,
            leftCalculation = k ? calculations.pop() : undefined;
          calculations.push({
            operation,
            left: b,
            right: c,
            result: d,
            ...(leftKey ? { leftKey } : {}),
            ...(rightKey ? { rightKey } : {}),
            ...(leftCalculation ? { leftCalculation } : {}),
            ...(rightCalculation ? { rightCalculation } : {}),
          });
          break;
        }
        case 'Strike':
          if (calculations.length > 1) throw Error('Malformed damage calculation');
          add(damageReceipt(view, r, mods, panel, calculations.pop()));
          [mods, panel] = pendingHits.pop();
          break;
        case 'KnockDown':
          add({
            event: d ? 'PhysicalInflictionApplied' : 'PhysicalNoGuardApplied',
            sourceId: host(a),
            targetId: host(b),
            data: { type: meta.strings[c] },
          });
          break;
        case 'Knot':
          add({
            event: 'PoiseKnotBroken',
            sourceId: host(a),
            targetId: meta.enemy,
            data: { previousKnotCount: b, currentKnotCount: c },
          });
          break;
        case 'Recovered':
          add({
            event: 'PoiseRecovered',
            targetId: meta.enemy,
            data: { poise: a, hasPoiseBrokenTag: false },
          });
          break;
        case 'Poise':
          add({
            event: 'PoiseApplied',
            sourceId: host(a),
            targetId: meta.enemy,
            data: {
              calculationValue: b,
              calculatedDamage: k,
              requestedDelta: -k,
              actualDelta: d - c,
              previousPoise: c,
              currentPoise: d,
              cancelled: false,
              cancelledByImmunity: false,
              poiseImmune: false,
              ignorePoiseImmune: false,
              brokePoise: !!g,
              inPoiseRecovery: !!h,
              hasPoiseBrokenTag: !!h,
            },
          });
          break;
        default:
          throw Error('Missing projection for ' + name);
      }
    }
    if (
      changes.length ||
      mods.length ||
      damageEffects.length ||
      calculations.length ||
      pendingHits.length
    )
      throw Error('Incomplete receipt group');
  }
  return {
    append,
    get length() {
      return collector.history.length;
    },
    history: () => collector.history.snapshot(),
    save: () => ({ history: collector.history.snapshot(), buffs: new Map(buffs) }),
  };
}
export function expand(plan, trace, prefix) {
  const view = receiptStream(plan, prefix);
  view.append(trace);
  return view.save();
}
export function publish(plan, state, raw, prefix) {
  const view = receiptStream(plan, prefix);
  view.append(raw);
  return project(plan, state, { history: view.history() });
}
export function project(plan, state, { history }) {
  const c = plan.compiled,
    base = c.resources,
    enemy = c.enemyPrograms.get(plan.meta.enemy),
    maxPoise = enemy.stagger.maximum;
  // 运行时可能跨过暂停期限，保留真实余数。初始配置的非负校验只适用于构筑输入。
  const initial = new CombatResources(base).snapshot();
  const finalResources = {
    ...initial,
    sp: state.sp,
    returnedSp: state.returned,
    spRecovery: { ...initial.spRecovery, pauseRemaining: state.pause },
    squad: initial.squad.map((q, i) => ({ ...q, ultimateEnergy: state.energy[i] })),
  };
  const vitals = Object.freeze({
    initialHealth: enemy.health,
    maxHealth: enemy.health,
    initialPoise: maxPoise,
    maxPoise,
    finalPoise: state.poise,
  });
  const result = collectScenarioResult(
    {
      history,
      frame: state.frame,
      finalResources,
      finalEnemyHealth: state.hp,
      enemyVitalsById: Object.freeze({ [plan.meta.enemy]: vitals }),
      maxHealth: enemy.health,
      maxPoise,
      finalPoise: state.poise,
    },
    c,
  );
  return Object.freeze({ ...result, ...projectSkillDiagnostics(result.receiptEntries) });
}
