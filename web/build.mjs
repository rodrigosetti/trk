import { readFile, writeFile } from 'node:fs/promises';
import { basename } from 'node:path';
import { build } from 'esbuild';
import { compile } from 'svelte/compiler';

// No paths, timestamps, development runtime or network imports in the binary.
const result = await build({
  entryPoints: ['main.ts'],
  conditions: ['browser'],
  bundle: true,
  minify: true,
  format: 'esm',
  target: 'es2022',
  write: false,
  plugins: [{
    name: 'svelte',
    setup(builder) {
      builder.onLoad({ filter: /\.svelte$/ }, async ({ path }) => {
        const { js } = compile(await readFile(path, 'utf8'), {
          filename: basename(path), generate: 'client', discloseVersion: false,
        });
        return { contents: js.code };
      });
    },
  }],
});
const output = 'console.js';
const bytes = result.outputFiles[0].contents;
if (process.argv.includes('--check')) {
  if (!(await readFile(output)).equals(bytes)) throw new Error('Stale console.js; run npm run build');
} else {
  await writeFile(output, bytes);
}
