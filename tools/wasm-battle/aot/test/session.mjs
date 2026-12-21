import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { kernel as referenceKernel } from '../../compiled/kernel.mjs';
import { exact } from '../../checks/difference.mjs';
import {
  createEmptyScenario,
  prepareProject,
  projectSkillDiagnostics,
} from '../../compiled/aot-reference.mjs';
import { fixtures } from '../cases.mjs';
import { edits, editedScenario } from '../edits.mjs';
import { prepare, scenario } from '../host.mjs';
import { openKernel } from '../wire.mjs';

const wasm = new WebAssembly.Module(
  readFileSync(new URL('../../compiled/kernel.wasm', import.meta.url)),
);
const [projectiles, party, preparation] = await fixtures({});

function open(prepared) {
  return prepared.bind(openKernel(wasm, prepared.input, prepared.definitions));
}

test('空档帧继续处理按住的普攻和技能按钮，恢复到按住期间可重放同一段', async () => {
  const { repository, scenario: source } = await scenario(party);
  const { input } = prepare(repository, source, 210);
  const operatorId = input.program.operators[0].operatorId;
  const button = (kind, frame) => ({
    frame,
    skillButtonEvents: [
      { kind, operatorId, pressIndex: 2, timeUs: Math.round((frame * 1e6) / 30) },
    ],
  });
  const held = {
    ...input,
    plan: {
      groups: [],
      inputs: [
        { frame: 1, controlledOperatorId: operatorId },
        { frame: 2, attackButtonChanges: [{ kind: 'press', pressIndex: 1 }] },
        { frame: 119, attackButtonChanges: [{ kind: 'release' }] },
        button('press', 129),
        button('release', 138),
      ],
    },
  };
  const run = referenceKernel(structuredClone(held));
  const call = openKernel(wasm, held);
  const compare = command => {
    const expected = run(command);
    exact(expected, call(command));
    return expected;
  };
  compare({ kind: 'advance', frame: 16 });
  const cut = compare({ kind: 'save' });
  const full = compare({ kind: 'collect', frame: 210 });
  assert.ok(
    full.entries.some(
      entry => entry.event === 'SkillStarted' && entry.frame > 16 && entry.frame < 119,
    ),
  );
  compare({ kind: 'restore', id: cut.id });
  compare({ kind: 'release', id: cut.id });
  compare({ kind: 'collect', frame: 210 });
});

test('按项目和方案序号直接打开战斗，拒绝无效项目和越界方案', async () => {
  const { data, index } = preparation;
  await assert.rejects(prepareProject('{}', index), /Invalid document/);
  await assert.rejects(prepareProject(data, -1), /Unknown scenario index/);
  const prepared = await prepareProject(data, index);
  const { svc, scenario: source, end } = await scenario(preparation);
  assert.equal(prepared.end, end);
  exact(await svc.simulate(source, 0), open(prepared).run(0));
});

test('一次长轴请求跨过多次内部回收，期间不发布快照，也不破坏先前的切面', async () => {
  const { repository, svc, scenario: source } = await scenario(party);
  const end = 1600;
  source.battle.durationFrames = end;
  source.battle.simulationRange = { startFrame: 0, endFrame: end };
  const prepared = prepare(repository, source, end);
  const call = openKernel(wasm, prepared.input);
  const requests = [];
  const battle = prepared.bind(command => {
    requests.push(command.kind);
    return call(command);
  });
  const expected = await svc.simulate(source, end);
  const before = battle.run(35);
  const cut = battle.save();
  exact(expected, battle.run());
  assert.equal(battle.receiptPrefix, before.receiptEntries.length);
  battle.restore(cut);
  battle.advance();
  exact(expected, battle.collect());
  assert.deepEqual(requests, ['collect', 'save', 'collect', 'restore', 'advance', 'collect']);
  battle.release(cut);
});

test('改帧后的切面独立保存排程，释放父切面及重置后仍能恢复或再次改帧', async () => {
  const { repository, svc, scenario: source, end } = await scenario(party);
  const prepared = prepare(repository, source, end);
  const battle = open(prepared);
  const candidates = [...edits(source, prepared)].sort((a, b) => a.cut - b.cut);
  const first = candidates[0];
  const second = candidates.at(-1);
  assert.notEqual(first.id, second.id);
  const changed = editedScenario(source, first);
  const both = editedScenario(changed, second);

  const prefix = battle.run(first.cut).receiptEntries.length;
  const parent = battle.save();
  battle.retime(parent, first.id, first.frame);
  battle.run(second.cut);
  const branch = battle.save();
  battle.restore(parent);
  battle.release(parent);
  exact(await svc.simulate(source, end), battle.run());
  assert.equal(battle.receiptPrefix, prefix);

  battle.reset();
  battle.retime(branch, second.id, second.frame);
  exact(await svc.simulate(both, end), battle.run());
  battle.restore(branch);
  battle.release(branch);
  exact(await svc.simulate(changed, end), battle.run());
});

test('空轴以方案终点为默认上限，宿主和内核都拒绝越过预检范围', async () => {
  const { repository, svc } = await scenario(projectiles);
  const source = createEmptyScenario('empty', '空轴');
  source.battle.durationFrames = 60;
  source.battle.simulationRange = { startFrame: 10, endFrame: 30 };
  for (const end of [-1, 29.5, 61])
    assert.throws(() => prepare(repository, source, end), RangeError);
  const prepared = prepare(repository, source);
  const battle = open(prepared);
  assert.equal(prepared.end, 30);
  for (const frame of [-1, 1.5, 31]) {
    assert.throws(() => battle.advance(frame), RangeError);
    assert.throws(() => battle.run(frame), RangeError);
  }
  exact(await svc.simulate(source, 30), battle.run());
  for (const kind of ['advance', 'collect']) {
    const call = openKernel(wasm, prepared.input);
    assert.throws(() => call({ kind, frame: 31 }), /compiled battle range/);
    assert.throws(() => call({ kind, frame: 29.5 }), /compiled battle range/);
    if (kind === 'advance') assert.throws(() => call({ kind }), /candidate end frame/);
    else assert.equal(call({ kind }).receiptPrefix, 0);
  }
});

test('首帧提交前可以保存，恢复、重置和重复收集都只执行一次零帧技能', async () => {
  const { repository, svc, scenario: source } = await scenario(party);
  const battle = open(prepare(repository, source, 0));
  const expected = await svc.simulate(source, 0);
  const cut = battle.save();
  exact(expected, battle.run());
  exact(expected, battle.collect());
  assert.equal(battle.receiptPrefix, expected.receiptEntries.length);
  battle.restore(cut);
  exact(expected, battle.run());
  battle.reset();
  exact(expected, battle.run());
  assert.equal(battle.receiptPrefix, 0);
});

test('只有最近一次发布的回执可以作为增量基准，过期时完整返回', async () => {
  const { repository, scenario: source } = await scenario(projectiles);
  const call = openKernel(wasm, prepare(repository, source, 60).input);
  const base = call({ kind: 'collect', frame: 60 });
  const repeat = call({ kind: 'collect', receiptBaseId: base.id });
  assert.ok(base.entries.length > 0);
  assert.equal(repeat.receiptPrefix, base.entries.length);
  assert.deepEqual(repeat.entries, []);
  const stale = call({ kind: 'collect', receiptBaseId: base.id });
  assert.equal(stale.receiptPrefix, 0);
  exact(base.entries, stale.entries);
});

test('不同会话即使句柄编号相同也不能借用切面，释放后不可再用', async () => {
  const { repository, scenario: source } = await scenario(projectiles);
  const prepared = prepare(repository, source, 60);
  const battle = open(prepared);
  const other = open(prepared);
  const foreign = other.save();
  const own = battle.save();
  function reject(token) {
    assert.throws(() => battle.restore(token), /does not belong/);
    assert.throws(
      () => battle.retime(token, source.tracks[0].skillCasts[0].id, 12),
      /does not belong/,
    );
    assert.throws(() => battle.release(token), /does not belong/);
  }
  reject(foreign);
  battle.release(own);
  reject(own);
  other.restore(foreign);
});

test('负帧切面保留换人和闪避，改帧后继续提交极限闪避成功、受击和连携标记', async () => {
  const { repository, svc, scenario: source } = await scenario(preparation);
  const [first, second] = source.tracks;
  const owner = { scope: 'operator', trackId: second.id };
  source.markers = [
    { id: 'switch', kind: 'controlSwitch', frame: -148, owner },
    {
      id: 'dash',
      kind: 'dodge',
      frame: -14,
      owner,
      direction: 'forward',
      mode: { kind: 'perfectDodge', successDelayFrames: 3 },
    },
    { id: 'hit', kind: 'operatorHit', frame: 6, owner },
    {
      id: 'combo',
      kind: 'comboCooldownControl',
      frame: 24,
      owner: { scope: 'team' },
      mode: 'ready',
    },
  ];
  const battle = open(prepare(repository, source, 150));
  const start = battle.save();
  assert.throws(() => battle.retime(start, second.skillCasts[0].id, -148), /initial frame/);
  const reference = svc.createCombatSession(source, 150);
  reference.advanceToFrame(-13);
  const before = reference.collectResult();
  exact({ ...before, ...projectSkillDiagnostics(before.receiptEntries) }, battle.run(-13));
  const cut = battle.save();
  const original = await svc.simulate(source, 150);
  exact(original, battle.run());
  const cast = first.skillCasts.at(-1);
  battle.retime(cut, cast.id, 80);
  cast.placement.startFrame = 80;
  exact(await svc.simulate(source, 150), battle.run());
  assert.equal(battle.receiptPrefix, before.receiptEntries.length);
  battle.restore(start);
  exact(original, battle.run());
});

test('改帧跨过切人和目标切换时保留同帧顺序与已有的消耗品效果', async () => {
  const { repository, svc, scenario: source } = await scenario(party);
  const [first, second] = source.tracks;
  const enemy = source.level.enemy;
  const another = { ...structuredClone(enemy), id: 'enemy:second' };
  source.level = { kind: 'multiEnemies', enemies: [enemy, another] };
  const owner = { scope: 'operator', trackId: first.id };
  const [a, b] = repository.getConsumables();
  source.markers = [
    { id: 'a', frame: 4, kind: 'consumableUse', owner, consumableId: a.id },
    { id: 'b', frame: 110, kind: 'consumableUse', owner, consumableId: b.id },
    { id: 'target', frame: 18, kind: 'enemyTargetSwitch', enemyId: another.id },
    { id: 'first', frame: 25, kind: 'controlSwitch', owner },
    { id: 'second', frame: 25, kind: 'controlSwitch', owner: { ...owner, trackId: second.id } },
  ];
  const battle = open(prepare(repository, source, 150));
  battle.advance(14);
  const cut = battle.save();
  const cast = second.skillCasts[0];
  for (const frame of [15, 21, 25, 110]) {
    battle.retime(cut, cast.id, frame);
    cast.placement.startFrame = frame;
    exact(await svc.simulate(source, 150), battle.run());
  }
});

test('从出生前、离场中、死亡前后恢复时，多敌人的换目标和生命事件只结算一次', async () => {
  const { repository, svc, scenario: source } = await scenario(party);
  const first = source.level.enemy;
  const second = { ...structuredClone(first), id: 'enemy:second' };
  second.enemy.lifecycle = {
    spawnFrame: 18,
    presenceChanges: [
      { id: 'out', frame: 25, present: false },
      { id: 'in', frame: 40, present: true },
    ],
    deathFrame: 110,
  };
  source.level = { kind: 'multiEnemies', enemies: [first, second] };
  source.markers = [18, 40].map(frame => ({
    id: 'target:' + frame,
    frame,
    kind: 'enemyTargetSwitch',
    enemyId: second.id,
  }));
  const expected = await svc.simulate(source, 150);
  const battle = open(prepare(repository, source, 150));
  const cuts = [17, 25, 109, 110].map(frame => {
    battle.advance(frame);
    return battle.save();
  });
  for (const cut of cuts.reverse()) {
    battle.restore(cut);
    battle.release(cut);
    exact(expected, battle.run());
  }
});

test('禁用的组首仍为锚点，连续组开始后再改其他技能保留接续进度', async () => {
  const { repository, svc, scenario: source } = await scenario(party);
  const [track, ...others] = source.tracks;
  for (const other of others) other.skillCasts = [];
  const chain = track.skillCasts.slice(0, 5);
  const head = chain[0];
  head.presentation = { disabled: true };
  head.placement = { startFrame: 7 };
  for (let i = 1; i < chain.length; i++) chain[i].placement = { afterCastId: chain[i - 1].id };
  const last = track.skillCasts.at(-1);
  last.placement = { startFrame: 180 };
  track.skillCasts = [...chain, last];
  const prepared = prepare(repository, source, 250);
  assert.ok([...edits(source, prepared)].some(edit => edit.id === head.id));
  const battle = open(prepared);
  battle.advance(5);
  const before = battle.save();
  assert.throws(() => battle.retime(before, chain[1].id, 8), /group anchor/);
  assert.throws(() => battle.retime(before, head.id, 5), RangeError);
  battle.retime(before, head.id, 8);
  battle.advance(20);
  const during = battle.save();
  assert.throws(() => battle.retime(during, head.id, 30), RangeError);
  battle.retime(during, last.id, 200);
  const original = await svc.simulate(source, 250);
  head.placement.startFrame = 8;
  last.placement.startFrame = 200;
  exact(await svc.simulate(source, 250), battle.run());
  battle.restore(before);
  exact(original, battle.run());
});

async function customBattle() {
  const example = await scenario(projectiles);
  const track = example.scenario.tracks[0];
  const operator = example.repository.getOperator(track.operator.operatorSlug);
  const cast = track.skillCasts[0];
  const skill = structuredClone(operator.skills.find(s => s.key === cast.source.skillKey));
  cast.customDefinition = skill;
  return { ...example, cast, skill };
}

test('自定义程序随切面改帧，外部编辑不能改写切面保存时的方案', async () => {
  const { repository, svc, scenario: source, cast, skill } = await customBattle();
  skill.scheduledSequences = [];
  skill.timelineBlockFrames = 1;
  skill.naturalDurationFrames = 1;
  const battle = open(prepare(repository, source, 240));
  battle.advance(3);
  const cut = battle.save();
  exact(await svc.simulate(source, 240), battle.run());
  const changed = structuredClone(source);
  changed.tracks[0].skillCasts[0].placement.startFrame = 14;
  source.tracks[0].skillCasts[1].placement.startFrame = 130;
  battle.retime(cut, cast.id, 14);
  exact(await svc.simulate(changed, 240), battle.run());
});

test('不支持的动作移入模拟范围时重新预检，失败不污染当前分支', async () => {
  const { repository, svc, scenario: source, cast, skill } = await customBattle();
  const first = skill.scheduledSequences[0];
  skill.actionGraph.main.nodes[first.sequence.$sequence].action = {
    kind: 'applyPhysicalInfliction',
    parameters: { type: 'knockDown', isExtra: true, targetFilter: 'skipAll' },
  };
  const trigger = cast.placement.startFrame + first.startFrame;
  const unsupported = { name: 'StandardPlayerDamageCompatibilityError' };
  await assert.rejects(svc.simulate(source, trigger), unsupported);
  assert.throws(() => prepare(repository, source, trigger), unsupported);
  const battle = open(prepare(repository, source, trigger - 1));
  const cut = battle.save();
  assert.throws(() => battle.retime(cut, cast.id, cast.placement.startFrame - 1), unsupported);
  exact(await svc.simulate(source, trigger - 1), battle.run());
});
