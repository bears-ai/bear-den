// Bundle the spike client. ponytail: esbuild only; no framework, no dev server.
import { build } from 'esbuild';
import { cpSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';

rmSync('dist', { recursive: true, force: true });
mkdirSync('dist/assets', { recursive: true });
const result = await build({
  entryPoints: ['src/main.js'],
  bundle: true,
  splitting: true,
  format: 'esm',
  outdir: 'dist/assets',
  minify: true,
  metafile: true,
  target: ['es2022'],
  define: { 'process.env.NODE_ENV': '"production"' },
  logLevel: 'warning',
});
writeFileSync('dist/meta.json', JSON.stringify(result.metafile));
for (const f of ['index.html', 'styles.css', 'manifest.webmanifest']) cpSync(join('src', f), join('dist', f));
writeFileSync('dist/sw.js', readFileSync('src/sw.js', 'utf8').replace('__BUILD__', String(Date.now())));

const files = [];
const walk = (d) => {
  for (const n of readdirSync(d)) {
    const p = join(d, n);
    statSync(p).isDirectory() ? walk(p) : files.push('/' + p.slice('dist/'.length));
  }
};
walk('dist');
writeFileSync('dist/precache.json', JSON.stringify(['/', ...files.filter((f) => !f.endsWith('meta.json'))]));
console.log(`built ${files.length} files`);
