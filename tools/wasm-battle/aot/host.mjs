import * as reference from '../compiled/aot-reference.mjs';
import { scenario as readScenario } from '../checks/scenario.mjs';

export { prepare } from '../compiled/aot-reference.mjs';

// 只有对照和计时脚本需要额外创建正式 TS 模拟服务。
export const scenario = fixture => readScenario(fixture, reference);
