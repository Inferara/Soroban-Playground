function normalizeLocalNetworkConfig(config) {
  const normalized = {
    rpcUrl: DEFAULT_LOCAL_NETWORK_CONFIG.rpcUrl,
    horizonUrl: DEFAULT_LOCAL_NETWORK_CONFIG.horizonUrl,
    networkPassphrase: DEFAULT_LOCAL_NETWORK_CONFIG.networkPassphrase,
  };
  if (!config || typeof config !== 'object') {
    return normalized;
  }
  if (typeof config.rpcUrl === 'string' && config.rpcUrl.trim()) {
    normalized.rpcUrl = config.rpcUrl.trim();
  }
  if (typeof config.horizonUrl === 'string' && config.horizonUrl.trim()) {
    normalized.horizonUrl = config.horizonUrl.trim();
  }
  if (typeof config.networkPassphrase === 'string' && config.networkPassphrase.trim()) {
    normalized.networkPassphrase = config.networkPassphrase.trim();
  }
  return normalized;
}

function loadLocalNetworkConfig() {
  try {
    const stored = localStorage.getItem(LOCAL_NETWORK_CONFIG_KEY);
    if (!stored) {
      return normalizeLocalNetworkConfig({});
    }
    const parsed = JSON.parse(stored);
    return normalizeLocalNetworkConfig(parsed);
  } catch (error) {
    console.error('Failed to load local network config:', error);
    return normalizeLocalNetworkConfig({});
  }
}

function saveLocalNetworkConfig(config) {
  localNetworkConfig = normalizeLocalNetworkConfig(config);
  localStorage.setItem(LOCAL_NETWORK_CONFIG_KEY, JSON.stringify(localNetworkConfig));
  return localNetworkConfig;
}

function shouldAllowHttp(url) {
  try {
    return new URL(url).protocol === 'http:';
  } catch {
    return typeof url === 'string' && url.trim().toLowerCase().startsWith('http://');
  }
}

function normalizeNetworkSelection(value) {
  return SUPPORTED_NETWORKS.has(value) ? value : 'TESTNET';
}

function getStoredNetworkSelection() {
  const stored = localStorage.getItem(SELECTED_NETWORK_KEY) || localStorage.getItem(LEGACY_EXPLORE_NETWORK_KEY);
  return normalizeNetworkSelection(stored);
}

function persistNetworkSelection(value) {
  const selected = normalizeNetworkSelection(value);
  localStorage.setItem(SELECTED_NETWORK_KEY, selected);
  // Keep writing the legacy key so existing behavior relying on it does not break.
  localStorage.setItem(LEGACY_EXPLORE_NETWORK_KEY, selected);
  return selected;
}

function syncNetworkSelectors(value) {
  const selected = normalizeNetworkSelection(value);
  const deploySelect = document.getElementById('deploy-network');
  const exploreSelect = document.getElementById('explore-network');
  if (deploySelect && deploySelect.value !== selected) {
    deploySelect.value = selected;
  }
  if (exploreSelect && exploreSelect.value !== selected) {
    exploreSelect.value = selected;
  }
}

function updateNetwork(value) {
  network = normalizeNetworkSelection(value);
  if (network === 'TESTNET') {
    rpcUrl = 'https://soroban-testnet.stellar.org';
    horizonUrl = 'https://horizon-testnet.stellar.org';
    networkPassphrase = StellarSdk.Networks.TESTNET;
  } else if (network === 'FUTURENET') {
    rpcUrl = 'https://rpc-futurenet.stellar.org';
    horizonUrl = 'https://horizon-futurenet.stellar.org';
    networkPassphrase = StellarSdk.Networks.FUTURENET || 'Test SDF Future Network ; October 2022';
  } else if (network === 'LOCAL') {
    const currentLocalConfig = normalizeLocalNetworkConfig(localNetworkConfig);
    rpcUrl = currentLocalConfig.rpcUrl;
    horizonUrl = currentLocalConfig.horizonUrl;
    networkPassphrase = currentLocalConfig.networkPassphrase;
  } else {
    rpcUrl = 'https://mainnet.sorobanrpc.com';
    horizonUrl = 'https://horizon.stellar.org';
    networkPassphrase = StellarSdk.Networks.PUBLIC;
  }
  rpc = new StellarSdk.rpc.Server(rpcUrl, { allowHttp: shouldAllowHttp(rpcUrl) });
  horizon = new StellarSdk.Horizon.Server(horizonUrl, { allowHttp: shouldAllowHttp(horizonUrl) });
}

function setActiveNetwork(value, options = {}) {
  const { persist = true, logToDeployConsole = false } = options;
  const selected = normalizeNetworkSelection(value);
  syncNetworkSelectors(selected);
  updateNetwork(selected);
  if (persist) {
    persistNetworkSelection(selected);
  }
  if (logToDeployConsole) {
    const deployConsole = document.getElementById('deploy-console');
    if (deployConsole) {
      deployConsole.innerHTML += `Network switched to ${network}<br />`;
    }
  }
}

async function loadSourceAccount(address) {
  try {
    return await rpc.getAccount(address);
  } catch (rpcError) {
    try {
      return await horizon.loadAccount(address);
    } catch (horizonError) {
      const rpcMessage = rpcError?.message || String(rpcError);
      const horizonMessage = horizonError?.message || String(horizonError);
      throw new Error(`Failed to load account ${address}. RPC: ${rpcMessage}. Horizon: ${horizonMessage}`);
    }
  }
}

function getLocalFriendbotUrlFromConfig() {
  const localConfig = normalizeLocalNetworkConfig(localNetworkConfig);
  const candidates = [localConfig.horizonUrl, localConfig.rpcUrl];
  for (const candidate of candidates) {
    if (!candidate) continue;
    try {
      const parsed = new URL(candidate);
      parsed.pathname = '/friendbot';
      parsed.search = '';
      parsed.hash = '';
      return parsed.toString().replace(/\/$/, '');
    } catch {
      // Ignore invalid candidate URL and try next.
    }
  }
  return null;
}

async function fundAddressOnNetwork(pubKey, networkName) {
  let friendbotUrl = friendbotUrls[networkName];
  if (networkName === 'LOCAL') {
    friendbotUrl = getLocalFriendbotUrlFromConfig();
    if (!friendbotUrl) {
      throw new Error('Local friendbot URL is not configured. Check Local/Custom settings.');
    }
    const separator = friendbotUrl.includes('?') ? '&' : '?';
    const url = `${friendbotUrl}${separator}addr=${encodeURIComponent(pubKey)}`;
    const response = await fetch(url);
    if (!response.ok) {
      const details = await response.text().catch(() => '');
      throw new Error(`Failed to fund LOCAL account, status ${response.status}${details ? `: ${details}` : ''}`);
    }
    return;
  }
  if (!friendbotUrl) return;
  const separator = friendbotUrl.includes('?') ? '&' : '?';
  const url = `${friendbotUrl}${separator}addr=${encodeURIComponent(pubKey)}`;
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`Failed to fund ${networkName} account, status ${response.status}`);
  }
}

async function resetCode() {
  const secret = localStorage.getItem('secretKey');
  const confirmed = await askToConfirm({
    title: 'Reset the editor?',
    message: "Everything this IDE keeps in this browser is deleted. This can't be undone. You stay signed in.",
    details: [
      ['Workspaces', 'All of them, with their code'],
      ...(secret ? [['Wallet', "The one kept in this browser, with its secret key. If you haven't saved a copy, it's lost forever."]] : []),
      ['Academy', 'Your progress'],
      ...(getMcpApiKey() ? [['MCP', 'The key. Your AI clients need the new one.']] : []),
      ['Settings', 'Network and theme'],
    ],
    confirmLabel: 'Delete everything',
    reveal: secret ? { buttonLabel: 'Export key first', label: 'Secret key', value: secret } : null,
  });
  if (!confirmed) return;
  localStorage.clear();
  window.location = "/";
}

function normalizeIntegerInput(value, type) {
  const trimmed = String(value).trim();
  if (!/^-?\d+$/.test(trimmed)) {
    throw new Error(`Value "${value}" is not a valid integer for type ${type}.`);
  }
  if (type.startsWith('u') && trimmed.startsWith('-')) {
    throw new Error(`Value "${value}" must be unsigned for type ${type}.`);
  }
  return trimmed;
}

function toScVal(val, type) {
  switch(type) {
    case 'string':
      return StellarSdk.nativeToScVal(val, { type: "string" });
    case 'i32':
    case 'i64':
    case 'i128':
    case 'i256':
    case 'u32':
    case 'u64':
    case 'u128':
    case 'u256': {
      return StellarSdk.nativeToScVal(normalizeIntegerInput(val, type), { type });
    }
    case 'bool': {
      if (typeof val === "string") {
        const lower = val.toLowerCase();
        if (lower === "true") return StellarSdk.nativeToScVal(true, { type: "bool" });
        if (lower === "false") return StellarSdk.nativeToScVal(false, { type: "bool" });
        throw new Error(`Value "${val}" is not a valid boolean.`);
      }
      return StellarSdk.nativeToScVal(!!val, { type: "bool" });
    }
    case 'address':
    case 'muxedaddress':
      return StellarSdk.nativeToScVal(val, { type: "address" });
    default:
      throw new Error(`Unsupported type: ${type}`);
  }
}

function createArgRow() {
  const row = document.createElement('div');
  row.className = 'arg-row';
  const input = document.createElement('input');
  input.type = 'text';
  input.placeholder = 'Argument value';
  const select = document.createElement('select');
  const argumentTypes = [
    { value: "string", label: "String" },
    { value: "bool", label: "Boolean" },
    { value: "address", label: "Address" },
    { value: "i32", label: "i32 (Integer)" },
    { value: "i64", label: "i64 (Integer)" },
    { value: "i128", label: "i128 (Integer)" },
    { value: "i256", label: "i256 (Integer)" },
    { value: "u32", label: "u32 (Unsigned)" },
    { value: "u64", label: "u64 (Unsigned)" },
    { value: "u128", label: "u128 (Unsigned)" },
    { value: "u256", label: "u256 (Unsigned)" },
  ];
  argumentTypes.forEach(type => {
    const option = document.createElement('option');
    option.value = type.value;
    option.textContent = type.label;
    select.appendChild(option);
  });
  const removeBtn = document.createElement('button');
  removeBtn.type = 'button';
  removeBtn.textContent = 'Remove';
  removeBtn.className = 'remove-btn';
  removeBtn.addEventListener('click', () => {
    row.remove();
  });
  row.appendChild(input);
  row.appendChild(select);
  row.appendChild(removeBtn);
  return row;
}

const funnyMessages = [
  '(making a cup of tea)',
  '(arguing with the Rust compiler)',
  '(having an existential crisis)',
  '(who would write code like this?)',
  '(so many bugs, so little time)',
  '(searching for a blockchain use case)',
  '(not enough caffeine in the world)',
  '(trying to merge master again)',
  '(asking ChatGPT to save me)',
  '(blaming it on the intern)',
  '(reading the Rust book again)',
  '(checking StackOverflow like its 1999)',
  '(pinging the dev in Discord)',
  '(waiting for cargo... still)',
  '(staring into the void())',
  '(I hope this is just for testnet)',
  '(praying to the compiler gods)',
  '(turning it off then on again)',
  '(explaining web3 to my professor again)',
  '(desperately googling error codes)',
  '(wondering if the bug is a feature)',
  '(updating dependencies and hoping for the best)',
  '(consulting ancient Rust scrolls)',
  '(rewriting everything from scratch)',
  '(trying to convince CTO this was a good idea)',
  '(looking up what "Soroban" actually means)',
  '(wondering if web2 was that bad after all)',
  '(trying to remember what this code even does)',
  '(adding "blockchain expert" to LinkedIn)',
  '(practicing mindfulness while cargo builds)',
  '(wondering if anyone actually reads these)',
  '(learning Rust ownership for the 17th time)',
  '(checking if "blockchain" still impresses VCs)',
  '(downgrading from coffee to energy drinks)',
  '(sending thoughts and prayers to cargo)',
  '(secretly hoping for a power outage)',
];

document.getElementById('add-arg-btn').addEventListener('click', () => {
  const argsContainer = document.getElementById('args-container');
  argsContainer.appendChild(createArgRow());
});

setActiveNetwork(getStoredNetworkSelection(), { persist: true });
document.getElementById('deploy-network').addEventListener('change', (e) => {
  setActiveNetwork(e.target.value, { persist: true, logToDeployConsole: true });
});
document.getElementById('explore-network').addEventListener('change', (e) => {
  setActiveNetwork(e.target.value, { persist: true });
});

function setShareStatus(message, isError = false) {
  const statusEl = document.getElementById('share-link-status');
  if (!statusEl) return;
  statusEl.textContent = message;
  statusEl.classList.toggle('error', isError);
}

function setLocalNetworkStatus(message, isError = false) {
  const statusEl = document.getElementById('local-network-status');
  if (!statusEl) return;
  statusEl.textContent = message;
  statusEl.classList.toggle('error', isError);
}

function setLocalNetworkInputs(config) {
  const rpcInput = document.getElementById('local-network-rpc-url');
  const horizonInput = document.getElementById('local-network-horizon-url');
  const passphraseInput = document.getElementById('local-network-passphrase');
  if (rpcInput) rpcInput.value = config.rpcUrl;
  if (horizonInput) horizonInput.value = config.horizonUrl;
  if (passphraseInput) passphraseInput.value = config.networkPassphrase;
}

function validateNetworkUrl(url, fieldName) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error(`${fieldName} must be a valid URL.`);
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error(`${fieldName} must use http or https.`);
  }
  // The hosted IDE only connects where its Content-Security-Policy allows (allowed-hosts.js).
  if (!isAllowedNetworkUrl(url)) {
    throw new Error(`${fieldName}: this IDE can only use a server on this computer (localhost) or one of the public endpoints listed under the settings. To use another host, run the IDE locally.`);
  }
}

function getLocalNetworkInputConfig() {
  const rpcInput = document.getElementById('local-network-rpc-url');
  const horizonInput = document.getElementById('local-network-horizon-url');
  const passphraseInput = document.getElementById('local-network-passphrase');
  if (!rpcInput || !horizonInput || !passphraseInput) return null;
  return {
    rpcUrl: rpcInput.value.trim(),
    horizonUrl: horizonInput.value.trim(),
    networkPassphrase: passphraseInput.value.trim(),
  };
}

function applyCurrentLocalNetworkConfig() {
  if (network === 'LOCAL') {
    updateNetwork('LOCAL');
  }
}

function handleSaveLocalNetworkConfig() {
  try {
    const inputConfig = getLocalNetworkInputConfig();
    if (!inputConfig) return;
    if (!inputConfig.rpcUrl || !inputConfig.horizonUrl || !inputConfig.networkPassphrase) {
      throw new Error('RPC URL, Horizon URL, and network passphrase are required.');
    }
    validateNetworkUrl(inputConfig.rpcUrl, 'RPC URL');
    validateNetworkUrl(inputConfig.horizonUrl, 'Horizon URL');
    saveLocalNetworkConfig(inputConfig);
    setLocalNetworkInputs(localNetworkConfig);
    applyCurrentLocalNetworkConfig();
    setLocalNetworkStatus('Local/custom network configuration saved.');
  } catch (error) {
    setLocalNetworkStatus(error.message || 'Failed to save local network configuration.', true);
  }
}

function handleResetLocalNetworkConfig() {
  saveLocalNetworkConfig(DEFAULT_LOCAL_NETWORK_CONFIG);
  setLocalNetworkInputs(localNetworkConfig);
  applyCurrentLocalNetworkConfig();
  setLocalNetworkStatus('Local/custom network configuration reset to defaults.');
}

function handleShareLink() {
  const input = document.getElementById('share-url-input');
  if (!input) return;
  const url = input.value.trim();
  if (!url) {
    setShareStatus('Paste a GitHub or Gist URL first.', true);
    return;
  }
  const shareUrl = `${window.location.origin}${window.location.pathname}?codeUrl=${encodeURIComponent(url)}`;
  navigator.clipboard.writeText(shareUrl).then(() => {
    setShareStatus('Shareable link copied to clipboard.');
  }).catch(() => {
    setShareStatus('Could not copy automatically. The link is ready to share.', true);
  });
}

function toRawUrl(url) {
  try {
    const u = new URL(url);
    if (u.hostname === "gist.github.com") {
      const parts = u.pathname.split("/").filter(Boolean);
      if (parts.length >= 2) {
        return `https://gist.githubusercontent.com/${parts[0]}/${parts[1]}/raw`;
      }
    }
    if (u.hostname === "github.com") {
      const parts = u.pathname.split("/").filter(Boolean); 
      if (parts.length >= 5 && parts[2] === "blob") {
        const [owner, repo, , branch, ...pathParts] = parts;
        return `https://raw.githubusercontent.com/${owner}/${repo}/refs/heads/${branch}/${pathParts.join("/")}`;
      }
    }
    return url;
  } catch {
    return url;
  }
}

function deriveWorkspaceNameFromPath(path, fallback = 'Workspace') {
  return sanitizeWorkspaceName(nameForImportedPath(path) || fallback);
}

function fileEntriesToWorkspaceFiles(fileEntries) {
  const workspaceFiles = {};
  fileEntries.forEach(({ path, content }) => {
    if (content === null || !shouldImportWorkspaceFile(path)) return;
    workspaceFiles[path] = content;
  });
  return workspaceFiles;
}

function shouldImportWorkspaceFile(path) {
  if (leftOutPart(path)) return false;
  const normalizedPath = normalizeFilePath(path);
  return normalizedPath !== 'Cargo.lock' && !normalizedPath.endsWith('/Cargo.lock');
}

function stripCommonLeadingDirectory(fileEntries) {
  if (fileEntries.length < 2) {
    return fileEntries;
  }

  const splitPaths = fileEntries.map((entry) => entry.path.split('/'));
  if (splitPaths.some((segments) => segments.length < 2)) {
    return fileEntries;
  }

  const rootSegment = splitPaths[0][0];
  if (!splitPaths.every((segments) => segments[0] === rootSegment)) {
    return fileEntries;
  }

  return fileEntries.map((entry) => ({
    ...entry,
    path: entry.path.split('/').slice(1).join('/'),
  }));
}

// Null if it isn't a text file.
async function readTextFile(file) {
  return textFromBytes(new Uint8Array(await file.arrayBuffer()));
}

async function readFileSelection(fileList) {
  const entries = [];
  for (const file of Array.from(fileList || [])) {
    if (!file) continue;
    const path = file.webkitRelativePath ? pathInChosenFolder(file.webkitRelativePath) : file.name;
    // A file that won't be imported isn't read: a .git folder can be large. The chosen folder's own
    // name doesn't count, it isn't part of the project.
    if (leftOutPart(file.webkitRelativePath ? path.split('/').slice(1).join('/') : path)) {
      entries.push({ path, content: null, leftOut: true });
      continue;
    }
    entries.push({
      path: normalizeFilePath(path),
      content: await readTextFile(file),
    });
  }
  return stripCommonLeadingDirectory(entries);
}

function readEntryFile(entry) {
  return new Promise((resolve, reject) => {
    entry.file(resolve, reject);
  });
}

function readAllDirectoryEntries(reader) {
  return new Promise((resolve, reject) => {
    const entries = [];
    const readBatch = () => {
      reader.readEntries((batch) => {
        if (!batch.length) {
          resolve(entries);
          return;
        }
        entries.push(...batch);
        readBatch();
      }, reject);
    };
    readBatch();
  });
}

async function readDroppedEntry(entry, prefix = '', isProjectFolder = false) {
  // As in readFileSelection, what won't be imported isn't read.
  const name = entry.isDirectory ? `${entry.name}/` : entry.name;
  if (!isProjectFolder && leftOutPart(name)) {
    return [{ path: `${prefix}${name}`, content: null, leftOut: true }];
  }

  if (entry.isFile) {
    const file = await readEntryFile(entry);
    return [{
      path: normalizeFilePath(`${prefix}${entry.name}`),
      content: await readTextFile(file),
    }];
  }

  if (entry.isDirectory) {
    const children = await readAllDirectoryEntries(entry.createReader());
    let collected = [];
    const nextPrefix = isProjectFolder ? pathInChosenFolder(`${entry.name}/`) : `${prefix}${entry.name}/`;
    for (const child of children) {
      collected = collected.concat(await readDroppedEntry(child, nextPrefix));
    }
    return collected;
  }

  return [];
}

async function collectDroppedWorkspaceFiles(dataTransfer) {
  const itemEntries = Array.from(dataTransfer?.items || [])
    .map((item) => item.webkitGetAsEntry?.())
    .filter(Boolean);

  if (itemEntries.length) {
    let collected = [];
    for (const entry of itemEntries) {
      const isProjectFolder = itemEntries.length === 1 && entry.isDirectory;
      collected = collected.concat(await readDroppedEntry(entry, '', isProjectFolder));
    }
    return stripCommonLeadingDirectory(collected);
  }

  return readFileSelection(dataTransfer?.files || []);
}

async function importFileEntriesIntoActiveWorkspace(fileEntries) {
  const entries = stripCommonLeadingDirectory(fileEntries);
  const skipped = [
    skippedFilesMessage(entries.filter((entry) => entry.content === null && !entry.leftOut).map((entry) => entry.path)),
    leftOutMessage(entries.filter((entry) => entry.leftOut).map((entry) => leftOutPart(entry.path) || entry.path)),
  ].filter(Boolean).join(' ');
  const workspaceFiles = fileEntriesToWorkspaceFiles(entries);
  if (skipped && !Object.keys(workspaceFiles).length) {
    throw new Error(skipped);
  }
  mergeFilesIntoActiveWorkspace(workspaceFiles);
  setWorkspaceStatus(`Imported ${Object.keys(workspaceFiles).length} file(s) into the active workspace. ${skipped}`.trim());
}

function downloadBlob(blob, fileName) {
  const link = document.createElement('a');
  const url = window.URL.createObjectURL(blob);
  link.href = url;
  link.download = fileName;
  link.click();
  setTimeout(() => window.URL.revokeObjectURL(url), 0);
}

function slugifyWorkspaceName(name) {
  return sanitizeWorkspaceName(name)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '') || 'workspace';
}

function downloadActiveWorkspaceZip() {
  const workspace = getActiveWorkspace();
  if (!workspace) return;
  if (!window.fflate) {
    throw new Error('ZIP export is not available right now.');
  }

  const zipEntries = {};
  // With a .gitignore and a note on continuing locally, unless the project has its own.
  Object.entries(exportedProjectFiles(workspace.files, { withNote: true })).forEach(([filePath, content]) => {
    zipEntries[filePath] = window.fflate.strToU8(content);
  });

  const archive = window.fflate.zipSync(zipEntries, { level: 6 });
  downloadBlob(new Blob([archive], { type: 'application/zip' }), `${slugifyWorkspaceName(workspace.name)}.zip`);
}

async function uploadWorkspaceZip(file) {
  if (!window.fflate) {
    throw new Error('ZIP import is not available right now.');
  }

  const buffer = await file.arrayBuffer();
  const unzipped = window.fflate.unzipSync(new Uint8Array(buffer));

  const { files: importedFiles, notText, leftOut } = workspaceFilesFromZip(unzipped);
  const skipped = [skippedFilesMessage(notText), leftOutMessage(leftOut)].filter(Boolean).join(' ');

  if (!Object.keys(importedFiles).length) {
    throw new Error(`The ZIP file contained no usable files. ${skipped}`.trim());
  }

  const name = file.name.replace(/\.zip$/i, '') || 'Imported Workspace';
  await createWorkspace(name, importedFiles, { type: 'zip' });
  setWorkspaceStatus(`Imported "${name}" from ZIP (${Object.keys(importedFiles).length} files). ${skipped}`.trim());
}

function encodeGithubContentPath(path) {
  return path.split('/').filter(Boolean).map((segment) => encodeURIComponent(segment)).join('/');
}

async function fetchGithubApiJson(url) {
  const response = await fetch(url, {
    headers: {
      Accept: 'application/vnd.github+json',
    },
  });
  const payload = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(payload?.message || `GitHub request failed (${response.status}).`);
  }
  return payload;
}

async function fetchGithubFileText(downloadUrl) {
  const response = await fetch(downloadUrl);
  if (!response.ok) {
    throw new Error(`Failed to fetch GitHub file (${response.status}).`);
  }
  return textFromBytes(new Uint8Array(await response.arrayBuffer()));
}

function parseGithubWorkspaceUrl(url) {
  try {
    const parsed = new URL(url);
    if (parsed.hostname !== 'github.com') {
      return null;
    }

    const parts = parsed.pathname.split('/').filter(Boolean);
    if (parts.length < 2) {
      return null;
    }

    const [owner, repo, type, ref, ...rest] = parts;
    if (!type) {
      return { owner, repo, type: 'repo', ref: null, path: '' };
    }
    if (type === 'tree' || type === 'blob') {
      if (!ref) {
        return null;
      }
      return { owner, repo, type, ref, path: rest.join('/') };
    }

    return { owner, repo, type: 'repo', ref: null, path: '' };
  } catch {
    return null;
  }
}

// What isn't imported because of its name goes into `leftOut`.
async function fetchGithubWorkspaceFiles(owner, repo, ref, rootPath = '', leftOut = []) {
  const workspaceFiles = {};

  async function walk(currentPath) {
    const suffix = currentPath ? `/${encodeGithubContentPath(currentPath)}` : '';
    const payload = await fetchGithubApiJson(`https://api.github.com/repos/${owner}/${repo}/contents${suffix}?ref=${encodeURIComponent(ref)}`);

    if (Array.isArray(payload)) {
      for (const item of payload) {
        const relativePath = rootPath ? item.path.slice(rootPath.length).replace(/^\/+/, '') : item.path;
        const leftOutItem = leftOutPart(item.type === 'dir' ? `${relativePath}/` : relativePath);
        if (leftOutItem) {
          leftOut.push(leftOutItem);
        } else if (item.type === 'dir') {
          await walk(item.path);
        } else if (item.type === 'file' && item.download_url) {
          if (!shouldImportWorkspaceFile(relativePath || item.name)) continue;
          const content = await fetchGithubFileText(item.download_url);
          if (content !== null) workspaceFiles[normalizeFilePath(relativePath || item.name)] = content;
        }
      }
      return;
    }

    if (payload.type === 'file' && payload.download_url) {
      const relativePath = rootPath
        ? currentPath.slice(rootPath.length).replace(/^\/+/, '')
        : currentPath || payload.name;
      if (leftOutPart(relativePath || payload.name)) leftOut.push(relativePath || payload.name);
      if (!shouldImportWorkspaceFile(relativePath || payload.name)) return;
      const content = await fetchGithubFileText(payload.download_url);
      if (content === null) return;
      workspaceFiles[normalizeFilePath(relativePath || payload.name)] = content;
      await addModulesOf(content);
    }
  }

  // A single file can be one of several: `mod test;` is in test.rs beside it.
  async function addModulesOf(code) {
    const wanted = modulesOfRustFile(code).map((name) => `${name}.rs`);
    if (!wanted.length) return;
    const folder = rootPath.split('/').slice(0, -1).join('/');
    const suffix = folder ? `/${encodeGithubContentPath(folder)}` : '';
    try {
      const items = await fetchGithubApiJson(`https://api.github.com/repos/${owner}/${repo}/contents${suffix}?ref=${encodeURIComponent(ref)}`);
      for (const item of items) {
        if (item.type !== 'file' || !wanted.includes(item.name)) continue;
        const content = await fetchGithubFileText(item.download_url);
        if (content !== null) workspaceFiles[item.name] = content;
      }
    } catch (error) {
      console.warn('The modules of the imported file could not be fetched', error);
    }
  }

  await walk(rootPath);
  return workspaceFiles;
}

async function loadWorkspaceFromGithub(url, options = {}) {
  const parsed = parseGithubWorkspaceUrl(url);
  if (!parsed) {
    throw new Error('Paste a GitHub repository, tree, or file URL.');
  }

  const repoInfo = await fetchGithubApiJson(`https://api.github.com/repos/${parsed.owner}/${parsed.repo}`);
  const ref = parsed.ref || repoInfo.default_branch;
  const workspaceName = deriveWorkspaceNameFromPath(parsed.path || repoInfo.name, repoInfo.name);
  const leftOut = [];
  let importedFiles = await fetchGithubWorkspaceFiles(parsed.owner, parsed.repo, ref, parsed.path || '', leftOut);
  const source = {
    type: 'github',
    url,
    owner: parsed.owner,
    repo: parsed.repo,
    ref,
    path: parsed.path || '',
  };

  if (!Object.keys(importedFiles).length) {
    throw new Error(`No files were found in that GitHub location. ${leftOutMessage(leftOut)}`.trim());
  }

  if (!importedFiles['Cargo.toml']) {
    // A file called lib.rs is the contract; otherwise the first one is, as the modules it names
    // come after it.
    const mainPath = importedFiles['lib.rs'] !== undefined || parsed.type !== 'blob'
      ? getMainSourcePath(importedFiles)
      : Object.keys(importedFiles)[0];
    importedFiles = projectFromImportedFiles(importedFiles, await loadDefaultFiles(), mainPath);
  }

  if (options.createNew === false) {
    replaceActiveWorkspaceFiles(importedFiles, {
      name: workspaceName,
      preferredFile: getMainSourcePath(importedFiles),
      source,
    });
  } else {
    await createWorkspace(workspaceName, importedFiles, source);
  }

  setWorkspaceStatus(`Imported ${Object.keys(importedFiles).length} file(s) from GitHub. ${leftOutMessage(leftOut)}`.trim());
}

async function loadWorkspaceFromUrl(url, options = {}) {
  const parsedGithub = parseGithubWorkspaceUrl(url);
  if (parsedGithub) {
    await loadWorkspaceFromGithub(url, options);
    return;
  }

  const fixedCodeUrl = toRawUrl(url);
  const response = await fetch(fixedCodeUrl);
  if (!response.ok) {
    throw new Error(`Failed to fetch shared code (${response.status}).`);
  }

  const code = await response.text();
  const mainSourcePath = 'src/lib.rs';
  const importedFiles = projectFromImportedFiles({ [mainSourcePath]: code }, await loadDefaultFiles(), mainSourcePath);
  const workspaceName = sanitizeWorkspaceName(nameForImportedUrl(fixedCodeUrl) || 'Imported Workspace');

  if (options.createNew === false) {
    replaceActiveWorkspaceFiles(importedFiles, {
      name: workspaceName,
      preferredFile: mainSourcePath,
      source: { type: 'url', url },
    });
  } else {
    await createWorkspace(
      workspaceName,
      importedFiles,
      { type: 'url', url }
    );
  }

  setWorkspaceStatus('Imported shared code into a workspace.');
}
