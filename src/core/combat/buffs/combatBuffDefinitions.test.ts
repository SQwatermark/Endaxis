import { expect, it } from 'vitest';
import { resolveCatalogProgram } from './combatBuffDefinitions';
import type { CombatBuffDefinitionEntry } from '../../../../packages/game-data-contract/src/buffs';

it('同一份目录定义复用编译结果并保留表现、修正和标签', () => {
  const entry: CombatBuffDefinitionEntry = {
    id: 'buff.visible',
    stackingType: 'refresh',
    presentation: {
      nameKey: 'buff.visible.name',
      icon: 'endaxis:icons/icon_buff_visible',
      visible: true,
      showInSquadIcon: true,
    },
    attributeModifiers: [{ attribute: 'MaxHp', slot: 'multiplier', value: 0.2 }],
    applyTags: ['Buff/Visible'],
  };
  const result = resolveCatalogProgram(entry, 'a');
  expect(result).toMatchObject({
    presentation: entry.presentation,
    attributeModifiers: entry.attributeModifiers,
    applyTags: entry.applyTags,
  });
  expect(resolveCatalogProgram(entry, 'a')).toBe(result);
  expect(resolveCatalogProgram(entry, 'b')).not.toBe(result);
});
it('生命周期回调不能引用不存在的动作图', () => {
  expect(() =>
    resolveCatalogProgram(
      { id: 'buff.missing', stackingType: 'refresh', lifecycleSequences: {} },
      'a',
    ),
  ).toThrow('require their own action graph');
});
