// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { markdownLines, markdownParts } = require('../../frontend/js/ai-markdown.js');

test("the tester's answer", () => {
  assert.deepEqual(markdownParts('Test suite passed: **2 passed, 0 failed**.'), [
    { type: 'text', text: 'Test suite passed: ' },
    { type: 'bold', text: '2 passed, 0 failed' },
    { type: 'text', text: '.' },
  ]);
  assert.deepEqual(markdownParts('Added `add_x` to `src/test.rs`').filter((part) => part.type === 'code').map((part) => part.text), ['add_x', 'src/test.rs']);
});

test('what only looks like Markdown stays', () => {
  for (const text of ['2 ** 3 ** 4', 'snake_case_name', 'a * b * c', '[x](javascript:alert(1))', '']) {
    assert.deepEqual(markdownParts(text).map((part) => part.type).filter((type) => type !== 'text'), []);
  }
});

test('links', () => {
  assert.deepEqual(markdownParts('[docs](https://example.com/a)'), [{ type: 'link', text: 'docs', href: 'https://example.com/a' }]);
});

test('lines', () => {
  assert.deepEqual(markdownLines('## Done\n- one\n  1. two\n\n```rust\nlet **a** = 1;\n```\nend'), [
    { type: 'heading', text: 'Done' },
    { type: 'item', indent: 0, marker: '•', text: 'one' },
    { type: 'item', indent: 2, marker: '1.', text: 'two' },
    { type: 'text', text: '' },
    { type: 'code', text: 'let **a** = 1;' },
    { type: 'text', text: 'end' },
  ]);
  assert.deepEqual(markdownLines('```\nunfinished'), [{ type: 'code', text: 'unfinished' }]);
});
