import { build } from 'vite';
import path from 'node:path';

const dir = import.meta.dirname;

export async function bundle(id, { adjust, extra = '', map = false } = {}) {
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
            "export { createScenarioSimulationService } from '/src/application/simulation/createScenarioSimulationService';",
            extra,
          ].join('\n');
        },
        transform(source, file) {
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
