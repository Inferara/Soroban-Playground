// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const script = (name) => fs.readFileSync(path.join(__dirname, '../../frontend/js', name), 'utf8');

// One project, brought in by every way there is. All of them must give the same workspace.
const PROJECT = {
  'Cargo.toml': '[package]\n', 'src/lib.rs': 'x', '.gitignore': '/target\n/bin/\n', '.gitattributes': '* text=auto\n',
  '.editorconfig': 'root = true\n', 'src/.gitignore': '*.bk\n', '.env': 'SECRET=1\n', '.env.example': 'SECRET=\n',
  '.cargo/config.toml': '[build]\n', 'a/.cargo/config.toml': '[build]\n', '.github/workflows/ci.yml': 'on: push\n',
  '.git/refs/heads/a branch': 'ref\n', '.DS_Store': 'x', ' .netrc': 'SECRET=1\n',
};
const WORKSPACE = ['Cargo.toml', 'src/lib.rs', '.gitignore', '.gitattributes', '.editorconfig', 'src/.gitignore'].sort();

// The import scripts with a page of stand-ins. `result` is what ends up in a workspace.
function page({ fetch, zip } = {}) {
  const result = { files: null, status: '' };
  const context = vm.createContext({
    console, URL, TextDecoder, Uint8Array, fetch,
    window: { fflate: { unzipSync: () => zip } },
  });
  for (const name of ['workspaces.js', 'github-publish.js', 'workspace-import.js', 'network-settings.js']) {
    // network-settings.js sets up the network selectors first, which needs the whole page.
    const code = script(name);
    const start = name === 'network-settings.js' ? code.indexOf('function setShareStatus') : 0;
    assert.ok(start >= 0);
    vm.runInContext(code.slice(start), context, { filename: name });
  }
  Object.assign(context, {
    setWorkspaceStatus: (status) => { result.status = status; },
    mergeFilesIntoActiveWorkspace: (files) => { result.files = { ...files }; },
    createWorkspace: async (name, files) => { result.files = { ...files }; },
  });
  return { context, result };
}

const read = [];
const file = (name, content, webkitRelativePath = '') => ({
  name, webkitRelativePath,
  arrayBuffer: async () => { read.push(webkitRelativePath || name); return new TextEncoder().encode(content).buffer; },
});
const picked = (folder) => Object.entries(PROJECT).map(([name, content]) => file(name.split('/').pop(), content, `${folder}/${name}`));

// What a browser gives for dropped files and folders.
function dropped(paths, prefix = '') {
  const names = [...new Set(Object.keys(paths).filter((name) => name.startsWith(prefix)).map((name) => name.slice(prefix.length).split('/')[0]))];
  return names.map((name) => {
    const full = prefix + name;
    if (paths[full] !== undefined) return { name, isFile: true, file: (resolve) => resolve(file(name, paths[full])) };
    const batches = [dropped(paths, `${full}/`), []];
    return { name, isDirectory: true, createReader: () => ({ readEntries: (resolve) => resolve(batches.shift()) }) };
  });
}
const drop = (entries) => ({ items: entries.map((entry) => ({ webkitGetAsEntry: () => entry })) });

function check(result) {
  assert.deepEqual(Object.keys(result.files).sort(), WORKSPACE);
  for (const name of WORKSPACE) assert.equal(result.files[name], PROJECT[name], name);
  assert.match(result.status, /Left out: /);
  assert.doesNotMatch(result.status, /text file|DS_Store/);
}

test('a chosen folder', async () => {
  for (const folder of ['project', '.project', 'My project (1)', 'проект']) {
    read.length = 0;
    const { context, result } = page();
    await context.importFileEntriesIntoActiveWorkspace(await context.readFileSelection(picked(folder)));
    check(result);
    assert.equal(read.length, WORKSPACE.length, 'what is left out is not even read');
  }
});

test('a dropped folder, or what is in it', async () => {
  const inFolder = (folder) => Object.fromEntries(Object.entries(PROJECT).map(([name, content]) => [`${folder}/${name}`, content]));
  for (const entries of [dropped(inFolder('project')), dropped(inFolder('My project (1)')), dropped(PROJECT)]) {
    const { context, result } = page();
    await context.importFileEntriesIntoActiveWorkspace(await context.collectDroppedWorkspaceFiles(drop(entries)));
    check(result);
  }
});

test('a ZIP, with and without a top folder', async () => {
  for (const folder of ['', 'project/', 'My project/']) {
    const zip = Object.fromEntries(Object.entries(PROJECT).map(([name, content]) => [folder + name, new TextEncoder().encode(content)]));
    const { context, result } = page({ zip });
    await context.uploadWorkspaceZip({ name: 'project.zip', arrayBuffer: async () => new ArrayBuffer(0) });
    check(result);
  }
});

test('a GitHub repository', async () => {
  const asked = [];
  const fetch = async (url) => {
    const { hostname, pathname } = new URL(url);
    asked.push(decodeURIComponent(pathname));
    if (hostname === 'raw.example') return { ok: true, arrayBuffer: async () => new TextEncoder().encode(PROJECT[pathname.slice(1)]).buffer };
    if (pathname === '/repos/acme/vault') return { ok: true, json: async () => ({ name: 'vault', default_branch: 'main' }) };
    const folder = decodeURIComponent(pathname.replace('/repos/acme/vault/contents', '')).replace(/^\//, '');
    const items = dropped(PROJECT, folder && `${folder}/`).map(({ name, isDirectory }) => {
      const full = folder ? `${folder}/${name}` : name;
      return { type: isDirectory ? 'dir' : 'file', name, path: full, download_url: isDirectory ? null : `https://raw.example/${full}` };
    });
    return { ok: true, json: async () => items };
  };
  const { context, result } = page({ fetch });
  await context.loadWorkspaceFromGithub('https://github.com/acme/vault');
  check(result);
  assert.ok(!asked.some((name) => /\.(git|github|cargo|env)(\/|$)/.test(name)), 'what is left out is not fetched');
});

test('only what is left out', async () => {
  const { context, result } = page();
  await assert.rejects(
    async () => context.importFileEntriesIntoActiveWorkspace(await context.readFileSelection([file('.env', 'x')])),
    /Left out: \.env\./,
  );
  assert.equal(result.files, null);
});
