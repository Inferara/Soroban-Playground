// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  publishWorkspaceToGithub,
  exportedProjectFiles,
  isPublishablePath,
  planGithubPublish,
} = require('../../frontend/js/github-publish.js');

const TOKEN = 'github_pat_TEST0123456789abcdef';

// A stand-in for api.github.com that records every request and answers like GitHub does.
function fakeGithub({ failOn = {}, emptyRefAttempts = 0, sameTree = false } = {}) {
  const calls = [];
  let refMisses = 0;
  const fetchImpl = async (url, options) => {
    const { pathname } = new URL(url);
    const body = options.body ? JSON.parse(options.body) : null;
    calls.push({ url, method: options.method, headers: options.headers, body, options });
    const reply = (status, data) => ({ ok: status < 300, status, json: async () => data });
    const key = `${options.method} ${pathname}`;
    if (failOn[key]) return reply(failOn[key].status, failOn[key].data || { message: 'nope' });
    if (key === 'GET /user') return reply(200, { login: 'alice' });
    if (key === 'POST /user/repos') return reply(201, { owner: { login: 'alice' }, name: body.name, default_branch: 'main' });
    if (key === 'GET /repos/acme/vault') return reply(200, { owner: { login: 'acme' }, name: 'vault', default_branch: 'trunk' });
    if (/\/git\/ref\/heads\//.test(pathname)) {
      if (refMisses < emptyRefAttempts) {
        refMisses += 1;
        return reply(409, { message: 'Git Repository is empty.' });
      }
      return reply(200, { object: { sha: 'parent-sha' } });
    }
    if (/\/git\/commits\/parent-sha$/.test(pathname)) return reply(200, { tree: { sha: 'base-tree' } });
    if (/\/git\/blobs$/.test(pathname)) return reply(201, { sha: `blob-${calls.length}` });
    if (/\/git\/trees$/.test(pathname)) return reply(201, { sha: sameTree ? 'base-tree' : 'new-tree' });
    if (/\/git\/commits$/.test(pathname)) return reply(201, { sha: 'new-commit', html_url: 'https://github.com/x/commit/new-commit' });
    if (/\/git\/refs\/heads\//.test(pathname) && options.method === 'PATCH') return reply(200, { object: { sha: body.sha } });
    return reply(404, { message: `unexpected ${key}` });
  };
  return { calls, fetchImpl };
}

const files = { 'Cargo.toml': '[package]\nname = "vault"\n', 'src/lib.rs': '#![no_std]\n' };

test('a new repository gets the workspace as one commit', async () => {
  const github = fakeGithub();
  const result = await publishWorkspaceToGithub({
    token: ` ${TOKEN} `, files, target: { mode: 'new', name: 'my-vault', isPrivate: true },
    fetchImpl: github.fetchImpl, sleep: async () => {},
  });
  assert.equal(result.repoUrl, 'https://github.com/alice/my-vault');
  assert.equal(result.files, 3, 'the two files and a .gitignore for the new repository');
  const steps = github.calls.map((c) => `${c.method} ${new URL(c.url).pathname}`);
  assert.deepEqual(steps, [
    'GET /user',
    'POST /user/repos',
    'GET /repos/alice/my-vault/git/ref/heads/main',
    'GET /repos/alice/my-vault/git/commits/parent-sha',
    'POST /repos/alice/my-vault/git/blobs',
    'POST /repos/alice/my-vault/git/blobs',
    'POST /repos/alice/my-vault/git/blobs',
    'POST /repos/alice/my-vault/git/trees',
    'POST /repos/alice/my-vault/git/commits',
    'PATCH /repos/alice/my-vault/git/refs/heads/main',
  ]);
  assert.equal(github.calls[1].body.private, true);
  assert.equal(github.calls[7].body.base_tree, 'base-tree', 'files the workspace lacks stay');
  assert.deepEqual(github.calls[7].body.tree.map((e) => e.path).sort(), ['.gitignore', 'Cargo.toml', 'src/lib.rs']);
  assert.deepEqual(github.calls[8].body.parents, ['parent-sha']);
  assert.equal(github.calls[9].body.force, false, 'never a forced push');
});

test('the token goes only to api.github.com, only in the Authorization header', async () => {
  const github = fakeGithub();
  await publishWorkspaceToGithub({
    token: TOKEN, files, target: { mode: 'existing', fullName: 'acme/vault' }, fetchImpl: github.fetchImpl,
  });
  for (const call of github.calls) {
    assert.equal(new URL(call.url).origin, 'https://api.github.com');
    assert.ok(!call.url.includes(TOKEN), 'not in the URL');
    assert.ok(!JSON.stringify(call.body || {}).includes(TOKEN), 'not in a body');
    assert.equal(call.headers.Authorization, `Bearer ${TOKEN}`);
    assert.equal(call.options.credentials, 'omit');
    assert.equal(call.options.referrerPolicy, 'no-referrer');
  }
  // An existing repository: its own default branch, no repository created.
  assert.ok(github.calls.some((c) => c.url.endsWith('/git/refs/heads/trunk') && c.method === 'PATCH'));
  assert.ok(!github.calls.some((c) => c.url.endsWith('/user/repos')));
});

test('a repository created a moment ago is waited for', async () => {
  const github = fakeGithub({ emptyRefAttempts: 2 });
  const waits = [];
  const result = await publishWorkspaceToGithub({
    token: TOKEN, files, target: { mode: 'new', name: 'fresh' }, fetchImpl: github.fetchImpl,
    sleep: async (ms) => waits.push(ms),
  });
  assert.equal(result.repo, 'fresh');
  assert.deepEqual(waits, [1000, 2000]);
});

test('what GitHub refuses comes back as a plain message, without the token', async () => {
  const cases = [
    [{ 'GET /user': { status: 401 } }, /didn't accept this token/],
    [{ 'POST /user/repos': { status: 422, data: { errors: [{ message: 'name already exists on this account' }] } } }, /name already exists/],
    [{ 'POST /user/repos': { status: 403 } }, /permission to create repositories/],
  ];
  for (const [failOn, expected] of cases) {
    const github = fakeGithub({ failOn });
    await assert.rejects(
      publishWorkspaceToGithub({ token: TOKEN, files, target: { mode: 'new', name: 'x' }, fetchImpl: github.fetchImpl }),
      (error) => expected.test(error.message) && !error.message.includes(TOKEN),
    );
  }
  const missing = fakeGithub({ failOn: { 'GET /repos/acme/gone': { status: 404 } } });
  await assert.rejects(
    publishWorkspaceToGithub({ token: TOKEN, files, target: { mode: 'existing', fullName: 'acme/gone' }, fetchImpl: missing.fetchImpl }),
    /Repository not found/,
  );
});

test('a refused workflow file names the Workflows permission, other refusals do not', async () => {
  const existing = { mode: 'existing', fullName: 'acme/vault' };
  const withWorkflow = { ...files, '.github/workflows/ci.yml': 'on: push\n' };
  const push = 'PATCH /repos/acme/vault/git/refs/heads/trunk';
  const refused = [
    { [push]: { status: 403, data: { message: 'Resource not accessible by personal access token' } } },
    { [push]: { status: 404, data: { message: 'refusing to allow a Personal Access Token to create or update workflow `.github/workflows/ci.yml` without `workflow` scope' } } },
  ];
  for (const failOn of refused) {
    const github = fakeGithub({ failOn });
    await assert.rejects(
      publishWorkspaceToGithub({ token: TOKEN, files: withWorkflow, target: existing, includeGithubDir: true, fetchImpl: github.fetchImpl }),
      (error) => /Workflows permission/.test(error.message) && /workflow scope/.test(error.message),
    );
  }
  // The same refusal without a workflow file in the publish is about contents access.
  const contents = fakeGithub({ failOn: refused[0] });
  await assert.rejects(
    publishWorkspaceToGithub({ token: TOKEN, files: { ...files, '.github/CODEOWNERS': '* @acme\n' }, target: existing, includeGithubDir: true, fetchImpl: contents.fetchImpl }),
    (error) => /repository contents/.test(error.message) && !/Workflows/.test(error.message),
  );
  // A token that can't write contents at all is refused at its first blob upload, which carries
  // no path: that is about contents access, even with a workflow file in the publish.
  const noContents = fakeGithub({ failOn: { 'POST /repos/acme/vault/git/blobs': { status: 403, data: { message: 'Resource not accessible by personal access token' } } } });
  await assert.rejects(
    publishWorkspaceToGithub({ token: TOKEN, files: withWorkflow, target: existing, includeGithubDir: true, fetchImpl: noContents.fetchImpl }),
    (error) => /repository contents/.test(error.message) && !/Workflows/.test(error.message),
  );
  // Workflow files held back are not sent, so they are not blamed either.
  const heldBack = fakeGithub({ failOn: refused[0] });
  await assert.rejects(
    publishWorkspaceToGithub({ token: TOKEN, files: withWorkflow, target: existing, fetchImpl: heldBack.fetchImpl }),
    (error) => /repository contents/.test(error.message),
  );
});

test('publishing files the branch already has makes no commit', async () => {
  const github = fakeGithub({ sameTree: true });
  const result = await publishWorkspaceToGithub({
    token: TOKEN, files, target: { mode: 'existing', fullName: 'acme/vault' }, fetchImpl: github.fetchImpl,
  });
  assert.equal(result.unchanged, true);
  assert.equal(result.files, 0);
  assert.equal(result.repoUrl, 'https://github.com/acme/vault');
  assert.ok(!github.calls.some((c) => c.method === 'POST' && c.url.endsWith('/git/commits')), 'no commit');
  assert.ok(!github.calls.some((c) => c.method === 'PATCH'), 'the branch is not moved');

  const changed = await publishWorkspaceToGithub({
    token: TOKEN, files, target: { mode: 'existing', fullName: 'acme/vault' }, fetchImpl: fakeGithub().fetchImpl,
  });
  assert.equal(changed.unchanged, false);
});

test('bad input is refused before anything is sent', async () => {
  const github = fakeGithub();
  const attempts = [
    { token: '', target: { mode: 'new', name: 'ok' } },
    { token: 'has space', target: { mode: 'new', name: 'ok' } },
    { token: TOKEN, target: { mode: 'new', name: '../evil' } },
    { token: TOKEN, target: { mode: 'existing', fullName: 'no-slash' } },
    { token: TOKEN, target: { mode: 'other' } },
  ];
  for (const attempt of attempts) {
    await assert.rejects(publishWorkspaceToGithub({ ...attempt, files, fetchImpl: github.fetchImpl }));
  }
  assert.equal(github.calls.length, 0);
});

test('only relative, clean paths are published; exports get a .gitignore', () => {
  for (const ok of ['Cargo.toml', 'src/lib.rs', 'src/a.b/c.rs']) assert.ok(isPublishablePath(ok), ok);
  for (const bad of ['', '/etc/passwd', '../x', 'src//lib.rs', 'src/./lib.rs']) assert.ok(!isPublishablePath(bad), bad);
  const exported = exportedProjectFiles(files, { withNote: true });
  assert.match(exported['.gitignore'], /\/target/);
  assert.match(exported['CONTINUE-LOCALLY.md'], /stellar contract build/);
  assert.equal(exportedProjectFiles({ ...files, '.gitignore': 'mine' })['.gitignore'], 'mine');
  assert.ok(!('CONTINUE-LOCALLY.md' in exportedProjectFiles(files)));
});

test("an existing repository's own .gitignore is never replaced by ours", async () => {
  const github = fakeGithub();
  const result = await publishWorkspaceToGithub({
    token: TOKEN, files: { 'src/lib.rs': '#![no_std]\n' }, target: { mode: 'existing', fullName: 'acme/vault' },
    fetchImpl: github.fetchImpl,
  });
  assert.equal(result.files, 1);
  const tree = github.calls.find((c) => c.url.endsWith('/git/trees')).body.tree;
  assert.deepEqual(tree.map((e) => e.path), ['src/lib.rs']);
});

test("after an export and an import, our files still don't replace an existing repository's", async () => {
  const existing = { mode: 'existing', fullName: 'acme/vault' };
  const imported = exportedProjectFiles(files, { withNote: true });
  assert.deepEqual(planGithubPublish(imported, existing).paths, ['Cargo.toml', 'src/lib.rs']);
  const withCrlf = Object.fromEntries(Object.entries(imported).map(([path, text]) => [path, text.replace(/\n/g, '\r\n')]));
  assert.deepEqual(planGithubPublish(withCrlf, existing).paths, ['Cargo.toml', 'src/lib.rs']);
  // A new repository gets the same as without the round trip, with one .gitignore.
  assert.deepEqual(planGithubPublish(imported, { mode: 'new', name: 'v' }), planGithubPublish(files, { mode: 'new', name: 'v' }));

  // One changed line makes them the person's own, and they are sent as they are.
  const changed = {
    ...imported,
    '.gitignore': `${imported['.gitignore']}/notes\n`,
    'CONTINUE-LOCALLY.md': `${imported['CONTINUE-LOCALLY.md']}Mine.\n`,
  };
  for (const target of [existing, { mode: 'new', name: 'v' }]) {
    const plan = planGithubPublish(changed, target);
    assert.deepEqual(plan.paths, ['.gitignore', 'CONTINUE-LOCALLY.md', 'Cargo.toml', 'src/lib.rs']);
    assert.equal(plan.files['.gitignore'], changed['.gitignore']);
  }
  // The same file in a folder is nobody's export.
  assert.ok(planGithubPublish({ ...files, 'a/.gitignore': imported['.gitignore'] }, existing).paths.includes('a/.gitignore'));
  // A second ZIP has the person's own files, or ours once.
  assert.equal(exportedProjectFiles(changed, { withNote: true })['.gitignore'], changed['.gitignore']);
  assert.deepEqual(exportedProjectFiles(imported, { withNote: true }), imported);
});

test("a publish never deletes or moves what the workspace doesn't have", async () => {
  // An import leaves out .github/, .env.example and the like, so the workspace lacks them.
  const github = fakeGithub();
  await publishWorkspaceToGithub({
    token: TOKEN, files, target: { mode: 'existing', fullName: 'acme/vault' }, fetchImpl: github.fetchImpl,
  });
  const { body } = github.calls.find((c) => c.url.endsWith('/git/trees'));
  // On top of the repository's own tree, every entry adds or changes a file (a null sha deletes one).
  assert.equal(body.base_tree, 'base-tree');
  assert.deepEqual(body.tree.map((entry) => entry.path), Object.keys(files));
  assert.ok(body.tree.every((entry) => /^blob-/.test(entry.sha)));
  const commit = github.calls.find((c) => c.method === 'POST' && c.url.endsWith('/git/commits')).body;
  assert.deepEqual(commit.parents, ['parent-sha']);
});

test('.github/ is held back unless the user asked for it, and the plan is what gets sent', async () => {
  const withWorkflow = { ...files, '.github/workflows/ci.yml': 'on: push\n', '.githubish': 'x' };
  const plan = planGithubPublish(withWorkflow, { mode: 'existing', fullName: 'acme/vault' });
  assert.deepEqual(plan.paths, ['.githubish', 'Cargo.toml', 'src/lib.rs']);
  assert.deepEqual(plan.heldBack, ['.github/workflows/ci.yml']);
  const newPlan = planGithubPublish(withWorkflow, { mode: 'new', name: 'v' }, { includeGithubDir: true });
  assert.deepEqual(newPlan.paths, ['.github/workflows/ci.yml', '.githubish', '.gitignore', 'Cargo.toml', 'src/lib.rs']);
  assert.deepEqual(newPlan.heldBack, []);

  for (const includeGithubDir of [false, true]) {
    const github = fakeGithub();
    await publishWorkspaceToGithub({
      token: TOKEN, files: withWorkflow, target: { mode: 'existing', fullName: 'acme/vault' }, includeGithubDir,
      fetchImpl: github.fetchImpl,
    });
    const sent = github.calls.find((c) => c.url.endsWith('/git/trees')).body.tree.map((e) => e.path).sort();
    const expected = planGithubPublish(withWorkflow, { mode: 'existing', fullName: 'acme/vault' }, { includeGithubDir }).paths;
    assert.deepEqual(sent, expected);
    assert.equal(sent.includes('.github/workflows/ci.yml'), includeGithubDir);
  }
});

test('the token field edits a secret the page never shows', () => {
  const { applySecretEdit } = require('../../frontend/js/github-publish.js');
  let state = applySecretEdit('', 0, 0, 'insertFromPaste', 'github_pat_ABC');
  assert.deepEqual(state, { secret: 'github_pat_ABC', caret: 14 });
  state = applySecretEdit(state.secret, 14, 14, 'deleteContentBackward');
  assert.deepEqual(state, { secret: 'github_pat_AB', caret: 13 });
  state = applySecretEdit(state.secret, 0, 0, 'deleteContentBackward');
  assert.equal(state.secret, 'github_pat_AB', 'nothing before the caret');
  state = applySecretEdit(state.secret, 0, 7, 'insertText', 'X');
  assert.deepEqual(state, { secret: 'Xpat_AB', caret: 1 });
  state = applySecretEdit(state.secret, 1, 1, 'deleteContentForward');
  assert.equal(state.secret, 'Xat_AB');
  state = applySecretEdit(state.secret, 2, 4, 'deleteByCut');
  assert.deepEqual(state, { secret: 'XaAB', caret: 2 });
  state = applySecretEdit('abcdef', 3, 3, 'deleteWordBackward');
  assert.deepEqual(state, { secret: 'def', caret: 0 });
  state = applySecretEdit('abcdef', 3, 3, 'deleteSoftLineForward');
  assert.deepEqual(state, { secret: 'abc', caret: 3 });
  state = applySecretEdit('abc', 1, 1, 'insertFromDrop', 'X\nY\r');
  assert.equal(state.secret, 'aXYbc', 'line breaks never get into a token');
  state = applySecretEdit('abc', 9, 9, 'insertText', 'd');
  assert.deepEqual(state, { secret: 'abcd', caret: 4 }, 'a caret past the end is clamped');
});

test('a token with spaces or non-ASCII characters is refused before anything is sent', async () => {
  const { publishWorkspaceToGithub, GithubPublishError } = require('../../frontend/js/github-publish.js');
  for (const token of ['ghp_a b', 'ghp_かな', 'ghp_é']) {
    let called = false;
    await assert.rejects(
      publishWorkspaceToGithub({
        token,
        files: { 'Cargo.toml': '' },
        target: { mode: 'new', name: 'x', isPrivate: true },
        message: 'm',
        fetchImpl: async () => { called = true; throw new Error('no'); },
      }),
      (error) => error instanceof GithubPublishError && /doesn't look like a GitHub token/.test(error.message),
    );
    assert.equal(called, false, token);
  }
});
