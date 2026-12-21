import { build } from 'vite';
import path from 'node:path';

const dir = import.meta.dirname;
export function edit(source, find, replacement) {
  const idx = source.indexOf(find);
  if (idx < 0 || source.indexOf(find, idx + 1) >= 0)
    throw Error('Unexpected integration point: ' + find);
  return source.slice(0, idx) + replacement + source.slice(idx + find.length);
}

export async function bundle(
  id,
  {
    adjust,
    application,
    extra = '',
    root = '/src/application/simulation/createScenarioSimulationService',
    map = false,
  } = {},
) {
  const entry = 'measure-entry';
  await build({
    configFile: false,
    root: process.cwd(),
    logLevel: 'error',
    plugins: [
      {
        name: 'combat-lab',
        enforce: 'pre',
        resolveId(name) {
          if (name === entry || name.endsWith('/' + entry) || name.endsWith('\\' + entry))
            return '\0' + entry;
        },
        load(name) {
          if (name !== '\0' + entry) return;
          return [
            "export { parseProjectDocument } from '/src/core/project/serialization';",
            "export { createProjectGameDataRepository } from '/src/data/projectGameDataRepository';",
            "export { getProjectDefinitionLibrary, withProjectDefinitions } from '/src/core/project/projectDefinitionLibrary';",
            "export { createScenarioSimulationService } from '" + root + "';",
            extra,
          ].join('\n');
        },
        transform(source, file) {
          if (
            application &&
            file.endsWith('/src/application/simulation/scenarioSimulationService.ts')
          )
            return { code: application(source.replaceAll('\r\n', '\n')), map: null };
          if (!adjust || !file.includes('/src/core/')) return;
          const code = adjust(
            source.replaceAll('\r\n', '\n'),
            file.split('/src/core/')[1].replace(/^combat\//, ''),
          );
          return code ? { code, map: null } : undefined;
        },
      },
    ],
    build: {
      ssr: entry,
      target: 'es2023',
      emptyOutDir: false,
      copyPublicDir: false,
      minify: false,
      outDir: path.join(dir, 'compiled'),
      sourcemap: map,
      rollupOptions: { output: { entryFileNames: id + '.mjs', inlineDynamicImports: true } },
    },
  });
}
