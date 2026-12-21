import assert from 'node:assert/strict';
import test from 'node:test';
import { bundleSource } from '../compiler/source.mjs';
import { compareKernel } from './support/kernel.mjs';

const { code, types } = await bundleSource('tools/wasm-battle/aot/test/domainKernel.ts');
const [ts, wasm, stats] = await compareKernel(code, { types });

function compare(request, error) {
  if (error) {
    for (const run of [ts, wasm]) assert.throws(() => run(request), { message: error });
    return;
  }
  const expected = ts(request);
  assert.deepEqual(wasm(request), expected);
}

const buff = (operations, fields, error) => compare({ kind: 'buff', operations, ...fields }, error);

test('动作许可、结果取反、重入和切面恢复共用相同的生命周期', () => {
  const phases = [
    'tick',
    'execute',
    'execute',
    'tick',
    'tick',
    'end',
    'end',
    'execute',
    'reset',
    'instant',
    'execute',
  ];
  for (const allow of [true, false])
    for (const success of [true, false])
      for (const invert of [true, false])
        for (const skipTick of [true, false])
          compare({ kind: 'step', phases, allow, success, invert, skipTick, reenter: true });
  compare({
    kind: 'step',
    phases: ['instant', 'tick', 'instant'],
    allow: true,
    success: true,
    invert: true,
    fail: true,
  });
});

test('TS 声明只参与选择调用方式，子类、同名结构和实例覆盖按实际对象执行', () => {
  for (const n of Object.values(stats.specialized)) assert.ok(n > 0);
  compare({ kind: 'receivers' });
});

test('单精度和双精度比较保留各自的容差与边界取整', () => {
  for (const op of ['equal', 'notEqual', 'less', 'lessOrEqual', 'greater', 'greaterOrEqual'])
    for (const mode of [undefined, 'float', 'double'])
      for (const [left, right] of [
        [0, 1e-5],
        [1.00001, 1],
        [1e30, 1e30 - 1e19],
        [NaN, 4],
        [Infinity, Infinity],
        [1, -Infinity],
      ])
        compare({ kind: 'numbers', args: [left, right, op, mode] });
});

test('父标签只在斜线处分隔，集合相等忽略重复项，单次迭代保留未读项', () => {
  for (const mode of ['hasAny', 'hasAll', 'exceptAny', 'exceptAll', 'exact'])
    for (const exactPath of [true, false])
      for (const required of [
        [],
        ['A'],
        ['AA'],
        ['A/BC'],
        ['A/B', 'A/B', 'A/BC', 'A/测试'],
        ['A/测试', 'A'],
      ])
        compare({
          kind: 'tags',
          owned: ['A/B', 'A/BC', 'A/测试', 'A/B'],
          required,
          mode,
          exactPath,
        });
});

test('带权曲线的时间求逆、端点和阶梯段与 TS 一致', () => {
  for (const weightedMode of [0, 1, 2, 3]) {
    const a = {
      time: 0,
      value: 1,
      inTangent: 0,
      outTangent: -0.61,
      inWeight: 0.73,
      outWeight: 0.2,
      weightedMode,
    };
    const b = { ...a, time: 0.4, value: 0.35, inTangent: 0.17, outTangent: Infinity };
    const c = { ...a, time: 1, value: 2 };
    for (const time of [-1, 0, 0.017, 0.1, 0.39, 0.4, 0.6, 1, 1.1])
      compare({ kind: 'curve', args: [[a, b, c], time] });
  }
  compare({ kind: 'curve', args: [[], 1] }, 'time-scale curve contains no keys');
});

test('Buff 有限与无限时长、刷新容差和直接覆盖', () => {
  const ops = [
    ['set', -1],
    ['extend', 1],
    ['refresh', 1.00001],
    ['refresh', 1.00002],
    ['extend', null],
    ['set', 2],
  ];
  buff(ops);
  buff(ops, { life: { remainingDuration: 1 } });
  buff(
    [
      ['refresh', null],
      ['extend', 2],
    ],
    { life: { remainingDuration: 1 } },
  );
});

test('Buff 暂停、负时间、浮点临界、极大增量和非法时间', () => {
  for (const timePaused of [true, false]) {
    buff(
      [-1, Number.MIN_VALUE, 0.2, 0.09999, Number.MAX_VALUE].map(t => ['tick', t]),
      { life: { enabled: true, timePaused, remainingDuration: 0.3 } },
    );
  }
  buff([['tick', Number.MAX_VALUE]], { life: { enabled: true, affixSkillCastId: 0xffffffff } });
  for (const delta of [NaN, Infinity, -Infinity]) {
    buff([['tick', delta]], {}, 'buff delta time must be finite');
    buff([['tick', delta]], { life: { finished: true } });
  }
});

test('Buff 同步嵌套结束、回调禁用、扣层与不可结束分支', () => {
  for (const disableOnFinish of [true, false])
    for (const reason of ['lifetime', 'ignite', 'early', 'dispelled', 'absorbed', 'other'])
      buff(
        [
          ['finish', reason],
          ['finish', 'early'],
        ],
        { life: { enabled: true }, disableOnFinish },
      );
  for (const finishable of [true, false])
    buff([['enhance'], ['decrease', 0], ['decrease', 0.25], ['decrease', 2], ['decrease', 1]], {
      life: { enabled: true, finishable },
    });
});

test('Buff 周期补触发、无限次数、暂停首触发与同步改写剩余时间', () => {
  const timer = { intervalSeconds: 0.25, remainingSeconds: 0.25, remainingCount: -1 };
  for (const remainingCount of [-1, 0, 1, 3]) {
    buff(
      [
        ['advance', 0.24999],
        ['advance', 0.875],
      ],
      { life: { enabled: true }, timer: { ...timer, remainingCount } },
    );
  }
  buff([['tick', 0.875]], {
    life: { enabled: true, remainingDuration: 0.5 },
    timer,
    disableOnTrigger: true,
  });
  buff([['tick', 2]], {
    life: { enabled: true, timePaused: true },
    timer: { ...timer, remainingSeconds: 0 },
  });
  buff([['advance', 1]], { life: { enabled: true }, timer: { ...timer, intervalSeconds: null } });
  buff([['advance', 1]], { life: { enabled: false }, timer });
  for (const remainingSeconds of [1e-5, 1e-5 + Number.EPSILON])
    buff([['advance', 0]], { life: { enabled: true }, timer: { ...timer, remainingSeconds } });
  buff([['advance', Number.MAX_VALUE]], {
    life: { enabled: true },
    timer: { ...timer, remainingCount: 2 },
  });
});

test('周期触发直接传入 NaN 时不补发动作', () => {
  buff([['advance', NaN]], {
    life: { enabled: true },
    timer: { intervalSeconds: 0.25, remainingCount: 2 },
  });
});

test('无限触发计数按 JS 数值精度递减', () => {
  buff([['advance', 0.875]], {
    life: { enabled: true },
    timer: { intervalSeconds: 0.25, remainingCount: Number.MIN_SAFE_INTEGER },
  });
});

test('Buff 定时增长、满层暂停、增长失败重置周期', () => {
  for (const rejectGrowth of [true, false])
    buff(
      [
        ['tick', 0.875],
        ['tick', 1],
        ['decrease', 1],
        ['tick', 0.25],
      ],
      { life: { timedGrowthPeriod: 0.25, timedGrowthRemaining: 0.25 }, rejectGrowth },
    );
});

function modifier(values) {
  return {
    baseAddition: 0,
    baseMultiplier: 0,
    baseFinalAddition: 0,
    baseFinalMultiplier: 1,
    addition: 0,
    multiplier: 0,
    finalAddition: 0,
    finalMultiplier: 1,
    ...values,
  };
}

function attribute({ raw, bounds, registered, extra, filter = -1, stage = 'final' }, error) {
  const entry = value => new Map(value === undefined ? [] : [['atk', value]]);
  const state = {
    rawValues: entry(raw),
    definitions: entry(bounds),
    modifiersByAttribute: entry(registered),
  };
  compare({ kind: 'attribute', args: [state, 'atk', stage, filter, extra] }, error);
}

test('属性缺失、无边界时过滤未命中来源与拒绝生效修正', () => {
  const registered = [{ source: 2, values: modifier({ addition: 9 }) }];
  const extra = [modifier({ addition: 1 })];
  attribute({});
  attribute({ extra }, "attribute 'atk' is not defined");
  attribute({ raw: 23, registered, filter: 1 });
  attribute({ raw: 23, registered }, "attribute 'atk' requires explicit native bounds");
  attribute({ raw: 23, extra }, "attribute 'atk' requires explicit native bounds");
});

test('属性八槽聚合、额外修正、跨属性系数、三阶段上下限与浮点边界', () => {
  const registered = [
    {
      source: 1,
      values: modifier({
        baseAddition: 3.25,
        baseMultiplier: 0.4,
        baseFinalAddition: -1.5,
        baseFinalMultiplier: 1.3,
      }),
    },
    {
      source: 2,
      values: modifier({ addition: -6, multiplier: 0.5, finalAddition: 8, finalMultiplier: 1.1 }),
    },
    { source: 1, values: modifier({ baseFinalMultiplier: 0.8, finalMultiplier: 0.7 }) },
  ];
  const factors = {
    otherAttributeBaseAddition: 2,
    otherAttributeBaseFinalMultiplier: 1.5,
    otherAttributeFinalMultiplier: 0.95,
  };
  for (const stage of ['armed', 'final']) {
    const clampBeforeScaling = modifier({ baseMultiplier: -0.5, baseFinalAddition: 2 });
    for (const raw of [-100, 100])
      attribute({ raw, bounds: { minimum: 2, maximum: 7 }, extra: [clampBeforeScaling], stage });
    for (const filter of [0, 1, 2, 3])
      for (const bounds of [{}, factors, { ...factors, minimum: 5, maximum: 28 }])
        for (const extra of [
          [modifier({ baseAddition: 0.25, addition: 4 })],
          [modifier({ baseMultiplier: -2, multiplier: -3 })],
        ])
          attribute({ raw: 17, registered, bounds, stage, filter, extra });
    for (const raw of [-0, 0, Number.MIN_VALUE, Number.MAX_VALUE, NaN, Infinity, -Infinity])
      attribute({ raw, bounds: { maximum: -0 }, stage });
  }
});
