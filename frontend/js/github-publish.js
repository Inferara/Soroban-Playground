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

// Publishes `files` (path -> text) as one commit. `target` is { mode: 'new', name, isPrivate }
// or { mode: 'existing', fullName: 'owner/repo' }. Returns where it went.
async function publishWorkspaceToGithub({ token, files, target, message, fetchImpl, sleep }) {
  const doFetch = fetchImpl || ((...args) => window.fetch(...args));
  const wait = sleep || ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
  const cleanToken = String(token || '').trim();
  if (!cleanToken) throw new GithubPublishError('Paste a GitHub token first.');
  if (/\s/.test(cleanToken)) throw new GithubPublishError("That doesn't look like a GitHub token.");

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

  const entries = Object.entries(files || {}).filter(([path]) => isPublishablePath(path));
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

// The "Publish to GitHub" popover in the workspace panel. The token is read from its field when
// the user publishes, the field is cleared at once, and the value lives only in this call.
function setupGithubPublish() {
  const toggle = document.getElementById('ws-publish-toggle');
  const form = document.getElementById('ws-publish-popover');
  if (!toggle || !form) return;
  const nameInput = document.getElementById('ws-publish-repo-name');
  const fullInput = document.getElementById('ws-publish-repo-full');
  const privateInput = document.getElementById('ws-publish-private');
  const tokenInput = document.getElementById('ws-publish-token');
  const button = document.getElementById('ws-publish-button');

  toggle.addEventListener('click', (event) => {
    event.stopPropagation();
    form.classList.toggle('open');
    if (form.classList.contains('open') && nameInput && !nameInput.value) {
      const workspace = getActiveWorkspace();
      nameInput.value = slugifyWorkspaceName(workspace?.name || 'contract');
    }
  });
  document.addEventListener('click', (event) => {
    if (!form.contains(event.target) && event.target !== toggle && !toggle.contains(event.target)) {
      form.classList.remove('open');
    }
  });
  form.querySelectorAll('input[name="ws-publish-mode"]').forEach((radio) => {
    radio.addEventListener('change', () => {
      const existing = form.querySelector('input[name="ws-publish-mode"]:checked')?.value === 'existing';
      nameInput.disabled = existing;
      privateInput.disabled = existing;
      fullInput.disabled = !existing;
    });
  });

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    let token = tokenInput.value;
    tokenInput.value = '';
    const existing = form.querySelector('input[name="ws-publish-mode"]:checked')?.value === 'existing';
    const target = existing
      ? { mode: 'existing', fullName: fullInput.value.trim() }
      : { mode: 'new', name: nameInput.value.trim(), isPrivate: privateInput.checked };
    saveCurrentFile();
    const workspace = getActiveWorkspace();
    if (!workspace) return;
    button.disabled = true;
    setWorkspaceStatus('Publishing to GitHub...');
    try {
      const result = await publishWorkspaceToGithub({
        token,
        files: exportedProjectFiles(workspace.files),
        target,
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
      form.classList.remove('open');
    } catch (error) {
      setWorkspaceStatus(error instanceof GithubPublishError ? error.message : 'Publishing to GitHub failed: the network or GitHub is unavailable.', true);
    } finally {
      token = '';
      button.disabled = false;
    }
  });
}

if (typeof module !== 'undefined') {
  module.exports = { publishWorkspaceToGithub, exportedProjectFiles, isPublishablePath, githubErrorMessage, GithubPublishError };
}
