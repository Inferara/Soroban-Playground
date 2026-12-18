// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {
  textFromBytes, skippedFilesMessage, KEPT_DOTFILES, leftOutPart, leftOutMessage, workspaceFilesFromZip, nameForImportedPath, nameForImportedUrl, modulesOfRustFile, projectFromImportedFiles,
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

const zip = (files) => Object.fromEntries(Object.entries(files)
  .map(([path, content]) => [path, typeof content === 'string' ? new TextEncoder().encode(content) : content]));

test('of the dotfiles, only the ones the server knows come in', () => {
  const server = fs.readFileSync(path.join(__dirname, '../../src/docker.rs'), 'utf8');
  const list = /const SKIPPED_DOTFILES: &\[&str\] = &\[([^\]]*)\]/.exec(server)[1];
  assert.deepEqual(KEPT_DOTFILES, list.split(',').map((name) => name.trim().replace(/"/g, '')));

  for (const ok of ['.gitignore', 'a/b/.gitattributes', '.editorconfig', 'src/lib.rs', 'a.b/c.rs', '']) assert.equal(leftOutPart(ok), '', ok);
  assert.equal(leftOutPart('.env'), '.env');
  assert.equal(leftOutPart('.cargo/config.toml'), '.cargo/');
  assert.equal(leftOutPart('a/.cargo/config.toml'), 'a/.cargo/');
  assert.equal(leftOutPart('.git/'), '.git/');
  assert.equal(leftOutPart('.cargo/.gitignore'), '.cargo/');
  assert.equal(leftOutPart('.gitignore/x'), '.gitignore/');
  assert.equal(leftOutPart(' .env'), '.env', 'a workspace trims its paths');
});

test('what was left out is said once', () => {
  assert.equal(leftOutMessage([]), '');
  assert.equal(leftOutMessage(['.DS_Store', 'src/.DS_Store']), '');
  assert.match(leftOutMessage(['.github/', '.env', '.github/', '.DS_Store']), /^Left out: \.env, \.github\/\. .* \.gitignore, \.gitattributes and \.editorconfig can/);
  assert.match(leftOutMessage(['.a', '.b', '.c', '.d', '.e']), /^Left out: \.a, \.b, \.c and 2 more\./);
});

test('a ZIP gives the same workspace with and without a top folder', () => {
  const project = {
    'Cargo.toml': 'mine', 'src/lib.rs': 'x', 'src/.gitignore': 'y', '.gitignore': '/target', 'Cargo.lock': 'lock',
    '.env': 'secret', '.cargo/config.toml': 'bad', 'a/.cargo/config.toml': 'bad', 'logo.png': Uint8Array.from([0x89, 0x50, 0]),
  };
  const inFolder = (folder) => Object.fromEntries(Object.entries(project).map(([name, content]) => [`${folder}/${name}`, content]));
  const want = { 'Cargo.toml': 'mine', 'src/lib.rs': 'x', 'src/.gitignore': 'y', '.gitignore': '/target' };
  for (const entries of [
    project,
    inFolder('project'),
    inFolder('My project (1)'),
    inFolder('.project'),
    Object.fromEntries(Object.entries(inFolder('project')).map(([name, content]) => [name.replace(/\//g, '\\'), content])),
    { 'project/': new Uint8Array(0), ...inFolder('project'), '.DS_Store': 'x', '__MACOSX/project/._Cargo.toml': 'x' },
  ]) {
    const { files, notText, leftOut } = workspaceFilesFromZip(zip(entries));
    assert.deepEqual(files, want);
    assert.equal(notText.length, 1);
    assert.deepEqual(leftOut.filter((name) => name !== '.DS_Store'), ['.env', '.cargo/', 'a/.cargo/']);
  }
});

test("a ZIP's dotfiles beside the project's folder", () => {
  const beside = { '.gitignore': 'outer', '.github/workflows/ci.yml': 'on: push', 'token/Cargo.toml': 'mine', 'token/src/lib.rs': 'x' };
  assert.deepEqual(workspaceFilesFromZip(zip(beside)), {
    files: { '.gitignore': 'outer', 'Cargo.toml': 'mine', 'src/lib.rs': 'x' }, notText: [], leftOut: ['.github/'],
  });
  for (const entries of [{ ...beside, 'token/.gitignore': 'own' }, { 'token/.gitignore': 'own', ...beside }]) {
    assert.equal(workspaceFilesFromZip(zip(entries)).files['.gitignore'], 'own');
  }
  assert.deepEqual(workspaceFilesFromZip({}), { files: {}, notText: [], leftOut: [] });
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
