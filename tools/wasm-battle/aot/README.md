# 从 TS 编译战斗内核

战斗内核由手写 Rust 模块和从正式模拟器翻译的 Rust 函数组成。两者编译到同一个 Wasm 模块，在同一个会话内读写战斗状态。正式网页仍运行 TS。实验的验证范围、性能和后续工作见[交接说明](../HANDOFF.md)。

## 构建和检查

构建需要 Rust 的 `wasm32-unknown-unknown` 目标。单元测试还需要能在本机编译和运行 Rust 程序。在仓库根目录执行以下命令，已有环境时可直接执行最后两行。

```sh
npm ci
rustup target add wasm32-unknown-unknown
npm run build:wasm-battle
npm run test:wasm-battle
```

构建会同时生成 TS 参照包和 Wasm。修改战斗逻辑后要重新构建两者。`--format` 用 rustfmt 排版按源文件拆出的 Rust 函数，便于对照 `tools/wasm-battle/compiled/rust/src/` 与 `src/` 下的同名文件。

```sh
npm run build:wasm-battle -- --format
```

测试先检查 Rust 战斗规则、对象回收、翻译和二进制传输，再让正式模拟器与 Wasm 分别计算三个示例。任意结果不一致都会报告方案、阶段和首处差异。要检查自己的项目或在本机 Chrome 中验证 Worker，可以执行以下命令。

```sh
node tools/wasm-battle/aot/check.mjs --corpus ./tmp/projects --variants --edits
node tools/wasm-battle/aot/check.mjs --operators --variants --edits
node tools/wasm-battle/aot/browser.mjs --edits
```

- 不指定输入时使用内建示例。`--corpus` 接受单个项目 JSON 或目录。`--manifest` 可以复用[固定样本清单](../README.md#使用自己的方案)。`--only 0,2` 只选择相应编号的方案。
- `--operators` 为每名干员各建一份单敌人和多敌人方案，尝试基础技能组和各个变体，核对施放、受击、目标切换和敌人进出场。两个内核各自判断施放条件，生成了技能块并不保证相应技能能成功执行。
- `check.mjs` 默认按方案的随机设置核对完整重算、前半段结果、续算、切面恢复和重置。`--variants` 改为分别核对期望和固定种子随机两种模式。
- `--edits` 增加改帧后续算的对照。Node 检查从可移动的固定技能和连续组锚点中抽样，尝试前后移动 1 帧和 30 帧。每个结果都和修改存档后从头重算的 TS 结果比较。浏览器检查选取中间位置的一次改帧，还会验证回执前缀和分块传输。

## 一次模拟的边界

| 环节                                    | 负责的工作                                                                                                                |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| [输入准备](input.ts)                    | TS 解析构筑、编译技能与排程、执行兼容性检查。按方案发送战斗程序、配置和输入。                                             |
| [会话命令](entry.ts)                    | TS 声明请求和返回值，供宿主和对照实现使用。                                                                               |
| [内核会话](native/adapters/sessions.rs) | Rust 持有战斗状态、随机源、回执和切面。宿主可以推进到指定帧、收集结果、保存和恢复切面、替换未执行的输入、释放切面或重置。 |
| [结果组装](session.ts)                  | TS 复用上次结果中相同的回执前缀，投影资源曲线与技能诊断。改帧时只替换切面之后的输入，改变构筑或初始帧需要新会话。         |
| [浏览器通信](worker.mjs)                | 复用正式的结果发布协议。主线程无须理解 Rust 内存布局，界面收不到切面内部对象。                                            |

[传输层](wire.mjs)保留图中的共享引用、环、集合和特殊数值。宿主按定义仓库发布的公共 Buff 目录对象复用编码结果。每条初始化消息都带齐定义和本场方案，接收端无需预热缓存。自定义定义、输入进度和随机状态随方案建立。一次推进可以跨多帧，期间不向 JS 请求计算。构建会检查 Wasm 的导入表必须为空。[模块检查](compiler/source.mjs)限制可翻译的源文件，项目读写和界面投影留在内核之外。

## 内核中的执行顺序

[输入排程](native/battle/schedule.rs)先提交起始帧的操作。起始帧不推进时钟。下一条输入之前若没有等待接续的技能，排程会一次提交这段空档的帧数。仍在按住或等待处理的按键会继续逐帧提交。[帧管线](native/battle/frame.rs)按装配时登记的顺序推进各系统，空档中到期的动作也会在对应帧执行。

[连续组](native/adapters/skill_inputs.rs)在同帧主控切换、资源恢复和连携窗口更新之后判断能否接续。先收集就绪项，再按帧和声明顺序提交。同轨固定技能可以打断尚未提交的组，新启动的组要到下一帧才有机会接续。单纯等待接续的帧直接调用已绑定的技能入口。存在按住、预输入或自定义技能时，仍需由完整输入流程处理。

能力系统按技能定义组织共享冷却，并为同一技能的每次施放分别保存进度。[活跃技能列表](native/battle/abilities.rs)按登记顺序排列。回调激活其他技能时，排在当前位置之后的技能可以在这一帧执行，已经越过的技能等到下一帧。[技能时间线](native/battle/timeline.rs)分别处理跳转、结束活动动作和结束施放，这三种操作对执行中的回调有不同的清理时点。

创建战斗和恢复切面时，[适配器](native/adapters/)从当前分支的实例重新绑定调用目标。切面保留技能、动作、计时器和其他战斗状态。新分支与旧分支共享已经封存的[回执段](native/battle/receipts.rs)。收集结果时，只有宿主提供的上次结果编号匹配且两次结果引用同一段时，才会省略这段和它前面的记录。

## 状态与引用

[动作图](native/adapters/actions.rs)在装配时把操作、分支、目标循环和重复触发等节点绑定到 Rust 枚举。[事件分派](native/battle/events.rs)会先取齐当前阶段的全部回调。即使其中一个回调注销了同阶段的后续订阅，本轮也会执行已取出的回调。进入下个阶段时重新取得订阅列表。

[状态字段](native/state_fields.rs)同时用于读写、引用追踪和[复制切面](native/checkpoint.rs)。复制时先分配目标句柄，再把子对象引用指向新分支。同一个黑板即使被多个技能引用也只复制一次。包含引用的字段必须实现 `visit` 和 `remap`，可选值也要递归处理。前者让回收器保留活动对象和动态字符串，后者确保切面分支只修改自己的状态。

固定的类字段和记录字段在[编译时](compiler/layouts.mjs)确定偏移。外部传入的记录只有在字段名、数量和枚举顺序都匹配时才能复用此布局。省略可选字段、显式赋值 `undefined` 和删除字段在枚举、复制与传输时需要分别处理。传输层只在当前消息内复用字段顺序，宿主无需持有 Rust 的布局编号。

运行时在命令返回或内部一批帧结束时[回收对象](native/heap/collector.rs)。常驻对象若新增指向其他对象的引用，要通过 `Heap::write` 或 `Heap::change` 写入。通过 `Cell` 或 `RefCell` 更新句柄也要遵守这一规则，否则新对象可能在下一批帧开始前被回收。

## 将战斗规则改写为 Rust

核心规则放在 [native/battle](native/battle/) 下，使用 Rust 结构体、枚举和集合。与翻译代码交互所需的字段和方法在 [compiler](compiler/) 下声明，由 [ports.mjs](compiler/ports.mjs) 解析为字段偏移和函数名。适配器负责转换参数和发送同步事件。未能静态确定的对象和回调继续通过 [Rust 值和对象存储](native/heap.rs) 处理，仍有分配、动态分派和回收成本。

以 Buff 为例，[生命周期](native/battle/lifecycle.rs) 直接操作结构体和枚举。[字段映射](native/state_fields.rs) 让其他翻译函数读写同一份状态。构造实例时确定是否有周期触发与持续动作，[容器推进](native/adapters/buffs.rs) 再按对应的时间倍率执行。回调可以同步修改或结束 Buff，所以调用前要释放对状态的借用，返回后重新读取相关字段。

1. 先找到对应的 TS 状态、读写点、回调和切面恢复流程。数值或集合规则若两种内核语义相同，可放进 [shared/rules.rs](../shared/rules.rs)。
2. 将可独立推进的状态与规则放入 [native/battle](native/battle/)，在 [methods.mjs](compiler/methods.mjs) 绑定源模块和参数。完整构建会检查各组绑定，`compiled/kernel-sources.json` 中的 `nativeBindings` 按模块列出已替换的函数数量。函数体变化还需通过对照用例验证。
3. 为边界行为增加小型对照用例。分别运行下面两种构建，检查同一批样本。第一种保留通用翻译，关闭战斗规则的手写替换，用于区分翻译错误和手写规则偏差。第二种恢复默认混合实现。两次构建会写入同一个输出目录。

```sh
npm run build:wasm-battle -- --translated-only
node tools/wasm-battle/aot/check.mjs --variants --edits
npm run build:wasm-battle
npm run test:wasm-battle
```

## 同轴计时

`benchmark.mjs` 将同一份编译结果交给 TS 和 Wasm 常驻会话，分别报告初始化、推进、收集和投影时间。正式模拟入口另计，包含场景编译。每轮都会核对结果。

```sh
node tools/wasm-battle/aot/benchmark.mjs --rounds 5 --edits
```

`compare.mjs` 在本机 Chrome 中对照正式 TS、手写原型和从 TS 编译的 Wasm。先构建上面的混合内核，再准备手写原型。

```sh
node tools/wasm-battle/check.mjs
node tools/wasm-battle/aot/compare.mjs --rounds 5
```

三方使用相同方案、终点、改帧对象和切面位置。完整重算包含各自的输入准备与结果生成，续算包含各自的输入更新和恢复开销。预热后按正反两轮采样，每轮测量指定批数，逐方案取中位数再求和。`ts`、`wasm`、`aot` 分别代表正式 TS、手写原型和翻译版，`speed` 为 TS 耗时除以该实现耗时。自选样本须在手写原型的支持范围内，不能将这组速度外推到全部方案。

要单独测量手写规则替换的收益，可用 `--baseline` 指定 `compiled/` 中的另一个同接口模块。两份 Wasm 在同一个 Worker 内交替运行，各有独立的状态与切面。例如在 PowerShell 中对照纯翻译和混合实现。

```powershell
npm run build:wasm-battle -- --translated-only
Copy-Item tools/wasm-battle/compiled/kernel.wasm tools/wasm-battle/compiled/translated.wasm
npm run build:wasm-battle
node tools/wasm-battle/aot/compare.mjs --baseline translated.wasm --rounds 5
```
