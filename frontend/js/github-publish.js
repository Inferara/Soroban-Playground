// Publishing a workspace to GitHub, straight from the browser to api.github.com.
//
// The user's token goes only to api.github.com, in the Authorization header of the requests
// below: never to this IDE's server, never into a URL, never into storage (localStorage,
// cookies) and never into a message. The page keeps it only for the duration of one publish.

const GITHUB_API = 'https://api.github.com';

// Files every exported project gets unless it has its own: build output stays out of git.
const EXPORT_GITIGNORE = '/target\n/.soroban\n/.stellar\n*.wasm\n';

// The note the ZIP export adds, pointing at the guide.
const CONTINUE_LOCALLY_NOTE = `# Continuing this project on your own machine

This project was exported from the Stellar Security Portal IDE.

1. Install Rust (https://rustup.rs) and the WebAssembly target: \`rustup target add wasm32v1-none\`
2. Install the Stellar CLI: \`cargo install --locked stellar-cli\`
3. In this folder: \`cargo test\` runs the tests, \`stellar contract build\` builds the contract.

The full guide, including Scout and deploying to testnet, is in the IDE's docs under
"Continue Locally".
`;

// The project's files as they should be exported: the workspace's own files, plus a .gitignore
// (and, for the ZIP, the note above) when the project has none.
function exportedProjectFiles(files, { withNote = false } = {}) {
  const out = { ...files };
  if (!Object.keys(out).some((path) => path === '.gitignore')) out['.gitignore'] = EXPORT_GITIGNORE;
  if (withNote && !out['CONTINUE-LOCALLY.md']) out['CONTINUE-LOCALLY.md'] = CONTINUE_LOCALLY_NOTE;
  return out;
}

// The workspace's files without the ones an export added, which are in the workspace after the
// project was exported and imported again. They are known by their exact text (git may have changed
// its line ends): once changed, they are the person's own.
function withoutExportExtras(files) {
  const added = { '.gitignore': EXPORT_GITIGNORE, 'CONTINUE-LOCALLY.md': CONTINUE_LOCALLY_NOTE };
  return Object.fromEntries(Object.entries(files)
    .filter(([path, content]) => !Object.hasOwn(added, path) || String(content).replace(/\r\n/g, '\n') !== added[path]));
}

const GITHUB_REPO_NAME = /^[A-Za-z0-9._-]{1,100}$/;
const GITHUB_FULL_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})\/[A-Za-z0-9._-]{1,100}$/;

// A path GitHub accepts in a tree, and one this IDE would write: relative, no '..' or empty parts.
function isPublishablePath(path) {
  if (typeof path !== 'string' || !path || path.startsWith('/') || path.length > 400) return false;
  return path.split('/').every((part) => part && part !== '.' && part !== '..');
}

// The writes that carry paths, where a workflow file can be refused. A blob upload carries only
// content, so a bare 403 there is about contents access, never about workflows.
const PATH_WRITE_STEPS = new Set(['tree', 'commit', 'push']);
const WRITE_STEPS = new Set(['blob', ...PATH_WRITE_STEPS]);

// What the user sees when GitHub says no. Never includes the token. `workflows` says the publish
// writes files under .github/workflows/, which GitHub guards with a permission of its own.
function githubErrorMessage(status, data, step, { workflows = false } = {}) {
  const detail = (data && (data.errors?.[0]?.message || data.message)) || '';
  if (status === 401) return "GitHub didn't accept this token. It may be mistyped or expired.";
  const aboutWorkflows = WRITE_STEPS.has(step) && /workflow/i.test(detail);
  if (workflows && (aboutWorkflows || (status === 403 && PATH_WRITE_STEPS.has(step)))) {
    return 'GitHub refused the files under .github/workflows/. Changing GitHub Actions workflows needs'
      + " write access to the repository contents and the token's separate Workflows permission (on a"
      + ' fine-grained token: Workflows, read and write; on a classic token: the workflow scope).'
      + ' Publish without .github/, or use a token that has both.';
  }
  if (status === 403) {
    return 'This token is not allowed to do that. It needs read and write access to the repository contents'
      + (step === 'create' ? ', and permission to create repositories.' : '.');
  }
  if (status === 404) return step === 'repo'
    ? "Repository not found, or this token can't see it."
    : 'GitHub could not find what it needed (404). Check the repository and the token.';
  if (status === 409) return 'The repository is empty. Add a first commit (for example a README) on GitHub, or publish to a new repository.';
  if (status === 422 && step === 'create') return `GitHub refused to create the repository${detail ? `: ${detail}` : '.'}`;
  return `GitHub answered ${status}${detail ? `: ${detail}` : ''}.`;
}

class GithubPublishError extends Error {}

function checkPublishTarget(target) {
  if (target?.mode === 'new') {
    if (!GITHUB_REPO_NAME.test(target.name || '')) {
      throw new GithubPublishError('Use letters, digits, ".", "-" or "_" for the repository name.');
    }
  } else if (target?.mode === 'existing') {
    if (!GITHUB_FULL_NAME.test(target.fullName || '')) {
      throw new GithubPublishError('Give the existing repository as owner/name.');
    }
  } else {
    throw new GithubPublishError('Choose a new or an existing repository.');
  }
}

const isGithubDirPath = (path) => path === '.github' || path.startsWith('.github/');

// What a publish of `files` to `target` would send, so the user can see it before anything goes
// out, and the publish sends exactly that:
// - only clean relative paths;
// - a new repository also gets a .gitignore for build output, unless the workspace has one; an
//   existing repository's own .gitignore is never replaced by ours, also when ours is in the
//   workspace from an earlier export;
// - files under .github/ (GitHub Actions workflows and the like) are held back unless the user
//   asked for them separately.
function planGithubPublish(files, target, { includeGithubDir = false } = {}) {
  const own = withoutExportExtras(files);
  const source = target?.mode === 'new' ? exportedProjectFiles(own) : own;
  const send = {};
  const heldBack = [];
  for (const [path, content] of Object.entries(source)) {
    if (!isPublishablePath(path)) continue;
    if (isGithubDirPath(path) && !includeGithubDir) {
      heldBack.push(path);
      continue;
    }
    send[path] = content;
  }
  return { files: send, paths: Object.keys(send).sort(), heldBack: heldBack.sort() };
}

// Publishes the planned files (see planGithubPublish) as one commit. `target` is
// { mode: 'new', name, isPrivate } or { mode: 'existing', fullName: 'owner/repo' }. Returns
// where it went.
async function publishWorkspaceToGithub({ token, files, target, message, includeGithubDir = false, fetchImpl, sleep }) {
  const doFetch = fetchImpl || ((...args) => window.fetch(...args));
  const wait = sleep || ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
  const cleanToken = String(token || '').trim();
  if (!cleanToken) throw new GithubPublishError('Paste a GitHub token first.');
  if (!/^[!-~]+$/.test(cleanToken)) throw new GithubPublishError("That doesn't look like a GitHub token.");
  checkPublishTarget(target);

  const entries = Object.entries(planGithubPublish(files, target, { includeGithubDir }).files);
  if (!entries.length) throw new GithubPublishError('The workspace has no files to publish.');
  const workflows = entries.some(([path]) => path.startsWith('.github/workflows/'));

  const api = async (method, path, body, step) => {
    const response = await doFetch(`${GITHUB_API}${path}`, {
      method,
      headers: {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${cleanToken}`,
        'X-GitHub-Api-Version': '2022-11-28',
        ...(body ? { 'Content-Type': 'application/json' } : {}),
      },
      body: body ? JSON.stringify(body) : undefined,
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      cache: 'no-store',
    });
    let data = null;
    try {
      data = await response.json();
    } catch (error) {
      data = null;
    }
    if (!response.ok) {
      const failure = new GithubPublishError(githubErrorMessage(response.status, data, step, { workflows }));
      failure.status = response.status;
      throw failure;
    }
    return data;
  };

  const user = await api('GET', '/user', null, 'user');
  let owner;
  let repo;
  let branch;
  if (target.mode === 'new') {
    const created = await api('POST', '/user/repos', {
      name: target.name,
      private: Boolean(target.isPrivate),
      auto_init: true,
      description: 'Soroban contract, exported from the Stellar Security Portal IDE',
    }, 'create');
    owner = created.owner.login;
    repo = created.name;
    branch = created.default_branch || 'main';
  } else {
    [owner, repo] = target.fullName.split('/');
    const info = await api('GET', `/repos/${owner}/${repo}`, null, 'repo');
    owner = info.owner?.login || owner;
    repo = info.name || repo;
    branch = info.default_branch || 'main';
  }
  const base = `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(repo)}`;

  // A repository created a moment ago may not have its first commit yet.
  let ref = null;
  for (let attempt = 0; attempt < 5 && !ref; attempt += 1) {
    try {
      ref = await api('GET', `${base}/git/ref/heads/${encodeURIComponent(branch)}`, null, 'ref');
    } catch (error) {
      const retry = target.mode === 'new' && (error.status === 404 || error.status === 409) && attempt < 4;
      if (!retry) throw error;
      await wait(1000 * (attempt + 1));
    }
  }
  const parentSha = ref.object.sha;
  const parent = await api('GET', `${base}/git/commits/${parentSha}`, null, 'commit');

  const tree = [];
  for (const [path, content] of entries) {
    const blob = await api('POST', `${base}/git/blobs`, { content: String(content), encoding: 'utf-8' }, 'blob');
    tree.push({ path, mode: '100644', type: 'blob', sha: blob.sha });
  }
  // On top of the existing tree: files the workspace doesn't have stay as they are.
  const newTree = await api('POST', `${base}/git/trees`, { base_tree: parent.tree.sha, tree }, 'tree');
  const repoUrl = `https://github.com/${owner}/${repo}`;
  if (newTree.sha === parent.tree.sha) {
    // The branch already has these files exactly: no empty commit.
    return { login: user.login, owner, repo, branch, files: 0, unchanged: true, repoUrl };
  }
  const commit = await api('POST', `${base}/git/commits`, {
    message: message || 'Update from the Stellar Security Portal IDE',
    tree: newTree.sha,
    parents: [parentSha],
  }, 'commit');
  await api('PATCH', `${base}/git/refs/heads/${encodeURIComponent(branch)}`, { sha: commit.sha, force: false }, 'push');

  return {
    login: user.login,
    owner,
    repo,
    branch,
    files: tree.length,
    unchanged: false,
    repoUrl,
    commitUrl: commit.html_url || `https://github.com/${owner}/${repo}/commit/${commit.sha}`,
  };
}

// A secret typed into a text field without ever being in the page: the field only ever holds
// one "•" per character, and the characters themselves live in a variable. Every way text gets
// in or out (typing, paste, drop, cut, delete, IME composition) goes through `beforeinput`,
// which is cancelled and applied to the variable instead. This works the same in every browser,
// unlike CSS masking, and the field is a plain text field, so password managers leave it alone.
const SECRET_MASK = '•';

// What an edit does to the secret: `start`..`end` is the selection (the field's caret positions
// map one to one onto the secret's characters). Returns the new secret and caret position.
function applySecretEdit(secret, start, end, inputType, data) {
  const from = Math.max(0, Math.min(start, end, secret.length));
  const to = Math.max(from, Math.min(Math.max(start, end), secret.length));
  const insert = (text) => {
    const clean = String(text || '').replace(/[\r\n]/g, '');
    return { secret: secret.slice(0, from) + clean + secret.slice(to), caret: from + clean.length };
  };
  if (inputType.startsWith('insert')) return insert(data);
  if (inputType.startsWith('delete')) {
    if (to > from) return { secret: secret.slice(0, from) + secret.slice(to), caret: from };
    const backward = /Backward$/.test(inputType);
    if (inputType === 'deleteContentBackward') {
      return from === 0 ? { secret, caret: 0 } : { secret: secret.slice(0, from - 1) + secret.slice(from), caret: from - 1 };
    }
    if (inputType === 'deleteContentForward') {
      return { secret: secret.slice(0, from) + secret.slice(from + 1), caret: from };
    }
    // Word and line deletions: everything before (or after) the caret, since a token has no words.
    return backward ? { secret: secret.slice(from), caret: 0 } : { secret: secret.slice(0, from), caret: from };
  }
  return { secret, caret: from };
}

function attachSecretField(input) {
  let secret = '';
  const render = (caret) => {
    input.value = SECRET_MASK.repeat(secret.length);
    input.setSelectionRange(caret, caret);
  };
  const edit = (inputType, data) => {
    const result = applySecretEdit(secret, input.selectionStart ?? secret.length, input.selectionEnd ?? secret.length, inputType, data);
    secret = result.secret;
    render(result.caret);
  };
  input.addEventListener('beforeinput', (event) => {
    if (event.inputType === 'insertCompositionText') return; // handled at compositionend
    event.preventDefault();
    const data = event.data ?? event.dataTransfer?.getData('text/plain') ?? '';
    edit(event.inputType, data);
  });
  // IME composition can't be cancelled: hide the field's text while composing, then take the
  // composed text into the secret and put the mask back.
  // Composing over a selection replaces it, as typing would.
  let composeStart = 0;
  let composeEnd = 0;
  input.addEventListener('compositionstart', () => {
    composeStart = input.selectionStart ?? secret.length;
    composeEnd = input.selectionEnd ?? composeStart;
    input.classList.add('secret-composing');
  });
  input.addEventListener('compositionend', (event) => {
    input.classList.remove('secret-composing');
    const result = applySecretEdit(secret, composeStart, composeEnd, 'insertText', event.data);
    secret = result.secret;
    render(result.caret);
  });
  // Anything that still changed the field without a cancellable beforeinput: take its
  // characters that aren't the mask, and put the mask back.
  input.addEventListener('input', () => {
    if (input.classList.contains('secret-composing')) return;
    const value = input.value;
    if ([...value].every((ch) => ch === SECRET_MASK) && value.length === secret.length) return;
    const typed = [...value].filter((ch) => ch !== SECRET_MASK).join('');
    secret = (value.length < secret.length ? secret.slice(0, value.length - typed.length) : secret) + typed;
    render(secret.length);
  });
  input.addEventListener('drop', (event) => {
    event.preventDefault();
    edit('insertFromDrop', event.dataTransfer?.getData('text/plain') ?? '');
  });
  input.addEventListener('copy', (event) => event.preventDefault());
  input.addEventListener('cut', (event) => event.preventDefault());
  return {
    get: () => secret,
    clear: () => {
      secret = '';
      input.value = '';
    },
  };
}

// The "Publish to GitHub" popover in the workspace panel. It only appears when the server has
// publishing switched on (GET /api/features). Publishing takes two steps: the form, then a
// review of exactly what will be sent where, which the user confirms. The review is a snapshot:
// the publish sends that snapshot, and if the workspace changed since (for example through a
// connected MCP agent), it shows the new review instead of publishing.
async function setupGithubPublish() {
  const group = document.getElementById('ws-publish-group');
  const toggle = document.getElementById('ws-publish-toggle');
  const popover = document.getElementById('ws-publish-popover');
  if (!group || !toggle || !popover) return;

  const enabled = (await getServerFeatures()).githubPublish === true;
  if (!enabled) return;
  group.hidden = false;

  const formStep = document.getElementById('ws-publish-form');
  const reviewStep = document.getElementById('ws-publish-review');
  const nameInput = document.getElementById('ws-publish-repo-name');
  const fullInput = document.getElementById('ws-publish-repo-full');
  const privateInput = document.getElementById('ws-publish-private');
  const token = attachSecretField(document.getElementById('ws-publish-token'));
  const reviewButton = document.getElementById('ws-publish-button');
  const confirmButton = document.getElementById('ws-publish-confirm');
  const backButton = document.getElementById('ws-publish-back');
  const githubDirBox = document.getElementById('ws-publish-github-dir');
  const githubDirRow = document.getElementById('ws-publish-github-dir-row');
  const summary = document.getElementById('ws-publish-summary');
  const changedNote = document.getElementById('ws-publish-changed');
  const fileList = document.getElementById('ws-publish-files');

  // What the user is looking at: the target and a copy of the workspace's files when the review
  // was made.
  let reviewed = null;

  const showStep = (step) => {
    formStep.hidden = step !== 'form';
    reviewStep.hidden = step !== 'review';
  };
  const close = () => {
    popover.classList.remove('open');
    token.clear();
    githubDirBox.checked = false;
    reviewed = null;
    showStep('form');
  };
  const currentTarget = () => {
    const existing = popover.querySelector('input[name="ws-publish-mode"]:checked')?.value === 'existing';
    return existing
      ? { mode: 'existing', fullName: fullInput.value.trim() }
      : { mode: 'new', name: nameInput.value.trim(), isPrivate: privateInput.checked };
  };
  const snapshot = () => {
    const workspace = getActiveWorkspace();
    return {
      workspaceId: workspace?.id,
      workspaceName: workspace?.name || '',
      target: currentTarget(),
      files: JSON.parse(JSON.stringify(workspace?.files || {})),
    };
  };
  const planOf = (review) => planGithubPublish(review.files, review.target, { includeGithubDir: githubDirBox.checked });
  const renderReview = () => {
    const plan = planOf(reviewed);
    const target = reviewed.target;
    const where = target.mode === 'new'
      ? `a new ${target.isPrivate ? 'private' : 'public'} repository "${target.name}" (its default branch)`
      : `${target.fullName}, on its default branch, on top of what is there`;
    summary.textContent = `${plan.paths.length} file${plan.paths.length === 1 ? '' : 's'} will be committed to ${where}. Files with the same path in the repository are replaced.`;
    fileList.replaceChildren(...plan.paths.map((path) => {
      const item = document.createElement('li');
      item.textContent = path;
      return item;
    }));
    const heldBack = planGithubPublish(reviewed.files, target, { includeGithubDir: false }).heldBack;
    githubDirRow.hidden = heldBack.length === 0;
    githubDirRow.querySelector('span').textContent =
      `Also publish .github/ (${heldBack.length} file${heldBack.length === 1 ? '' : 's'}). GitHub Actions workflows there run in your repository with its permissions: include them only if you know what they do.`;
    confirmButton.disabled = plan.paths.length === 0;
  };
  const sameReview = (a, b) => a.workspaceId === b.workspaceId
    && JSON.stringify(a.target) === JSON.stringify(b.target)
    && JSON.stringify(planOf(a).files) === JSON.stringify(planOf(b).files);

  toggle.addEventListener('click', (event) => {
    event.stopPropagation();
    if (popover.classList.contains('open')) {
      close();
      return;
    }
    popover.classList.add('open');
    showStep('form');
    if (nameInput && !nameInput.value) {
      nameInput.value = slugifyWorkspaceName(getActiveWorkspace()?.name || 'contract');
    }
  });
  document.addEventListener('click', (event) => {
    if (popover.classList.contains('open') && !popover.contains(event.target) && !toggle.contains(event.target)) {
      close();
    }
  });
  popover.querySelectorAll('input[name="ws-publish-mode"]').forEach((radio) => {
    radio.addEventListener('change', () => {
      const existing = currentTarget().mode === 'existing';
      nameInput.disabled = existing;
      privateInput.disabled = existing;
      fullInput.disabled = !existing;
    });
  });

  reviewButton.addEventListener('click', () => {
    saveCurrentFile();
    try {
      checkPublishTarget(currentTarget());
    } catch (error) {
      setWorkspaceStatus(error.message, true);
      return;
    }
    if (!token.get().trim()) {
      setWorkspaceStatus('Paste a GitHub token first.', true);
      return;
    }
    if (!/^[!-~]+$/.test(token.get().trim())) {
      setWorkspaceStatus("That doesn't look like a GitHub token: it has spaces or characters a token can't contain.", true);
      return;
    }
    setWorkspaceStatus('');
    reviewed = snapshot();
    changedNote.hidden = true;
    renderReview();
    showStep('review');
  });
  githubDirBox.addEventListener('change', () => {
    if (reviewed) renderReview();
  });
  backButton.addEventListener('click', () => {
    reviewed = null;
    showStep('form');
  });

  confirmButton.addEventListener('click', async () => {
    if (!reviewed) return;
    saveCurrentFile();
    const now = snapshot();
    if (!sameReview(reviewed, now)) {
      // Something changed since the review: show the new list; nothing goes out unseen.
      reviewed = now;
      changedNote.hidden = false;
      renderReview();
      return;
    }
    const review = reviewed;
    const includeGithubDir = githubDirBox.checked;
    let secret = token.get();
    token.clear();
    confirmButton.disabled = true;
    setWorkspaceStatus('Publishing to GitHub...');
    try {
      const result = await publishWorkspaceToGithub({
        token: secret,
        files: review.files,
        target: review.target,
        includeGithubDir,
        message: `Update from the Stellar Security Portal IDE (${review.workspaceName})`,
      });
      secret = '';
      setWorkspaceStatus(result.unchanged
        ? `Nothing to publish: ${result.owner}/${result.repo} (${result.branch}) already has these files. `
        : `Published ${result.files} files to ${result.owner}/${result.repo} (${result.branch}). `);
      const link = document.createElement('a');
      link.href = result.repoUrl;
      link.target = '_blank';
      link.rel = 'noopener';
      link.textContent = 'Open on GitHub';
      document.getElementById('workspace-status')?.appendChild(link);
      close();
    } catch (error) {
      setWorkspaceStatus(error instanceof GithubPublishError ? error.message : 'Publishing to GitHub failed: the network or GitHub is unavailable.', true);
      // The next review starts with .github/ held back again, as the first one did.
      githubDirBox.checked = false;
      reviewed = null;
      showStep('form');
    } finally {
      secret = '';
      confirmButton.disabled = false;
    }
  });
}

if (typeof module !== 'undefined') {
  module.exports = {
    publishWorkspaceToGithub, planGithubPublish, exportedProjectFiles, isPublishablePath, githubErrorMessage, GithubPublishError,
    applySecretEdit,
  };
}
