// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const script = (name) => fs.readFileSync(path.join(__dirname, '../../frontend/js', name), 'utf8');

// The job scripts with a page of stand-in elements, and whatever else a test sets.
function page(extra = {}) {
  const elements = {};
  const context = vm.createContext({
    console: { error() {} },
    performance,
    setInterval,
    clearInterval,
    TextDecoder,
    document: { getElementById: (id) => (elements[id] ??= { id, disabled: false }) },
    files: {},
    funnyMessages: ['...'],
    trackAnalyticsEvent() {},
    saveCurrentFile() {},
    elapsedSeconds: () => 0,
    resetConsoleText() {},
    scrollJobIntoView() {},
    fetch: async () => { throw new Error('offline'); },
    ...extra,
  });
  vm.runInContext(script('build-test.js'), context);
  return { context, elements };
}

const fails = () => { throw new Error('broken'); };

for (const part of ['saveCurrentFile', 'resetConsoleText', 'scrollJobIntoView']) {
  test(`the buttons come back when ${part} fails`, async () => {
    const { context, elements } = page({ [part]: fails });
    await context.compileCode();
    await context.runTests();
    for (const id of ['compile-code', 'run-tests', 'scout-audit']) {
      assert.equal(elements[id].disabled, false, id);
    }
  });
}

test('scrolling to a job copes with missing parts of its panel', () => {
  const scrolled = [];
  const container = {
    clientHeight: 300,
    scrollTop: 0,
    getBoundingClientRect: () => ({ top: 100 }),
    scrollTo: ({ top }) => scrolled.push(top),
  };
  const context = vm.createContext({ document: { getElementById: () => container } });
  vm.runInContext(script('console-utils.js'), context);
  const button = (parts) => ({
    getBoundingClientRect: () => ({ top: 150 }),
    closest: (selector) => (selector === '.panel' ? { querySelector: (part) => parts[part] ?? null } : null),
  });

  context.scrollJobIntoView(null);
  context.scrollJobIntoView(button({}));
  assert.deepEqual(scrolled, [], 'no console: nothing to show');
  context.scrollJobIntoView(button({ '.console': { getBoundingClientRect: () => ({ bottom: 400 }) } }));
  assert.deepEqual(scrolled, [38], 'the button, with a small gap above it');
});
