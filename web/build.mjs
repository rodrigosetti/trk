import { createHash } from 'node:crypto';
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
// https://release.files.ghostty.org/libghostty-vt/1.1.0/ghostty-vt-1.1.0-small.wasm
const wasm = await readFile('vendor/ghostty-vt-1.1.0-small.wasm');
const digest = createHash('sha256').update(wasm).digest();
if (digest.toString('hex') !== '88a0576be140e0e2202b8308973f72dc4a218a0802f3223593fadcb816a2101b') {
  throw new Error('Unexpected libghostty-vt binary');
}
const worker = await build({
  entryPoints: ['terminal-worker.ts'], target: 'es2022', format: 'esm',
  bundle: true, minify: true, write: false,
  define: { VT_INTEGRITY: JSON.stringify('sha256-' + digest.toString('base64')) },
  banner: { js: `/* libghostty-vt 1.1.0\n${await readFile('vendor/ghostty-LICENSE', 'utf8')}*/` },
});
for (const [output, build] of [['console.js', result], ['terminal-worker.js', worker]]) {
  const bytes = build.outputFiles[0].contents;
  if (process.argv.includes('--check')) {
    if (!(await readFile(output)).equals(bytes)) throw new Error(`Stale ${output}; run npm run build`);
  } else {
    await writeFile(output, bytes);
  }
}
