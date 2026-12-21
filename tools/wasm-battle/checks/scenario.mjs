export async function scenario({ data, index, i }, host) {
  host ??= await import('../compiled/reference.mjs');
  const parsed = host.parseProjectDocument(data);
  if (!parsed.ok) throw Error('Invalid document ' + i);
  const project = parsed.value;
  const repo = host.withProjectDefinitions(
    await host.createProjectGameDataRepository(project),
    host.getProjectDefinitionLibrary(project),
  );
  const scenario = project.scenarios[index];
  if (!scenario) throw Error('Unknown scenario index ' + index + ' for input ' + i);
  const end = scenario.battle.simulationRange?.endFrame ?? scenario.battle.durationFrames;
  const svc = host.createScenarioSimulationService(repo, { reuseCheckpoint: false });
  return { name: String(i), repository: repo, svc, scenario, end };
}

export function makeEdit({ scenario }, plan) {
  const options = plan.meta.casts.slice(1);
  const eligible = options
    .map((v, index) => ({ ...v, index }))
    .filter(
      ({ frame, index }) =>
        frame > plan.initial + 2 &&
        frame + 1 < Math.min(plan.end, options[index + 1]?.frame ?? Infinity) &&
        (index === 0 || frame > options[index - 1].frame),
    );
  const op = eligible[Math.floor(eligible.length * 0.62)];
  if (!op) return;
  const changed = structuredClone(scenario);
  const cast = changed.tracks.flatMap(t => t?.skillCasts ?? []).find(v => v.id === op.id);
  if (!cast || cast.placement.startFrame !== op.frame) throw Error('Cannot identify original cast');
  const frame = op.frame + 1;
  cast.placement.startFrame = frame;
  return { changed, id: op.id, index: op.index, cut: op.frame - 2, frame };
}
