// Moves every inline script of the built docs into a file of its own, so the docs run under a
// Content-Security-Policy that allows scripts from this server only (src/csp.rs), like the IDE.
// Starlight writes a few small inline scripts into every page (the theme before first paint,
// the sidebar state, the search dialog, ...). Each one becomes dist/_scripts/<hash>.js and the
// tag becomes <script src="/docs/_scripts/<hash>.js"> with its other attributes kept: a classic
// script still blocks and runs in place, a module still runs deferred, so nothing changes in
// how they run. Runs after `astro build` (npm run build).
//
// Usage: node scripts/external-scripts.mjs [dist directory] [base path]
import { createHash } from 'node:crypto';
import { mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const dist = process.argv[2] || 'dist';
const base = (process.argv[3] || '/docs').replace(/\/$/, '');
const outDir = join(dist, '_scripts');

// Script types a browser runs; any other type (JSON data, for example) is left in place.
const RUNNABLE = /^(|module|text\/javascript|application\/javascript)$/i;

function pages(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return pages(path);
    return name.endsWith('.html') ? [path] : [];
  });
}

mkdirSync(outDir, { recursive: true });
const written = new Set();
let moved = 0;
for (const page of pages(dist)) {
  const html = readFileSync(page, 'utf8');
  const rewritten = html.replace(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi, (tag, attributes, body) => {
    if (/\bsrc\s*=/i.test(attributes)) return tag;
    const type = (attributes.match(/\btype\s*=\s*["']?([^"'\s>]*)/i) || [])[1] || '';
    if (!RUNNABLE.test(type)) return tag;
    if (!body.trim()) return '';
    const name = `${createHash('sha256').update(body).digest('hex').slice(0, 20)}.js`;
    if (!written.has(name)) {
      writeFileSync(join(outDir, name), body);
      written.add(name);
    }
    moved += 1;
    return `<script${attributes} src="${base}/_scripts/${name}"></script>`;
  });
  if (/<script\b(?![^>]*\bsrc\s*=)[^>]*>\s*\S/i.test(rewritten.replace(/<script\b[^>]*type\s*=\s*["']?application\/(ld\+)?json[\s\S]*?<\/script>/gi, ''))) {
    throw new Error(`${page} still has an inline script`);
  }
  if (/\son[a-z]+\s*=\s*["']/i.test(rewritten.replace(/<script[\s\S]*?<\/script>/gi, ''))) {
    throw new Error(`${page} has an inline event handler, which the docs' policy would block`);
  }
  writeFileSync(page, rewritten);
}
console.log(`moved ${moved} inline scripts into ${written.size} files under ${outDir}`);
