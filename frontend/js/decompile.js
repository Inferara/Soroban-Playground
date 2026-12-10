// The Decompile panel: a contract's WebAssembly back into Rust-like code, by the Stellar Security
// Portal's decompiler (its Dev Tools service, soroban-ret). The browser asks it directly; the
// server's Content-Security-Policy allows that one origin (src/csp.rs, DECOMPILER_ORIGIN), and the
// portal answers only the portal and this IDE.
//
// What it decompiles: the last build (build-test.js keeps it in lastBuiltWasm), a .wasm file, or
// a contract on testnet or mainnet, which the portal fetches itself. Everything it answers is
// shown as text, never as markup: it comes from someone else's contract.

const DECOMPILER_API = 'https://stellarsecurityportal.com/devtools/api/dev-tools';

// The portal takes requests of up to 5 MB, and base64 is a third bigger. Contracts are far smaller.
const DECOMPILE_MAX_WASM_BYTES = 3 * 1024 * 1024;
const DECOMPILE_TIMEOUT_MS = 90 * 1000;
const CONTRACT_ADDRESS = /^C[A-Z2-7]{55}$/;

let decompileResult = null;
let decompileView = 'source';

function bytesToBase64(bytes) {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

// The text of one view of an answer.
function decompileViewText(result, view) {
  if (!result) return '';
  if (view === 'wat') return result.wat || '';
  if (view === 'summary') {
    const info = result.contract_info || {};
    const lines = [];
    if (result.sdk_version) lines.push(`Soroban SDK: ${result.sdk_version}`);
    lines.push(`Size: ${Number(result.wasm_size || 0).toLocaleString('en')} bytes`);
    if (result.wasm_hash) lines.push(`WASM hash: ${result.wasm_hash}`);
    if ((result.standard_interfaces || []).length) lines.push(`Interfaces: ${result.standard_interfaces.join(', ')}`);
    lines.push('', `Functions (${(info.functions || []).length}):`);
    for (const fn of info.functions || []) {
      const params = (fn.params || []).map((p) => `${p.name}: ${p.type_name}`).join(', ');
      const returns = fn.return_type ? ` -> ${fn.return_type}` : '';
      const notes = [fn.is_constructor && 'constructor', fn.is_check_auth && 'check_auth', !fn.body_recovered && 'body not recovered']
        .filter(Boolean);
      lines.push(`  ${fn.name}(${params})${returns}${notes.length ? `  [${notes.join(', ')}]` : ''}`);
    }
    lines.push('', `Types (${(info.types || []).length}):`);
    for (const type of info.types || []) lines.push(`  ${type.kind} ${type.name}`);
    lines.push('', `Decompiled by ${result.engine || 'soroban-ret'} ${result.engine_version || ''}`.trimEnd());
    return lines.join('\n');
  }
  return result.source || '';
}

// The error an answer that isn't 2xx carries ({ error, kind }), or its status.
async function decompileError(response) {
  let text = '';
  try {
    text = await response.text();
    const parsed = JSON.parse(text);
    if (parsed && typeof parsed.error === 'string') return parsed.error;
  } catch (error) {
    // Not JSON: the text, or the status below.
  }
  return text.trim().slice(0, 300) || `The decompiler answered ${response.status}.`;
}

// The request for what was chosen, or a message saying what's missing.
async function decompileRequest(source, inputs) {
  if (source === 'address') {
    const address = (inputs.address || '').trim();
    if (!CONTRACT_ADDRESS.test(address)) return { message: 'Enter a contract address: C followed by 55 letters and digits.' };
    const network = inputs.network === 'mainnet' ? 'mainnet' : 'testnet';
    return { path: '/address', body: { address, network } };
  }
  let bytes;
  if (source === 'file') {
    if (!inputs.file) return { message: 'Choose a .wasm file first.' };
    if (inputs.file.size > DECOMPILE_MAX_WASM_BYTES) return { message: 'That file is too big for the decompiler (3 MB at most).' };
    bytes = new Uint8Array(await inputs.file.arrayBuffer());
  } else {
    if (!inputs.build) return { message: 'Nothing built yet. Build the contract first (BUILD).' };
    bytes = inputs.build.bytes;
  }
  if (bytes.length < 8 || bytes[0] !== 0 || bytes[1] !== 0x61 || bytes[2] !== 0x73 || bytes[3] !== 0x6d) {
    return { message: "That isn't a WebAssembly file." };
  }
  return { path: '/disassemble', body: { wasm_base64: bytesToBase64(bytes) } };
}

async function runDecompile(request, fetchImpl = fetch) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), DECOMPILE_TIMEOUT_MS);
  try {
    const response = await fetchImpl(`${DECOMPILER_API}${request.path}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(request.body),
      credentials: 'omit',
      signal: controller.signal,
    });
    if (!response.ok) return { error: await decompileError(response) };
    return { result: await response.json() };
  } catch (error) {
    if (error && error.name === 'AbortError') return { error: "The decompiler didn't answer in time. Please try again." };
    return { error: "The decompiler couldn't be reached. Please try again in a few minutes." };
  } finally {
    clearTimeout(timer);
  }
}

function showDecompileView(view) {
  decompileView = view;
  document.querySelectorAll('.decompile-view').forEach((button) => {
    const active = button.dataset.view === view;
    button.classList.toggle('active', active);
    button.setAttribute('aria-selected', String(active));
  });
  const output = document.getElementById('decompile-output');
  if (output) output.textContent = decompileViewText(decompileResult, view);
}

function showDecompileResult(result) {
  decompileResult = result;
  const warnings = document.getElementById('decompile-warnings');
  if (warnings) {
    warnings.replaceChildren();
    for (const warning of result.warnings || []) {
      const item = document.createElement('li');
      item.textContent = warning;
      warnings.append(item);
    }
  }
  document.getElementById('decompile-result').hidden = false;
  showDecompileView(decompileView);
}

function chosenDecompileSource() {
  const checked = document.querySelector('input[name="decompile-source"]:checked');
  return checked ? checked.value : 'build';
}

// The panel shows the input for the chosen source, and the last build's name.
function refreshDecompileInputs() {
  const source = chosenDecompileSource();
  document.querySelectorAll('.decompile-input').forEach((input) => {
    input.hidden = input.dataset.source !== source;
  });
  const name = document.getElementById('decompile-build-name');
  if (name && typeof lastBuiltWasm !== 'undefined' && lastBuiltWasm) {
    name.textContent = `${lastBuiltWasm.name}.wasm (${lastBuiltWasm.bytes.length.toLocaleString('en')} bytes)`;
  }
}

function initDecompile() {
  const button = document.getElementById('decompile-button');
  if (!button) return;
  document.querySelectorAll('input[name="decompile-source"]').forEach((radio) => {
    radio.addEventListener('change', refreshDecompileInputs);
  });
  document.querySelectorAll('.decompile-view').forEach((view) => {
    view.addEventListener('click', () => showDecompileView(view.dataset.view));
  });
  document.querySelector('.sidebar-icon[data-panel="decompile"]')?.addEventListener('click', refreshDecompileInputs);
  button.addEventListener('click', async () => {
    const status = document.getElementById('decompile-status');
    const request = await decompileRequest(chosenDecompileSource(), {
      build: typeof lastBuiltWasm !== 'undefined' ? lastBuiltWasm : null,
      file: document.getElementById('decompile-file').files[0] || null,
      address: document.getElementById('decompile-address').value,
      network: document.getElementById('decompile-network').value,
    });
    if (request.message) {
      status.textContent = request.message;
      return;
    }
    button.disabled = true;
    status.textContent = 'Decompiling…';
    const answer = await runDecompile(request);
    button.disabled = false;
    if (answer.error) {
      status.textContent = answer.error;
      return;
    }
    const seconds = (Number(answer.result.elapsed_ms || 0) / 1000).toFixed(1);
    status.textContent = answer.result.is_soroban === false
      ? `Done in ${seconds}s. This doesn't look like a Soroban contract.`
      : `Done in ${seconds}s.`;
    showDecompileResult(answer.result);
  });
  refreshDecompileInputs();
}

if (typeof module !== 'undefined') {
  module.exports = { DECOMPILER_API, decompileRequest, decompileViewText, runDecompile, bytesToBase64 };
} else {
  initDecompile();
}
