// Phase 6 checks 7 (bundle/runtime) and 9 (licensing), from what actually ships. Run: node scripts/report.mjs
// ponytail: license = package.json "license" field of every package esbuild bundled; not a legal review.
import { execSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';

const meta = JSON.parse(readFileSync('dist/meta.json', 'utf8'));
const kb = (n) => `${(n / 1024).toFixed(0)} KiB`;
const gz = (f) => gzipSync(readFileSync(f)).length;

// --- check 7: size ---
const outs = Object.entries(meta.outputs).filter(([f]) => f.endsWith('.js'));
const entry = outs.find(([, o]) => o.entryPoint)[0];
const initial = new Set();
const visit = (f) => {
  if (initial.has(f)) return;
  initial.add(f);
  for (const i of meta.outputs[f].imports) if (i.kind === 'import-statement' && meta.outputs[i.path]) visit(i.path);
};
visit(entry);
const sum = (files, fn) => [...files].reduce((n, f) => n + fn(f), 0);
const all = outs.map(([f]) => f);
console.log('== bundle (check 7) ==');
console.log(`initial JS (entry + static imports): ${initial.size} files, ${kb(sum(initial, (f) => meta.outputs[f].bytes))} raw, ${kb(sum(initial, gz))} gzip`);
console.log(`all JS chunks (precached for offline): ${all.length} files, ${kb(sum(all, (f) => meta.outputs[f].bytes))} raw, ${kb(sum(all, gz))} gzip`);
const largest = outs.sort((a, b) => b[1].bytes - a[1].bytes).slice(0, 5);
for (const [f, o] of largest) console.log(`  ${kb(o.bytes).padStart(9)}  ${f}${initial.has(f) ? '  (initial)' : ''}`);

// --- packages actually bundled ---
// khroma ships an MIT LICENSE file but omits the manifest field (checked by hand 2026-12-01).
const MANIFEST_GAPS = { khroma: 'MIT' };
const pkgs = new Map();
for (const f of Object.keys(meta.inputs)) {
  const m = f.match(/node_modules\/((?:@[^/]+\/)?[^/]+)\//);
  if (m && !pkgs.has(m[1])) {
    let j = {};
    try {
      j = JSON.parse(readFileSync(`node_modules/${m[1]}/package.json`, 'utf8'));
    } catch {}
    pkgs.set(m[1], MANIFEST_GAPS[m[1]] ?? (typeof j.license === 'string' ? j.license : (j.license?.type ?? JSON.stringify(j.licenses ?? 'UNKNOWN'))));
  }
}
const names = [...pkgs.keys()];
const bad = names.filter((n) => /^(react|react-dom|preact)$/.test(n));
console.log(`React/Preact in shipped bundle: ${bad.length ? 'YES ' + bad : 'no'}`);
console.log(`bundled packages: ${names.length}`);

// --- check 9: licenses ---
const byLicense = new Map();
for (const [n, l] of pkgs) byLicense.set(l, [...(byLicense.get(l) ?? []), n]);
console.log('\n== JS licenses of shipped packages (check 9) ==');
for (const [l, ns] of [...byLicense].sort((a, b) => b[1].length - a[1].length)) {
  console.log(`${String(ns.length).padStart(4)}  ${l}${ns.length <= 4 ? '  ' + ns.join(', ') : ''}`);
}
// An SPDX OR with a permissive branch (dompurify: MPL-2.0 OR Apache-2.0) lets us elect the permissive one.
const permissive = /^[(]?(MIT|ISC|BSD-[23]-Clause|Apache-2\.0|0BSD|Unlicense)\b/;
const copyleft = [...byLicense].filter(([l]) => !(permissive.test(l) || (/ OR /.test(l) && /(MIT|Apache-2\.0|BSD|ISC)/.test(l))) || /AGPL|SSPL|BUSL|UNKNOWN|UNLICENSED/i.test(l));
console.log(copyleft.length ? `REVIEW: ${copyleft.map(([l, ns]) => `${l}: ${ns.join(', ')}`).join('; ')}` : 'no GPL/AGPL/MPL/BUSL/unknown licenses');

console.log('\n== Rust licenses (server, normal deps) ==');
const tree = execSync("cargo tree -e normal --prefix none -f '{l}' --manifest-path ../server/Cargo.toml", { encoding: 'utf8' });
const rust = new Map();
for (const l of tree.split('\n').filter(Boolean)) rust.set(l, (rust.get(l) ?? 0) + 1);
for (const [l, n] of [...rust].sort((a, b) => b[1] - a[1])) console.log(`${String(n).padStart(4)}  ${l}`);
const rbad = [...rust.keys()].filter((l) => /GPL|AGPL|SSPL|BUSL/i.test(l) && !/OR/i.test(l));
console.log(rbad.length ? `REVIEW: ${rbad.join('; ')}` : 'no GPL/AGPL-only Rust licenses');
