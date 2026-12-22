import type {
  GameplayTagPredefineDefinition,
  GameplayTagQueryDefinition,
} from '../../../../packages/game-data-contract/src/gameplayTags';
import { assertGameplayTag, type GameplayTag } from './gameplayTags';

/** 编译技能可用性查询时检查并解析配置中的标签。 */
export class GameplayTagPredefine {
  readonly #tags: ReadonlyMap<string, GameplayTag>;
  readonly #queries: ReadonlyMap<string, GameplayTagQueryDefinition>;

  constructor(definition: GameplayTagPredefineDefinition) {
    Object.values(definition.tags).forEach(assertGameplayTag);
    this.#tags = new Map(Object.entries(definition.tags));
    Object.values(definition.queries).forEach(query => query.tags.forEach(assertGameplayTag));
    this.#queries = new Map(Object.entries(definition.queries));
    const immunity = new Set<GameplayTag>();
    for (const entry of definition.immunityQueries) {
      const tag = entry.tag;
      assertGameplayTag(tag);
      entry.query.tags.forEach(assertGameplayTag);
      if (immunity.has(tag)) throw new Error(`duplicate immunity tag ${tag}`);
      immunity.add(tag);
    }
  }

  getTag(name: string): GameplayTag {
    const tag = this.#tags.get(name);
    if (tag === undefined) throw new Error(`missing predefined gameplay tag '${name}'`);
    return tag;
  }

  getQuery(name: string): GameplayTagQueryDefinition {
    const query = this.#queries.get(name);
    if (query === undefined) throw new Error(`missing predefined gameplay tag query '${name}'`);
    return query;
  }
}
