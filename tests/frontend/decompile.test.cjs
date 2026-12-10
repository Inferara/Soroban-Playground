// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { DECOMPILER_API, decompileRequest, decompileViewText, runDecompile, bytesToBase64 } = require('../../frontend/js/decompile.js');

const WASM = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x2a]);

test('the decompiler is the portal Dev Tools service', () => {
  assert.equal(DECOMPILER_API, 'https://stellarsecurityportal.com/devtools/api/dev-tools');
});

test('the last build is sent as base64 to /disassemble', async () => {
  const request = await decompileRequest('build', { build: { name: 'hello', bytes: WASM } });
  assert.deepEqual(request, { path: '/disassemble', body: { wasm_base64: bytesToBase64(WASM) } });
  assert.equal(Buffer.from(request.body.wasm_base64, 'base64').toString('hex'), Buffer.from(WASM).toString('hex'));
});

test('nothing built, no file, or not WebAssembly: a message and no request', async () => {
  assert.match((await decompileRequest('build', { build: null })).message, /Build the contract first/);
  assert.match((await decompileRequest('file', { file: null })).message, /Choose a \.wasm file/);
  const text = { size: 5, arrayBuffer: async () => new TextEncoder().encode('hello').buffer };
  assert.match((await decompileRequest('file', { file: text })).message, /isn't a WebAssembly file/);
  const huge = { size: 4 * 1024 * 1024, arrayBuffer: async () => { throw new Error('not read'); } };
  assert.match((await decompileRequest('file', { file: huge })).message, /too big/);
});

test('a file is read and sent like a build', async () => {
  const file = { size: WASM.length, arrayBuffer: async () => WASM.buffer.slice(0) };
  assert.equal((await decompileRequest('file', { file })).body.wasm_base64, bytesToBase64(WASM));
});

test('an address goes to /address, and only testnet or mainnet', async () => {
  const address = `C${'A'.repeat(55)}`;
  assert.deepEqual(await decompileRequest('address', { address: ` ${address} `, network: 'mainnet' }), {
    path: '/address',
    body: { address, network: 'mainnet' },
  });
  assert.equal((await decompileRequest('address', { address, network: 'futurenet' })).body.network, 'testnet');
  assert.match((await decompileRequest('address', { address: 'GABC', network: 'testnet' })).message, /contract address/);
});

test('the request is posted without cookies, and the portal error is shown', async () => {
  const seen = [];
  const fetchImpl = async (url, init) => {
    seen.push([url, init]);
    return new Response(JSON.stringify({ error: 'Contract not found', kind: 'not_found' }), { status: 404 });
  };
  const answer = await runDecompile({ path: '/address', body: { address: 'C', network: 'testnet' } }, fetchImpl);
  assert.deepEqual(answer, { error: 'Contract not found' });
  assert.equal(seen[0][0], `${DECOMPILER_API}/address`);
  assert.equal(seen[0][1].credentials, 'omit');
  assert.equal(seen[0][1].method, 'POST');
  const down = await runDecompile({ path: '/disassemble', body: {} }, async () => { throw new TypeError('Failed to fetch'); });
  assert.match(down.error, /couldn't be reached/);
});

test('the views: Rust, WAT and a summary', () => {
  const result = {
    source: 'pub fn hello() {}',
    wat: '(module)',
    wasm_size: 1234,
    sdk_version: '22.0.8',
    standard_interfaces: [],
    contract_info: {
      functions: [{ name: 'hello', params: [{ name: 'to', type_name: 'Symbol' }], return_type: 'Vec<Symbol>', body_recovered: true }],
      types: [{ name: 'DataKey', kind: 'enum' }],
    },
    engine: 'builtin',
    engine_version: '0.0.4',
  };
  assert.equal(decompileViewText(result, 'source'), 'pub fn hello() {}');
  assert.equal(decompileViewText(result, 'wat'), '(module)');
  const summary = decompileViewText(result, 'summary');
  assert.match(summary, /hello\(to: Symbol\) -> Vec<Symbol>/);
  assert.match(summary, /enum DataKey/);
  assert.match(summary, /Size: 1,234 bytes/);
  assert.equal(decompileViewText(null, 'source'), '');
});
