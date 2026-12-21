import {
  compoundStatusFactories,
  NATIVE_ELEMENT_VALUES,
  skillSettings,
  createSkillSettingSource,
} from '../compiled/reference.mjs';
import { requireRule } from './errors.mjs';

const settings = createSkillSettingSource(skillSettings);
export function compileSetting(builder, item) {
  const formula = item.enhance?.formula;
  requireRule(
    !formula ||
      (['linear', 'saturating'].includes(formula.kind) && item.enhance.target === 'caster'),
    'data table',
  );
  return {
    key: builder.key(item.storeKey),
    column: builder.value(item.column),
    values: item.values,
    has_enhance: !!formula,
    unit: !!formula && item.values.every(v => v === 1),
    enhance: formula?.paramA ?? 0,
    saturating: formula?.kind === 'saturating',
    denominator: formula?.paramB ?? 0,
  };
}

// 只把可由本程序产生的元素组合装入程序。究竟发生哪次转化、消耗几层在执行时决定。
export function compileReactions(b) {
  const elements = new Set([...b.inflictions.values()].map(s => s.element));
  const rows = [];
  for (const { who, element, inverse } of b.inflictions.values()) {
    for (const existing of elements) {
      if (existing === element) continue;
      const [first, second] = inverse ? [element, existing] : [existing, element];
      const factory = compoundStatusFactories.factories.find(
        f => f.consumedElement === first && f.incomingElement === second,
      );
      requireRule(factory, 'missing compound status factory');
      const { buffId, blackboardAssignments } = factory.createdBuff;
      const items = [];
      for (const lookup of factory.skillSettingLookups) {
        requireRule(lookup.enhanceAttributeSource === 'source', 'infliction enhancement source');
        const setting = settings.getSetting(lookup.dataKey);
        if (!setting) continue;
        const formula = setting.enhanceFormulaKey
          ? settings.getEnhanceFormula(setting.enhanceFormulaKey)
          : null;
        items.push(
          compileSetting(b, {
            ...lookup,
            values: setting.values,
            enhance: formula && formula.kind !== 'none' ? { formula, target: 'caster' } : null,
          }),
        );
      }
      rows.push({
        who,
        element: b.key(element),
        inverse,
        existing: b.key(existing),
        native: NATIVE_ELEMENT_VALUES[existing],
        def: b.effect(buffId, { who }),
        initial: b.assignments(factory.blackboard),
        items,
        inherit: second === 'nature' ? b.key('Skill/Character/Common/SpellStatus/Corrupt') : 0,
        outputs: blackboardAssignments.map(a => ({
          input: b.key(a.inputKey),
          output: b.key(a.targetKey),
        })),
      });
    }
  }
  return rows;
}
