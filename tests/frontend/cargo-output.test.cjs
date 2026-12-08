// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { outputLineKind, problemsInOutput } = require('../../frontend/js/cargo-output.js');

test('the colour of a line', () => {
  for (const line of ['error[E0432]: unresolved imports', 'error: could not compile', ' error: after a keep-alive space', 'test test::a ... FAILED', "thread 'test::a' (7) panicked at src/test.rs:3:5:", 'Test Errors:']) {
    assert.equal(outputLineKind(line), 'error', line);
  }
  for (const line of ['warning: unused variable', 'warning[E0001]: x']) assert.equal(outputLineKind(line), 'warning', line);
  for (const line of ['   Compiling error-code v1.0', 'test test::error ... ok', 'running 1 test', '']) assert.equal(outputLineKind(line), '', line);
});

test('an error in a file', () => {
  const output = [
    'error[E0432]: unresolved imports `crate::ExampleContract`',
    ' --> src/test.rs:2:13',
    '  |',
    '2 | use crate::{ExampleContract, ExampleContractClient};',
    '  |             ^^^^^^^^^^^^^^^ no `ExampleContract` in the root',
    '',
    'error: could not compile `project` (lib test) due to 1 previous error',
  ].join('\n');
  assert.deepEqual(problemsInOutput(output), [{
    severity: 'error', message: 'unresolved imports `crate::ExampleContract`', path: 'src/test.rs', line: 2, column: 13, length: 15,
  }]);
});

test("Scout's warnings, with their colours, once each", () => {
  const warning = '\u001b[33mwarning\u001b[0m: [CRITICAL] This addition operation could overflow.\n  \u001b[34m-->\u001b[0m src/lib.rs:11:9\n   |\n11 |         a + b\n   |         ^^^^^\n';
  assert.deepEqual(problemsInOutput(warning + warning), [{
    severity: 'warning', message: '[CRITICAL] This addition operation could overflow.', path: 'src/lib.rs', line: 11, column: 9, length: 5,
  }]);
});

test('only the first place of a problem', () => {
  const output = 'error[E0428]: the name `A` is defined twice\n --> src/lib.rs:5:1\n  |\nnote: see\n --> src/other.rs:1:1\n';
  assert.deepEqual(problemsInOutput(output).map((problem) => problem.path), ['src/lib.rs']);
});

test('a test that failed', () => {
  const output = "thread 'test::adds' (12) panicked at src/test.rs:15:5:\nassertion `left == right` failed\n";
  assert.deepEqual(problemsInOutput(output), [{
    severity: 'error', message: 'assertion `left == right` failed', path: 'src/test.rs', line: 15, column: 5, length: 0,
  }]);
});
