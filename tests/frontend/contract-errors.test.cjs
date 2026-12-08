// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { explainContractError } = require('../../frontend/js/contract-errors.js');

test('a panic', () => {
  const message = 'HostError: Error(WasmVm, InvalidAction)\n\nEvent log (newest first):\n   0: [Diagnostic Event] topics:[error, Error(WasmVm, InvalidAction)]';
  assert.match(explainContractError(message), /panicked/);
});

test("one of the contract's own errors, with its name if it has one", () => {
  const message = 'HostError: Error(Contract, #7)';
  assert.equal(explainContractError(message, (code) => (code === 7 ? 'NotAdmin' : null)), 'The contract refused the call with its error 7 (NotAdmin).');
  assert.equal(explainContractError(message), 'The contract refused the call with its error 7.');
});

test('the error the call ended with, not the one that led to it', () => {
  assert.match(explainContractError('HostError: Error(Contract, #3)\n 1: Error(WasmVm, InvalidAction)'), /its error 3/);
});

test('nothing to add', () => {
  for (const message of ['Failed to fetch', 'HostError: Error(Value, InvalidInput)', '', undefined]) {
    assert.equal(explainContractError(message), null);
  }
});
