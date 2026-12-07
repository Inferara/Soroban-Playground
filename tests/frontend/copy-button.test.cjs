// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { createCopyButton, COPY_RESULT_MS } = require('../../frontend/js/copy-button.js');

function element() {
  const listeners = {};
  return {
    attributes: {},
    setAttribute(name, value) { this.attributes[name] = value; },
    appendChild() {},
    addEventListener(type, listener) { listeners[type] = listener; },
    click: () => listeners.click(),
  };
}

function button(t, writeText, getText) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  globalThis.document = { createElement: element };
  Object.defineProperty(globalThis, 'navigator', { value: { clipboard: { writeText } }, configurable: true });
  return createCopyButton(getText, 'Copy the output');
}

test('a copy button copies the text as it is at the click, and says so for a moment', async (t) => {
  const copied = [];
  let text = 'early';
  const copy = button(t, async (value) => { copied.push(value); }, () => text);
  assert.equal(copy.type, 'button');
  assert.equal(copy.attributes['aria-label'], 'Copy the output');
  text = 'test result: ok';
  await copy.click();
  assert.deepEqual(copied, ['test result: ok']);
  assert.equal(copy.attributes['aria-label'], 'Copied');
  t.mock.timers.tick(COPY_RESULT_MS);
  assert.equal(copy.attributes['aria-label'], 'Copy the output');
});

test('a copy button says when the browser refuses', async (t) => {
  const copy = button(t, async () => { throw new Error('denied'); }, () => 'x');
  await copy.click();
  assert.match(copy.attributes['aria-label'], /Couldn't copy/);
});
