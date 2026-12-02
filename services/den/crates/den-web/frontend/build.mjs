// Bundle the live editor into den-web's embedded assets. ponytail: esbuild only; no dev server.
// OUT_DIR overrides the destination (the Dockerfile builds into a scratch dir and copies it in).
import { build } from 'esbuild';
import { cpSync, rmSync } from 'node:fs';
import { resolve } from 'node:path';

const out = resolve(process.env.OUT_DIR ?? '../src/assets/cabinet-editor');
rmSync(out, { recursive: true, force: true });
await build({
  entryPoints: ['src/main.js'],
  bundle: true,
  splitting: true, // Mermaid is a lazily loaded chunk, fetched only for pages that use it
  format: 'esm',
  outdir: out,
  minify: true,
  target: ['es2022'],
  define: { 'process.env.NODE_ENV': '"production"' },
  logLevel: 'warning',
});
cpSync('src/editor.css', resolve(out, 'editor.css'));
console.log(`built ${out}`);
