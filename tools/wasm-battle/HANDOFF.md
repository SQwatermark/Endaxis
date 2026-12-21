# Rust/Wasm 战斗内核交接

正式网页继续使用 TypeScript 模拟器。移植工作集中在 [aot](aot/README.md)，目标是保持正式模拟结果和改轴行为，同时降低整轴计算与切面续算耗时。[手写原型](PROTOTYPE.md)保留作性能参照，覆盖的战斗规则有限。两者共用场景编译入口和部分数值规则，各自独立运行。

**当前提交是开发快照。** 本轮集中改写了战斗状态、帧推进、动作执行和数据传输。已通过 Rust 单元测试。Chrome 长轴恢复曾因可选字段未追踪引用而中断，已补齐追踪与切面重映射，并增加回归用例。接手时先复查浏览器恢复和完整差分，再评估速度。下文的历史数字不能用作这次改写的验收结果。

## 架构与代码入口

| 环节       | 维护位置和职责                                                                                                                                                                                                               |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 输入       | [共享准备](shared/prepare.ts)复用正式场景编译和兼容检查。[input.ts](aot/input.ts)分离固定构筑、技能程序和可替换的输入排程。公共 Buff 定义按已发布目录的对象身份复用编码，每条消息自包含。                                    |
| 跨语言接口 | [entry.ts](aot/entry.ts)定义输入、命令和结果。[wire.mjs](aot/wire.mjs)与 [wire.rs](aot/native/wire.rs)传输含环和共享引用的图。一次推进可跨多帧，Wasm 无宿主导入。                                                            |
| 构建       | [source.mjs](aot/compiler/source.mjs)收集正式 TS 战斗依赖。[编译器](aot/compiler/)生成 Rust 源码，[methods.mjs](aot/compiler/methods.mjs)把已改写的函数接到手写 Rust。生成文件只供对读，修改应落在源码、编译器或 Rust 模块。 |
| 战斗       | [battle](aot/native/battle/)用 Rust 结构体和枚举表达规则。[adapters](aot/native/adapters/)连接已翻译的对象、系统与回调。固定字段在编译时确定偏移，仍需动态处理的值由 [heap.rs](aot/native/heap.rs)管理。                     |
| 切面       | [sessions.rs](aot/native/adapters/sessions.rs)维护进度、切面和回执。[checkpoint.rs](aot/native/checkpoint.rs)复制可变状态，恢复时重新绑定执行入口。命令只携带切面句柄。                                                      |
| 返回网页   | [session.ts](aot/session.ts)复用正式回执与诊断投影，[worker.mjs](aot/worker.mjs)处理跨线程请求。只有双方认可同一结果编号时才省略共有的回执前缀。                                                                             |

## 维护时容易遗漏的行为

- 起始帧只提交输入。连续组在当帧切人、资源和连携窗口更新后判断就绪。无输入的间隔仍推进战斗和按键缓存。
- 技能时间线按声明顺序创建动作，按起始帧顺序绑定进度。相同技能定义可以共享区间排序，每次施放独立保存进度。
- 回调可能同步修改状态。回调前释放借用，返回后重读可能变化的字段。新增状态要核对 [state_fields.rs](aot/native/state_fields.rs) 的读写、枚举、引用追踪和复制，尤其是包含对象或字符串的可选值。
- 改帧从切面重算未执行的后缀。旧位置和新位置都要位于可替换范围。更换构筑或起始帧须重新创建会话。切面归所属会话所有，用完后释放。

## 复查顺序

在仓库根目录准备 npm 依赖、Rust 本机编译环境、`wasm32-unknown-unknown` 目标和 Chrome。内建用例无需额外项目。

```sh
npm ci
rustup target add wasm32-unknown-unknown
npm run build:wasm-battle
npm run test:wasm-battle
node tools/wasm-battle/aot/browser.mjs --edits
node tools/wasm-battle/aot/check.mjs --operators --variants --edits
```

有项目样本时，将 `--corpus` 指向项目目录。先在长轴上检查切面恢复、重复收集和改帧，再用同一批输入核对两种随机模式。以日志中的 `case`、`mode`、`stage` 定位首次差异，配合 `--only` 缩小范围。样本和生成物不随仓库发布。

```sh
node tools/wasm-battle/aot/browser.mjs --corpus ./tmp/projects --edits
node tools/wasm-battle/aot/check.mjs --corpus ./tmp/projects --variants --edits
```

遇到差异，先对照相应的正式 TS 实现。用 [纯翻译构建](aot/README.md#将战斗规则改写为-rust)区分翻译错误和手写实现偏差。复查后恢复默认构建。只有整批结果一致后，再做[同轴计时](aot/README.md#同轴计时)。

## 上一轮数据和后续重点

上一轮混合内核对 309 个方案分别核对期望与固定种子随机模式，覆盖 4,028,998 条整轴回执和 6,756 次改帧。手写原型仅有 36 条非空轴可参与三方对照，其中 31 条能改帧。该子集上，混合内核整轴和续算耗时分别为 TS 的 2.24 倍和 1.82 倍，手写原型则分别达到 TS 的 3.22 倍和 5.20 倍速度。样本偏向简单战斗，不能据此推断复杂轴的收益。

下一步优先核对本轮的回调顺序和切面隔离。整体验收后分别观察输入编码与装配、战斗推进、结果收集和投影的开销。继续替换高频动态对象与分派时，保留现有会话边界。正式接入还需要确认复杂轴和频繁编辑的实际收益、首开成本及长会话内存。
