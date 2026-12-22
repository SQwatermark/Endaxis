import type { ResolvedSkillBuffDefinition } from '../../compiler/combatProgram';
import { compileBuffProgram } from '../../compiler/compileProgramDefinitions';
import { createActionGraphCompilation } from '../../compiler/compileActionGraph';

import { type CombatBuffDefinitionEntry } from '../../../../packages/game-data-contract/src/buffs.ts';

// 目录重复装配时复用只读程序。宿主、条件执行器、动作进度只属于当前战斗。
const programs = new WeakMap<
  CombatBuffDefinitionEntry,
  { revision: string; program: ResolvedSkillBuffDefinition }
>();

/** 只解析目录中的静态动作程序，不创建 Buff 或绑定运行时操作。 */
export function resolveCatalogProgram(entry: CombatBuffDefinitionEntry, revision: string) {
  const previous = programs.get(entry);
  if (previous?.revision === revision) return previous.program;
  const { id, actionGraph, actions: _actions, ...properties } = entry;
  const requireGraph = () => {
    if (!actionGraph)
      throw new Error(
        `buff '${id}' lifecycle or modifier sequences require their own action graph`,
      );
    return createActionGraphCompilation(actionGraph, 1, `${revision}:${id}`);
  };
  let graph = entry.lifecycleSequences === undefined ? undefined : requireGraph();
  const program = compileBuffProgram(
    properties,
    id,
    (reference, path) => (graph ??= requireGraph()).compileEntry(reference, path),
    id,
  );
  programs.set(entry, { revision, program });
  return program;
}
