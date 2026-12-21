# 独立战斗内核实验

这里用同一份 Endaxis 项目对照正式 TypeScript 模拟器和两种 Rust/Wasm 实现。网页仍使用正式模拟器。继续移植前请读[交接说明](HANDOFF.md)，其中记录了架构取舍、验证范围、性能和待处理问题。

| 实现                              | 适用场景                                                         | 入口                                                      |
| --------------------------------- | ---------------------------------------------------------------- | --------------------------------------------------------- |
| [从 TS 编译的内核](aot/README.md) | 验证战斗规则、切面与改轴结果，逐步将耗时部分替换为静态 Rust 实现 | `npm run build:wasm-battle` 和 `npm run test:wasm-battle` |
| [手写原型](PROTOTYPE.md)          | 研究紧凑的战斗状态与执行方式，在规则已覆盖的方案上测量速度       | `node tools/wasm-battle/check.mjs`                        |

两者从[相同的场景编译结果](shared/prepare.ts)生成各自的内核输入，共用 [shared/rules.rs](shared/rules.rs) 中的数值比较、标签集合判断和时间曲线计算。每次模拟只使用一种内核。三方对照的运行方式见[同轴计时](aot/README.md#同轴计时)。

## 运行手写原型

使用仓库要求的 Node.js 22.12 或更高版本、npm 和安装了 `wasm32-unknown-unknown` 目标的 Rust 工具链。在仓库根目录执行下列命令。已安装锁定的 npm 依赖和 Rust 目标时可直接运行最后一行。

```sh
npm ci
rustup target add wasm32-unknown-unknown
node tools/wasm-battle/check.mjs
```

脚本用 Vite 构建正式参照包，从游戏数据契约生成传输类型，再直接用 `rustc` 编译普通版和覆盖审计版 Wasm。无需 Cargo 包、游戏安装目录、外部项目或运行中的网页服务。

默认检查使用仓库自带的游戏定义，生成投射物与子技能、四人连携、战技替换三个示例。可将 `tools/wasm-battle/examples/Endaxis_Kernel.json` 导入正式网页查看。脚本会比较完整模拟、分段推进、切面恢复、改轴和重置结果。受控用例或任一示例出现不支持的规则都会使检查失败。

### 浏览器及性能

```sh
node tools/wasm-battle/check.mjs --chrome
node tools/wasm-battle/check.mjs --benchmark
```

可选的浏览器检查用 Playwright 启动本机 Chrome。它通过独立 Worker 传输编译后的程序，核对完整结果和复用回执前缀后的增量结果。`--benchmark` 包含 `--chrome`，额外测量完整重算、切面改轴、编译、内核推进和回执投影。性能口径见[手写原型说明](PROTOTYPE.md#性能口径)。

### 使用自己的方案

```sh
node tools/wasm-battle/check.mjs --corpus ./tmp/projects --chrome
node tools/wasm-battle/check.mjs --corpus ./tmp/projects/team.json --benchmark
```

`--corpus` 可传单个项目 JSON 或仅含 Endaxis 项目的目录。目录只扫描第一层，跳过 `manifest.json`，按文件名排序，同内容文件去重，按项目内的顺序逐个处理方案。先检查内建用例，再运行自选样本。耗时对比仅包含有技能块且全结果一致的自选方案。

要多次对比同一组输入，先把生成的 `analysis/corpus.json` 另存到输出目录以外。例如在 PowerShell 中执行以下命令。

```powershell
Copy-Item tools/wasm-battle/analysis/corpus.json tmp/battle-cases.json
$env:ENDAXIS_LOCAL_INPUT = './tmp/projects'
node tools/wasm-battle/check.mjs --manifest ./tmp/battle-cases.json --benchmark
```

`--manifest` 与 `--corpus` 二选一。清单是数组，每项记录从 0 开始的连续编号 `i`、项目内方案下标 `index`、输入分组 `local` 和去掉开头 BOM 后的 UTF-8 文本 SHA-256 摘要 `digest`。自动索引的项目属于本地组。混合清单中 `local` 为 `false` 的文件从 `ENDAXIS_PUBLIC_INPUT` 指定的目录读取。改名不影响匹配，改动文件内容后需重新生成清单。

### 阅读输出

以下目录相对于 `tools/wasm-battle/`，均为本地生成。复测时以本次运行选项对应的文件为准。请勿提交生成的项目、原始回执或样本清单。

| 路径                                                          | 用途                                           |
| ------------------------------------------------------------- | ---------------------------------------------- |
| `compiled/battle.wasm`、`compiled/program.rs`                 | 普通版内核及生成的程序定义                     |
| `compiled/standalone.mjs`、`compiled/included.json`           | Worker 模块和实际打包的依赖清单                |
| `analysis/fixture-results.json`、`analysis/real-results.json` | 受控用例及项目逐方案结果，含首次失败的原因     |
| `analysis/coverage.json`、`analysis/workload.json`            | 动作、条件与信号覆盖，以及参照端实际触发的机制 |
| `analysis/variants.json`                                      | 期望及采样模式下各阶段的对照结果               |
| `analysis/transport.json`                                     | 启用 Chrome 后的跨线程检查结果                 |
| `analysis/bench-chrome.json`、`analysis/status.json`          | 启用性能测量后的逐项耗时、分位数和汇总         |

**外部样本的检查成功不代表全部方案可用。** `exact` 表示正式结果逐项相同。`unsupported` 表示当前内核拒绝处理某项规则，检查会继续统计其他方案。`mismatch` 表示同一输入产生了不同结果，`error` 表示运行异常，两者都会使检查失败。没有可验证的非空方案时也会停止。对比两个提交时按同一清单检查每项状态，尤其注意从 `exact` 退回 `unsupported` 的样本。

## 常见问题

- 编译器找不到 `std` 时，检查当前 `rustc` 所属工具链是否安装了 Wasm 目标。
- 找不到源项目时，检查两组输入目录、文件摘要和项目内方案下标。
- ABI 不一致时，从 `check.mjs` 重新构建整个工具。禁止手改生成文件或把一个版本的编译结果交给另一版本的 Wasm。
