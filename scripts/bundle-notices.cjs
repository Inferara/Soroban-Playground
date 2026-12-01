// Writes the third-party notices for a JavaScript bundle that puts many packages into one
// file (stellar-sdk.min.js, the wallet kit). The bundle's source map names each package it
// contains; their licence texts come from the copies npm installed. Fails if a bundled package
// isn't installed or has neither a licence file nor a licence field, so a new version can't
// drop a notice without anyone noticing.
//
// Each entry also names the exact package it came from (the "resolved" address in the
// package-lock.json next to the node_modules directory), so the source of every bundled
// version can be fetched; for copyleft packages that is the source offer.
//
// A package with no licence file of its own gets its licence's text from the licence texts
// directory (<SPDX id>.txt, frontend/vendor-src/licences), or the standard MIT text for MIT.
// Without either, the notices would be incomplete, so the script fails.
//
// Usage: node scripts/bundle-notices.cjs <source map> <node_modules dir> <output file> <bundle name> [licence texts dir]
'use strict';
const fs = require('fs');
const path = require('path');

const [mapFile, modules, output, bundleName, licenceTexts] = process.argv.slice(2);
if (!mapFile || !modules || !output || !bundleName) {
  console.error('usage: bundle-notices.cjs <source map> <node_modules dir> <output file> <bundle name>');
  process.exit(2);
}

const map = JSON.parse(fs.readFileSync(mapFile, 'utf8'));
const lockRoot = path.dirname(path.resolve(modules));
const lockFile = path.join(lockRoot, 'package-lock.json');
const lock = fs.existsSync(lockFile) ? JSON.parse(fs.readFileSync(lockFile, 'utf8')).packages || {} : {};
const mapDir = path.dirname(path.resolve(mapFile));

// Each source is a path like
//   ../node_modules/.pnpm/bignumber.js@11.1.1/node_modules/bignumber.js/dist/bignumber.mjs
//   ../node_modules/@stellar/freighter-api/node_modules/buffer/index.js
// The package is the one after the last node_modules/. Its installed copy is that exact
// directory when it exists (nested copies included), else <node_modules dir>/<name>. The
// version is the one in a pnpm path, else the installed package's.
const bundled = new Map();
for (const source of (map.sources || []).map((s) => (map.sourceRoot || '') + s)) {
  const at = source.lastIndexOf('node_modules/');
  if (at < 0) continue;
  const parts = source.slice(at + 'node_modules/'.length).split('/');
  const name = parts[0].startsWith('@') ? `${parts[0]}/${parts[1]}` : parts[0];
  const nested = path.resolve(mapDir, source.slice(0, at + 'node_modules/'.length) + name);
  const dir = fs.existsSync(path.join(nested, 'package.json')) ? nested : path.resolve(modules, ...name.split('/'));
  const pnpm = source.match(/\.pnpm\/([^/]+)\//);
  let version = pnpm ? pnpm[1].slice(pnpm[1].lastIndexOf('@') + 1) : '';
  if (!version && fs.existsSync(path.join(dir, 'package.json'))) {
    version = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')).version || '';
  }
  bundled.set(`${name}@${version}`, { name, version, dir });
}
if (bundled.size === 0) {
  console.error(`the source map of ${bundleName} names no bundled packages; has its layout changed?`);
  process.exit(1);
}

// A package that names its licence but ships no text for it: the copyright line comes from
// its author field, and for MIT the standard licence text follows.
const MIT_TEXT = `Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

// The licence text for a package without a licence file, or null if there is none to give.
function licenceWithoutFile(pkg, licenceField) {
  const author = typeof pkg.author === 'string' ? pkg.author : pkg.author?.name;
  const copyright = author ? `Copyright (c) ${author}` : "Copyright (c) the package's authors";
  const lines = [`The package ships no licence file; its package.json names the ${licenceField} licence.`, '', copyright];
  if (licenceField === 'MIT') {
    lines.push('', MIT_TEXT);
  } else {
    if (!licenceTexts || !/^[A-Za-z0-9.+-]+$/.test(licenceField)) return null;
    const textFile = path.join(licenceTexts, `${licenceField}.txt`);
    if (!fs.existsSync(textFile)) return null;
    lines.push('', fs.readFileSync(textFile, 'utf8').trim());
  }
  return lines.join('\n');
}

// Where npm fetched this exact version from, when the lockfile records it.
function sourceOf(dir, version) {
  const entry = lock[path.relative(lockRoot, dir).split(path.sep).join('/')];
  return entry && entry.version === version && entry.resolved ? entry.resolved : null;
}

const sections = [];
const problems = [];
for (const { name, version, dir } of [...bundled.values()].sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`))) {
  if (!fs.existsSync(path.join(dir, 'package.json'))) {
    problems.push(`${name}: not installed`);
    continue;
  }
  const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
  const licenceFile = fs.readdirSync(dir).find((file) => /^(licen[cs]e|copying)(\.(md|txt))?$/i.test(file));
  const licenceField = typeof pkg.license === 'string' ? pkg.license : '';
  if (!licenceFile && !licenceField) {
    problems.push(`${name}: no licence file and no licence field`);
    continue;
  }
  const heading = `${name} ${version || pkg.version}${licenceField ? ` (${licenceField})` : ''}`;
  const text = licenceFile
    ? fs.readFileSync(path.join(dir, licenceFile), 'utf8').trim()
    : licenceWithoutFile(pkg, licenceField);
  if (text === null) {
    problems.push(`${name}: no licence file, and no text for ${licenceField} in the licence texts directory`);
    continue;
  }
  const source = sourceOf(dir, version || pkg.version);
  sections.push(`${heading}\n${'-'.repeat(heading.length)}\n${source ? `Source: ${source}\n` : ''}\n${text}\n`);
}
if (problems.length) {
  console.error(`${bundleName} notices incomplete:\n  ${problems.join('\n  ')}`);
  process.exit(1);
}

fs.writeFileSync(
  output,
  `Third-party software bundled in ${bundleName}.\n` +
    'The licence of the bundle\'s own package, where it has one, is in the LICENSE next to this file.\n' +
    'A "Source" line names the exact published package that version was built from; its source code\n' +
    'is available there. The build inputs are in frontend/vendor-src of\n' +
    'https://github.com/Inferara/Soroban-Playground.\n\n' +
    sections.join('\n'),
);
console.log(`wrote notices for ${sections.length} bundled packages to ${output}`);
