// Writes the third-party notices for stellar-sdk.min.js, which bundles other packages into one
// file (feaxios, bignumber.js, buffer, the noble libraries and more). The bundle's source map
// names each of them; their licence texts come from the copies npm installed next to the SDK.
// Fails if a bundled package isn't installed or has neither a licence file nor a licence field,
// so a new SDK version can't drop a notice without anyone noticing.
//
// Usage: node scripts/stellar-sdk-notices.cjs <node_modules dir> <output file>
'use strict';
const fs = require('fs');
const path = require('path');

const [modules, output] = process.argv.slice(2);
if (!modules || !output) {
  console.error('usage: stellar-sdk-notices.cjs <node_modules dir> <output file>');
  process.exit(2);
}

const sdk = path.join(modules, '@stellar', 'stellar-sdk');
const map = JSON.parse(fs.readFileSync(path.join(sdk, 'dist', 'stellar-sdk.min.js.map'), 'utf8'));

// "../node_modules/.pnpm/bignumber.js@11.1.1/node_modules/bignumber.js/dist/bignumber.mjs"
const bundled = new Map();
for (const source of map.sources) {
  const at = source.lastIndexOf('node_modules/');
  if (at < 0) continue;
  const parts = source.slice(at + 'node_modules/'.length).split('/');
  const name = parts[0].startsWith('@') ? `${parts[0]}/${parts[1]}` : parts[0];
  const pnpm = source.match(/\.pnpm\/([^/]+)\//);
  const version = pnpm ? pnpm[1].slice(pnpm[1].lastIndexOf('@') + 1) : '';
  bundled.set(name, version);
}
if (bundled.size === 0) {
  console.error('the SDK source map names no bundled packages; has its layout changed?');
  process.exit(1);
}

const sections = [];
const problems = [];
for (const [name, bundledVersion] of [...bundled].sort(([a], [b]) => a.localeCompare(b))) {
  const dir = path.join(modules, ...name.split('/'));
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
  const heading = `${name} ${bundledVersion || pkg.version}${licenceField ? ` (${licenceField})` : ''}`;
  const text = licenceFile
    ? fs.readFileSync(path.join(dir, licenceFile), 'utf8').trim()
    : `Licensed under ${licenceField}; the package ships no licence text.`;
  sections.push(`${heading}\n${'-'.repeat(heading.length)}\n\n${text}\n`);
}
if (problems.length) {
  console.error(`stellar-sdk.min.js notices incomplete:\n  ${problems.join('\n  ')}`);
  process.exit(1);
}

const sdkPkg = JSON.parse(fs.readFileSync(path.join(sdk, 'package.json'), 'utf8'));
fs.writeFileSync(
  output,
  `Third-party software bundled in stellar-sdk.min.js (@stellar/stellar-sdk ${sdkPkg.version}).\n` +
    'The SDK itself is under the licence in LICENSE next to this file.\n\n' +
    sections.join('\n'),
);
console.log(`wrote notices for ${sections.length} bundled packages to ${output}`);
