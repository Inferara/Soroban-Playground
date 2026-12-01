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

const GITHUB_REPO_NAME = /^[A-Za-z0-9._-]{1,100}$/;
const GITHUB_FULL_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})\/[A-Za-z0-9._-]{1,100}$/;

// A path GitHub accepts in a tree, and one this IDE would write: relative, no '..' or empty parts.
function isPublishablePath(path) {
  if (typeof path !== 'string' || !path || path.startsWith('/') || path.length > 400) return false;
  return path.split('/').every((part) => part && part !== '.' && part !== '..');
}

// What the user sees when GitHub says no. Never includes the token.
function githubErrorMessage(status, data, step) {
  const detail = (data && (data.errors?.[0]?.message || data.message)) || '';
  if (status === 401) return "GitHub didn't accept this token. It may be mistyped or expired.";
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
//   existing repository's own .gitignore is never replaced by ours;
// - files under .github/ (GitHub Actions workflows and the like) are held back unless the user
//   asked for them separately.
function planGithubPublish(files, target, { includeGithubDir = false } = {}) {
  const source = target?.mode === 'new' ? exportedProjectFiles(files) : { ...files };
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
  if (/\s/.test(cleanToken)) throw new GithubPublishError("That doesn't look like a GitHub token.");
  checkPublishTarget(target);

  const entries = Object.entries(planGithubPublish(files, target, { includeGithubDir }).files);
  if (!entries.length) throw new GithubPublishError('The workspace has no files to publish.');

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
      const failure = new GithubPublishError(githubErrorMessage(response.status, data, step));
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
    repoUrl: `https://github.com/${owner}/${repo}`,
    commitUrl: commit.html_url || `https://github.com/${owner}/${repo}/commit/${commit.sha}`,
  };
}

// The "Publish to GitHub" popover in the workspace panel. It only appears when the server has
// publishing switched on (GET /api/features). Publishing takes two steps: the form, then a
// review of exactly what will be sent where, which the user confirms.
//
// The token field is a plain text field shown as dots, outside any <form>, so browsers don't
// treat it as a password to save. Its value is read when the user confirms, the field is
// cleared then and whenever the popover closes, and the value lives only in that call.
async function setupGithubPublish() {
  const group = document.getElementById('ws-publish-group');
  const toggle = document.getElementById('ws-publish-toggle');
  const popover = document.getElementById('ws-publish-popover');
  if (!group || !toggle || !popover) return;

  let enabled = false;
  try {
    const response = await fetch('/api/features', { cache: 'no-store' });
    enabled = response.ok && (await response.json()).githubPublish === true;
  } catch (error) {
    enabled = false;
  }
  if (!enabled) return;
  group.hidden = false;

  const formStep = document.getElementById('ws-publish-form');
  const reviewStep = document.getElementById('ws-publish-review');
  const nameInput = document.getElementById('ws-publish-repo-name');
  const fullInput = document.getElementById('ws-publish-repo-full');
  const privateInput = document.getElementById('ws-publish-private');
  const tokenInput = document.getElementById('ws-publish-token');
  const reviewButton = document.getElementById('ws-publish-button');
  const confirmButton = document.getElementById('ws-publish-confirm');
  const backButton = document.getElementById('ws-publish-back');
  const githubDirBox = document.getElementById('ws-publish-github-dir');
  const githubDirRow = document.getElementById('ws-publish-github-dir-row');
  const summary = document.getElementById('ws-publish-summary');
  const fileList = document.getElementById('ws-publish-files');

  const showStep = (step) => {
    formStep.hidden = step !== 'form';
    reviewStep.hidden = step !== 'review';
  };
  const close = () => {
    popover.classList.remove('open');
    tokenInput.value = '';
    githubDirBox.checked = false;
    showStep('form');
  };
  const currentTarget = () => {
    const existing = popover.querySelector('input[name="ws-publish-mode"]:checked')?.value === 'existing';
    return existing
      ? { mode: 'existing', fullName: fullInput.value.trim() }
      : { mode: 'new', name: nameInput.value.trim(), isPrivate: privateInput.checked };
  };
  const renderReview = () => {
    const workspace = getActiveWorkspace();
    const target = currentTarget();
    const plan = planGithubPublish(workspace?.files || {}, target, { includeGithubDir: githubDirBox.checked });
    const where = target.mode === 'new'
      ? `a new ${target.isPrivate ? 'private' : 'public'} repository "${target.name}" (its default branch)`
      : `${target.fullName}, on its default branch, on top of what is there`;
    summary.textContent = `${plan.paths.length} file${plan.paths.length === 1 ? '' : 's'} will be committed to ${where}. Files with the same path in the repository are replaced.`;
    fileList.replaceChildren(...plan.paths.map((path) => {
      const item = document.createElement('li');
      item.textContent = path;
      return item;
    }));
    const heldBack = planGithubPublish(workspace?.files || {}, target, { includeGithubDir: false }).heldBack;
    githubDirRow.hidden = heldBack.length === 0;
    githubDirRow.querySelector('span').textContent =
      `Also publish .github/ (${heldBack.length} file${heldBack.length === 1 ? '' : 's'}). GitHub Actions workflows there run in your repository with its permissions: include them only if you know what they do.`;
    confirmButton.disabled = plan.paths.length === 0;
  };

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
    if (!tokenInput.value.trim()) {
      setWorkspaceStatus('Paste a GitHub token first.', true);
      return;
    }
    setWorkspaceStatus('');
    renderReview();
    showStep('review');
  });
  githubDirBox.addEventListener('change', renderReview);
  backButton.addEventListener('click', () => showStep('form'));

  confirmButton.addEventListener('click', async () => {
    let token = tokenInput.value;
    tokenInput.value = '';
    const workspace = getActiveWorkspace();
    if (!workspace) return;
    const target = currentTarget();
    const includeGithubDir = githubDirBox.checked;
    confirmButton.disabled = true;
    setWorkspaceStatus('Publishing to GitHub...');
    try {
      const result = await publishWorkspaceToGithub({
        token,
        files: workspace.files,
        target,
        includeGithubDir,
        message: `Update from the Stellar Security Portal IDE (${workspace.name})`,
      });
      token = '';
      setWorkspaceStatus(`Published ${result.files} files to ${result.owner}/${result.repo} (${result.branch}). `);
      const link = document.createElement('a');
      link.href = result.repoUrl;
      link.target = '_blank';
      link.rel = 'noopener';
      link.textContent = 'Open on GitHub';
      document.getElementById('workspace-status')?.appendChild(link);
      close();
    } catch (error) {
      setWorkspaceStatus(error instanceof GithubPublishError ? error.message : 'Publishing to GitHub failed: the network or GitHub is unavailable.', true);
      showStep('form');
    } finally {
      token = '';
      confirmButton.disabled = false;
    }
  });
}

if (typeof module !== 'undefined') {
  module.exports = {
    publishWorkspaceToGithub, planGithubPublish, exportedProjectFiles, isPublishablePath, githubErrorMessage, GithubPublishError,
  };
}
