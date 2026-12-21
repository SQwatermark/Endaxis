// 连续组成员在同一帧提交。仅移动锚点，避开其他同帧操作及相邻技能的帧。
export function* edits(source, { input: { plan }, initial, end }) {
  const anchors = new Map();
  for (const group of plan.groups)
    for (const id of group.castIds) anchors.set(id, group.anchorCastId);
  const casts = plan.inputs.flatMap(({ frame, skills = [] }) =>
    [...new Set(skills.map(s => anchors.get(s.castId) ?? s.castId))].map(id => ({ frame, id })),
  );
  const fixed = new Map(
    source.tracks.flatMap(t => t?.skillCasts ?? []).map(c => [c.id, c.placement.startFrame]),
  );
  for (const delta of [-30, -1, 1, 30]) {
    const options = [];
    for (const [i, { frame, id }] of casts.entries()) {
      if (fixed.get(id) !== frame || frame < initial + 2 || frame > end) continue;
      const left = Math.max(initial + 1, (casts[i - 1]?.frame ?? -Infinity) + 1);
      const right = Math.min(end, (casts[i + 1]?.frame ?? Infinity) - 1);
      const next = frame + delta;
      if (Math.min(frame, next) >= left && Math.max(frame, next) <= right)
        options.push({ id, frame: next, cut: Math.min(frame, next) - 1, delta });
    }
    if (options.length)
      for (const i of new Set([0, Math.floor(options.length / 2), options.length - 1]))
        yield options[i];
  }
}

// 同一锚点可能有多种偏移。按时间取中间的样本，避免按偏移分组后总选中开场操作。
export function middleEdit(source, prepared) {
  const choices = [...edits(source, prepared)].sort((a, b) => a.cut - b.cut);
  return choices[Math.floor(choices.length / 2)];
}

// 正式参考从修改后的完整存档重算，独立于被测会话的后缀替换。
export function editedScenario(source, { id, frame }) {
  const changed = structuredClone(source);
  changed.tracks.flatMap(t => t?.skillCasts ?? []).find(c => c.id === id).placement.startFrame =
    frame;
  return changed;
}
