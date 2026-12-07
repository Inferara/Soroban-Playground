// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { portalTagsForScoutReport } = require('../../frontend/js/portal-links.js');

const warned = (...lints) => lints.map((lint) => `  = note: \`#[warn(${lint})]\` on by default
`).join('');

test('each kind of finding is linked once', () => {
  assert.deepEqual(
    portalTagsForScoutReport(warned('unsafe_unwrap', 'divide_before_multiply', 'unsafe_expect')),
    ['Rust', 'Rounding'],
  );
});

test('a finding with no tag of its own gets no link', () => {
  assert.deepEqual(portalTagsForScoutReport(warned('integer_overflow_or_underflow', 'front_running', 'token_interface_events')), []);
});
