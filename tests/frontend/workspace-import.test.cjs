// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  textFromBytes, skippedFilesMessage, nameForImportedPath, nameForImportedUrl, modulesOfRustFile, projectFromImportedFiles,
} = require('../../frontend/js/workspace-import.js');

const template = { 'Cargo.toml': 'cargo', 'src/lib.rs': 'mod test;', 'src/test.rs': 'use crate::ExampleContract;' };

test('only text is text', () => {
  assert.equal(textFromBytes(new TextEncoder().encode('// héllo 世界')), '// héllo 世界');
  assert.equal(textFromBytes(new Uint8Array(0)), '');
  assert.equal(textFromBytes(Uint8Array.from([0x50, 0x4b, 3, 4, 0, 0])), null); // a ZIP file
  assert.equal(textFromBytes(Uint8Array.from([0x89, 0x50, 0x4e, 0x47])), null); // a PNG's first bytes
});

test('what was skipped', () => {
  assert.equal(skippedFilesMessage([]), '');
  assert.equal(skippedFilesMessage(['a.png']), "a.png isn't a text file, so it wasn't added.");
  assert.match(skippedFilesMessage(['a.ZIP']), /Use "Upload ZIP"/);
  assert.match(skippedFilesMessage(['a', 'b', 'c', 'd']), /^4 files .*: a, b, c…\.$/);
});

test('workspace names', () => {
  assert.equal(nameForImportedPath('increment/src/lib.rs'), 'increment');
  assert.equal(nameForImportedPath('contracts/token/src'), 'token');
  assert.equal(nameForImportedPath('counter.rs'), 'counter');
  assert.equal(nameForImportedPath('src/lib.rs'), '');
  assert.equal(nameForImportedUrl('https://raw.githubusercontent.com/me/repo/refs/heads/main/src/lib.rs'), 'repo');
  assert.equal(nameForImportedUrl('https://raw.githubusercontent.com/me/repo/main/vault/src/lib.rs'), 'vault');
  assert.equal(nameForImportedUrl('https://gist.githubusercontent.com/me/0123abcd/raw'), '');
  assert.equal(nameForImportedUrl('https://example.com/my%20token.rs?x=1'), 'my token');
});

test('modules in files of their own', () => {
  assert.deepEqual(modulesOfRustFile('#[cfg(test)]\nmod test;\npub mod a;\npub(crate) mod b;\nmod c { }\n// mod d;'), ['test', 'a', 'b']);
});

test('one shared file is the contract, once, without the template tests', () => {
  assert.deepEqual(projectFromImportedFiles({ 'lib.rs': 'fn a() {}' }, template, 'lib.rs'), { 'Cargo.toml': 'cargo', 'src/lib.rs': 'fn a() {}' });
  assert.deepEqual(projectFromImportedFiles({ 'counter.rs': 'x' }, template, 'counter.rs'), { 'Cargo.toml': 'cargo', 'src/lib.rs': 'x' });
});

test('a file that names tests it came without still compiles', () => {
  const project = projectFromImportedFiles({ 'lib.rs': '#[cfg(test)]\nmod test;' }, template, 'lib.rs');
  assert.deepEqual(Object.keys(project), ['Cargo.toml', 'src/lib.rs', 'src/test.rs']);
  assert.doesNotMatch(project['src/test.rs'], /ExampleContract/);
});

test('its own tests come along', () => {
  const imported = { 'lib.rs': 'mod test;', 'test.rs': 'own' };
  assert.deepEqual(projectFromImportedFiles(imported, template, 'lib.rs'), { 'Cargo.toml': 'cargo', 'src/lib.rs': 'mod test;', 'src/test.rs': 'own' });
  assert.equal(projectFromImportedFiles({ 'src/lib.rs': 'mod test;', 'src/test.rs': 'own' }, template, 'src/lib.rs')['src/test.rs'], 'own');
});

test('a project stays as it is', () => {
  const imported = { 'Cargo.toml': 'mine', 'contracts/a/src/lib.rs': 'x' };
  assert.deepEqual(projectFromImportedFiles(imported, template, 'contracts/a/src/lib.rs'), imported);
});
