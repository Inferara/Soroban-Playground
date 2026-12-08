// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const SCRIPT = fs.readFileSync(path.join(__dirname, '../../frontend/js/contract-access.js'), 'utf8');
const context = vm.createContext({ console: { warn() {} }, TextDecoder, Uint8Array });
vm.runInContext(SCRIPT, context);

// A small WASM assembler. `imports` are 'module.name' host functions; `functions` are [export name or
// null, the bytes of its code]. Functions are numbered from 0, the imported ones first.
const text = (value) => [value.length, ...Buffer.from(value)];
const section = (id, ...items) => {
  const body = [items.length, ...items.flat()];
  return [id, ...leb(body.length), ...body];
};
function leb(value) {
  const out = [];
  do {
    const low = value & 0x7f;
    value >>>= 7;
    out.push(value ? low | 0x80 : low);
  } while (value);
  return out;
}
function wasm(imports, functions) {
  const body = (code) => [0, ...code, 0x0b];
  return Uint8Array.from([
    0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
    ...section(1, [0x60, 0, 0]),
    ...section(2, ...imports.map((id) => [...text(id.split('.')[0]), ...text(id.split('.')[1]), 0, 0])),
    ...section(3, ...functions.map(() => [0])),
    ...section(7, ...functions.flatMap(([name], index) => (name ? [[...text(name), 0, imports.length + index]] : []))),
    ...section(10, ...functions.map(([, code]) => [...leb(body(code).length), ...body(code)])),
  ]);
}
const call = (index) => [0x10, index];
const access = (bytes) => {
  const result = context.contractFunctionAccess(bytes);
  return result && Object.fromEntries(result);
};

test('a function that only reads is told from one that writes, directly or through another', () => {
  // Host: 0 put, 1 get, 2 require_auth, 3 call. Own: 4 add, 5 get, 6 set, 7 (hidden helper), 8 bump,
  // 9 admin, 10 proxy.
  const bytes = wasm(['l._', 'l.1', 'a.0', 'd._'], [
    ['add', [0x41, 0x05, 0x1a]],
    ['get', call(1)],
    ['set', call(0)],
    [null, call(0)],
    ['bump', [...call(1), ...call(7)]],
    ['admin', call(2)],
    ['proxy', call(3)],
  ]);
  assert.deepEqual(access(bytes), {
    add: 'read', get: 'read', set: 'write', bump: 'write', admin: 'write', proxy: 'maybe',
  });
});

test('writing wins over maybe, whichever is met first', () => {
  const bytes = wasm(['l._', 'd._'], [
    ['a', [...call(0), ...call(1)]],
    ['b', [...call(1), ...call(0)]],
  ]);
  assert.deepEqual(access(bytes), { a: 'write', b: 'write' });
});

test('what is not known is not called reading', () => {
  assert.deepEqual(access(wasm(['l.z', 'q.0'], [['a', call(0)], ['b', call(1)]])), { a: 'maybe', b: 'maybe' });
  // Through a table.
  assert.deepEqual(access(wasm([], [['a', [0x41, 0, 0x11, 0, 0]]])), { a: 'maybe' });
});

test('functions that call each other are followed once', () => {
  assert.deepEqual(access(wasm(['l.2'], [['a', call(2)], ['b', [...call(1), ...call(0)]]])), { a: 'write', b: 'write' });
});

test('the bytes inside constants and tables of jumps are not read as calls', () => {
  // i64.const whose bytes hold 0x10, f64.const full of 0x10, br_table with a target 0x10.
  const code = [0x42, 0x90, 0x10, 0x1a, 0x44, ...Array(8).fill(0x10), 0x1a, 0x41, 0, 0x0e, 1, 0x10, 0x10];
  assert.deepEqual(access(wasm(['l._'], [['a', code]])), { a: 'read' });
});

test('WASM that cannot be read gives no answer', () => {
  assert.equal(access(Uint8Array.from([1, 2, 3])), null);
  const whole = wasm(['l._'], [['a', call(0)]]);
  assert.equal(access(whole.subarray(0, whole.length - 3)), null);
  assert.equal(access(wasm([], [['a', [0xfd, 0x0c]]])), null, 'an instruction contracts cannot use');
});

test("a Stellar asset's own contract", () => {
  assert.equal(context.assetContractAccess('decimals'), 'read');
  assert.equal(context.assetContractAccess('transfer'), 'write');
});
