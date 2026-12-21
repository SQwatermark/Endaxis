import { parseArgs } from 'node:util';
import { createExamples, exampleInputs } from '../checks/examples.mjs';
import * as reference from '../compiled/aot-reference.mjs';
import { getFixtures, loadCorpus } from '../inputs.mjs';

export function options(extra) {
  return parseArgs({
    options: {
      corpus: { type: 'string' },
      manifest: { type: 'string' },
      only: { type: 'string', multiple: true },
      ...extra,
    },
  }).values;
}

export async function fixtures(opts) {
  if (opts.corpus && opts.manifest) throw Error('Choose --corpus or --manifest');
  const examples = !opts.corpus && !opts.manifest;
  if (opts.corpus) process.env.ENDAXIS_LOCAL_INPUT = opts.corpus;
  const entries = examples
    ? exampleInputs(await createExamples(reference)).map((entry, i) => ({ ...entry, i }))
    : await loadCorpus(opts.corpus, opts.manifest, reference);
  const selected = opts.only
    ? [...new Set(opts.only.flatMap(group => group.split(',')))].map(id => {
        if (!/^\d+$/.test(id) || !entries[Number(id)]) throw Error('Unknown case ' + id);
        return Number(id);
      })
    : entries.map(entry => entry.i);
  return examples ? selected.map(i => entries[i]) : getFixtures(selected, entries);
}
