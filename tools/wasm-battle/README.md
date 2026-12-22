# Endaxis 战斗内核

[原生库](rust/lib.rs)和浏览器的 `battle.wasm` 由同一个 Rust crate 构建。每场战斗持有自己的时钟、行动队列、对象、变量、随机流和回执。Rust 可以在没有浏览器或 Node.js 的进程中执行已编译的战斗程序。

网页仍使用现有的 TypeScript 模拟服务。这里提供独立的编译入口、战斗会话和浏览器 Worker，供接入和对照。内核遇到无效输入或不支持的规则会报错，不会转交给网页模拟器续算。当前使用场景为排轴器中的标准方案，录制回放和自动排轴未接入这个入口。

## 构建

在仓库根目录使用项目规定的 Node.js、npm、Rust 和 Cargo。

```sh
npm ci
rustup target add wasm32-unknown-unknown
npm run build:wasm-battle
```

浏览器使用以下同目录产物。使用 HTTP 服务加载模块，建议为 `battle.wasm` 设置 `application/wasm`。

| 文件                      | 用途                                            |
| ------------------------- | ----------------------------------------------- |
| `compiled/compiler.mjs`   | 从正式的游戏数据仓库和方案编译出一份战斗程序    |
| `compiled/client.mjs`     | 创建并独占 Worker，按提交顺序处理命令，拼接回执 |
| `compiled/worker.mjs`     | Worker 启动入口                                 |
| `compiled/standalone.mjs` | 同步会话、结果投影和 Worker 消息处理            |
| `compiled/battle.wasm`    | 无宿主导入的 Rust 战斗内核                      |

编译器和客户端附有供本仓库使用的类型声明。`npm run build:wasm-battle -- --checks` 另行构建对照工具依赖的入口。正式网页的构建无需安装 Rust。

## 使用方案

以下示例在 `tools/wasm-battle` 下运行。`repository` 是已装入方案所需定义的 `GameDataRepository`，`scenario` 是正式存档解析得到的 `ScenarioDocument`。编译时指定最终停止帧，避免把中途保存切面的帧误当成整场战斗的终点。

```js
import { prepareBattle } from './compiled/compiler.mjs';
import { BattleWorker } from './compiled/client.mjs';

const end = scenario.battle.simulationRange?.endFrame ?? scenario.battle.durationFrames;
const plan = prepareBattle(repository, scenario, end);
const worker = await BattleWorker.open();
try {
  await worker.load(plan, { transfer: true });
  const cutFrame = Math.floor((plan.initial + end) / 2);
  const prefix = await worker.run(cutFrame);
  const saved = await worker.save();
  try {
    const original = await worker.run();
    await worker.restore(saved);
    const repeated = await worker.run();
    console.log(prefix.frame, original.finalEnemyHealth, repeated.finalEnemyHealth);
  } finally {
    await worker.release(saved);
  }
} finally {
  worker.close();
}
```

- `load` 默认复制程序。指定 `transfer: true` 后，原来的 `plan.data` 缓冲被移交给 Worker，只能使用一次。
- `advance(frame)` 推进战斗，不向调用者发送明细。`run(frame)` 返回截至目标帧的完整 `ScenarioSimulationRun`，省略帧号时运行至编译终点。首次推进会处理初始帧，再次推进至同一帧不会重复执行。
- `save()` 返回仅在本会话内有效的切面。可多次 `restore(saved)`。最近一次已发布的回执在保存时仍可用，后续同分支请求就只传输新增部分。没有可共享的历史时，接收方取得完整回执。
- 恢复后可在 `run` 前调用 `retime(castId, frame)` 移动一项尚未提交的固定技能或整个连续组。连续组传组头的 ID，包括已禁用的组头。新帧可以跨过其他输入，但必须在当前已处理帧之后且不越过编译终点。同帧操作仍按存档声明顺序处理。新增或删除技能、修改构筑及场景配置需重新编译。
- `release(saved)` 释放切面。`reset()` 依原程序重开战斗，仍可恢复之前的切面。加载另一个程序或关闭 Worker 会使原切面失效。
- 如果推进时发生战斗错误，应恢复有效切面或重置会话。程序解码失败需要重新加载。Worker 发生通信错误会拒绝待处理的请求。

已有自己的 Worker 时，可以在其中直接使用 `compiled/standalone.mjs` 导出的 `IndependentBattle`。构造时传入 `WebAssembly.Module` 和 `plan`。同步调用 `advance(frame)` 后用 `collect()` 取得结果，或用 `run()` 一次运行至终点。无需再创建一个 Worker。

## 使用原生库

其他 Rust 程序可以把本目录作为路径依赖。用 `SharedProgram::new(program)` 验证 Rust 构造的程序，或用 `SharedProgram::from_words(words)` 加载同版编译器的 `Float64Array` 数值。跨进程传输需同时比对 `plan.abi` 与 `endaxis_battle::ABI`。编译程序是版本相关的内部格式，项目存档仍由 Endaxis 管理。

```rust
use endaxis_battle::{Battle, BattleError, SharedProgram};

fn run(program: &SharedProgram) -> Result<f64, BattleError> {
    let mut battle = Battle::from_shared(program.clone());
    let end = battle.program().end;
    let batch = battle.advance(end)?;
    for receipt in batch.iter() {
        println!("{} {:?}", receipt.frame, receipt.event);
    }
    Ok(battle.state()?.damage())
}
```

`advance` 返回本次推进新增的 `ReceiptBatch`。批次借用会话的输出缓冲，下一次可变调用前消费即可。`state()` 提供只读视图，`summary()` 复制结算需要的资源、生命和失衡信息。原生切面的恢复、改轴和释放示例见 [checks/native.rs](checks/native.rs)。

## 验证

```sh
cargo test --locked --manifest-path tools/wasm-battle/Cargo.toml
cargo clippy --locked --manifest-path tools/wasm-battle/Cargo.toml --all-targets --features coverage -- -D warnings
npm run test:wasm-battle
npm run test:wasm-battle -- --corpus <项目文件或目录> --chrome
```

默认测试包含可生成的示例、固定场景、全干员场景、切面、原生与 Wasm 的原始回执对照，以及一份可独立重建的项目。附加 `--chrome` 使用本机 Chrome 验证实际的模块和 Worker 传输。附加 `--edits` 会从每个输入集抽取多次前移、后移、跨越其他输入和同帧移动，逐次对照修改后的存档。
附加 `--benchmark` 还会计时，整个过程比正确性检查更久。

指定 `--manifest <清单文件>` 时，用环境变量 `ENDAXIS_PUBLIC_INPUT` 和 `ENDAXIS_LOCAL_INPUT` 指向对应原始项目目录。清单由 [inputs.mjs](inputs.mjs) 按内容摘要和方案序号定位输入，缺少任一原文件都会失败。生成的样本、编译产物和本地报告分别保存在 `examples/`、`compiled/` 和 `analysis/`，均不提交。

实现边界、改动规则及验收范围见[交接说明](HANDOFF.md)。
