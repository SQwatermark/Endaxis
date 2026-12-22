# 战斗内核交接

## 执行边界

Rust 负责战斗状态、输入调度、随机流、逐帧结算、回执和切面恢复。TypeScript 负责编译方案、组织编辑请求、解释回执和发布界面数据。网页和 Node 都加载同一份 Wasm，已经移除 TypeScript 战斗执行器及双版本开关。

| 入口                                                                                                                                                     | 修改时关注的内容                                                                   |
| -------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| [场景编译](bridge/prepare.ts)和[编码](bridge/plan.mjs)                                                                                                   | 将正式定义和方案编成内核输入。新增字段须与 [Rust 程序定义](rust/program.rs) 对齐。 |
| [编辑器模拟](../../src/application/simulation/editorSimulation.ts)和[预览](../../src/application/simulation/battlePreview.ts)                            | 试排、开场属性、动作追踪、按键回放、切面复用及回执发布。                           |
| [交互预览](../../src/application/simulation/interactiveTimelinePreview.ts)和[模拟 Worker](../../src/application/simulation/scenarioSimulation.worker.ts) | 拖动按 50 ms 阈值选择执行位置。主线程和 Worker 分开持有实例，均执行相同规则。      |
| [Node 入口](../../src/application/simulation/nodeSimulation.ts)                                                                                          | 命令行、数据验收和集成测试通过同一内核运行。                                       |
| [按键调度](rust/recording.rs)和[回执发布](bridge/publish.mjs)                                                                                            | 按键触发施放时，先建立施放身份再执行切换主控。关注命中归属和失败施放的处理。       |

## 验证依据

切换前用原执行器冻结了 228 个固定场景、74 个干员场景和 3 个内置示例的结果摘要，存放在 [fixtures](fixtures/)。这 305 个样本、切面恢复、编辑变体、原生与 Wasm 对照、Chrome 中的加载、移动和撤销已通过一轮验证。样本只覆盖指定场景，移除的 TS 执行器内部单测没有逐条改写为 Rust 单测。

回执不一致时先定位失败样本和首处差异，按输入编译、Rust 结算、回执投影的顺序排查。确需对照原逻辑时，可查本次迁移前的 Git 历史。不要直接用当前内核输出覆盖期望摘要。

本轮类型检查和编辑器结构检查通过。全量 Vitest 首轮 4,685 项通过，3 项失败。修正了切面复用次数假设、Worker 测试缺少公共 Buff 定义、附着渐变沿用 SVG 断言的问题。重跑涉及的 3 个文件，26 项全部通过。尚未在修正后重跑整套测试。

## 收尾顺序

1. 用干净检出按[构建说明](README.md)准备 Node.js、Rust 和 Wasm 目标。执行 `npm ci` 和 `npm run build:battle`，检查是否缺少未提交的生成依赖。
2. 目录整理后重新执行下列检查，覆盖完整测试、浏览器和生产包。Windows 原生 Rust 测试需要可用的 MSVC 链接环境。

   ```sh
   npm run type-check
   npm run type-check:game-data
   npm run type-check:tools
   npm run type-check:browser
   npm run test:all
   npm run test:wasm-battle -- --chrome --edits
   npm run build
   npm run test:browser
   ```

3. 给内核验证命令追加 `--corpus <项目文件或目录>`，复查实际长轴、多敌人出生和死亡、切换目标、录制推演、截短再撤销。核实回执、命中归属和资源变化。按风险补齐依赖旧 TS 内部状态的断言，优先使用公开回执和切面。
4. 继续核对 `docs/architecture` 中引用旧模拟模块的段落和链接。发布前在实际部署子路径验证 Worker 和 Wasm 加载，确保 JS、Wasm 同批更新。交接分支尚未部署。
