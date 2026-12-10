// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  signInRefusalMessage,
  describeFailedResponse,
  setSignInState,
  takeSignInResult,
  SIGN_IN_ENDED,
  SIGN_IN_RESULT_MESSAGES,
} = require('../../frontend/js/sign-in.js');

const SIGN_IN = 'Sign in with Google or Discord to build, test, run Scout and use the AI assistant.';

const refusal = () => new Response(JSON.stringify({ error: SIGN_IN, code: 'sign_in_required' }), { status: 401 });

test('a sign-in refusal is shown as its sentence', async () => {
  assert.equal(await signInRefusalMessage(refusal()), SIGN_IN);
  assert.deepEqual(await describeFailedResponse(refusal(), 'Tests failed'), { text: SIGN_IN, status: 'Please sign in first.' });
});

test('a refusal while signed in means the sign-in ended: the header and the status say so', async () => {
  const shown = [];
  const element = () => ({ append() {}, setAttribute() {}, addEventListener() {} });
  const slot = { replaceChildren: () => shown.push([]), append: (...nodes) => shown.at(-1).push(...nodes) };
  globalThis.document = { getElementById: () => slot, createElement: element };
  try {
    setSignInState({ signInRequired: true, signedIn: true, name: 'Ada' });
    assert.deepEqual(shown.at(-1).map((node) => node.textContent), ['Ada', 'Sign out']);

    const failure = await describeFailedResponse(refusal(), 'Compilation failed: 0s');
    assert.deepEqual(failure, { text: SIGN_IN_ENDED, status: 'Signed out. Please sign in again.' });
    assert.deepEqual(shown.at(-1).map((node) => node.textContent), ['Sign in with', 'Google', 'Discord', SIGN_IN_ENDED]);

    const times = shown.length;
    assert.equal(await signInRefusalMessage(refusal()), SIGN_IN_ENDED);
    assert.equal(shown.length, times, 'the next refusal has nothing new to show');

    setSignInState({ signInRequired: true, signedIn: true, name: 'Ada' });
    assert.deepEqual(shown.at(-1).map((node) => node.textContent), ['Ada', 'Sign out'], 'signed in again in another tab');
  } finally {
    delete globalThis.document;
  }
});

test('other failures keep their own text', async () => {
  const busy = new Response('The build queue is full right now.', { status: 429 });
  assert.equal(await signInRefusalMessage(busy), null);
  assert.deepEqual(await describeFailedResponse(busy, 'Tests failed'), { text: 'The build queue is full right now.', status: 'Tests failed' });
  const otherUnauthorized = new Response('Missing bearer token', { status: 401 });
  assert.equal((await describeFailedResponse(otherUnauthorized)).text, 'Missing bearer token');
  const otherJson = new Response(JSON.stringify({ error: 'nope' }), { status: 401 });
  assert.equal((await describeFailedResponse(otherJson)).text, JSON.stringify({ error: 'nope' }));
});

test('the sign-in result in the address is read once and removed', () => {
  const replaced = [];
  const history = { replaceState: (_state, _title, url) => replaced.push(url) };
  const message = takeSignInResult({ href: 'https://ide.example/?signin=disabled&x=1#build' }, history);
  assert.equal(message, SIGN_IN_RESULT_MESSAGES.disabled);
  assert.deepEqual(replaced, ['/?x=1#build']);
  assert.equal(takeSignInResult({ href: 'https://ide.example/?x=1' }, history), null);
  assert.equal(takeSignInResult({ href: 'https://ide.example/?signin=<b>' }, history), null);
});

test('in a frame, a sign-in link opens a window of its own, or a tab where windows are blocked', () => {
  const { openSignInWindow } = require('../../frontend/js/sign-in.js');
  const handlers = {};
  const link = { href: '/auth/login?with=google', addEventListener: (type, fn) => { handlers[type] = fn; } };
  openSignInWindow(link);
  assert.equal(link.href, '/auth/login?with=google&then=popup');
  assert.equal(link.target, '_blank');
  assert.equal(link.rel, 'noopener', 'a tab opened instead has no way back to the frame either');
  const opened = [];
  let prevented = false;
  const signInWindow = { opener: 'the frame' };
  globalThis.window = { open: (...args) => { opened.push(args); return signInWindow; } };
  try {
    handlers.click({ preventDefault: () => { prevented = true; } });
    assert.equal(opened[0][0], '/auth/login?with=google&then=popup');
    assert.equal(prevented, true);
    assert.equal(signInWindow.opener, null, 'the pages the sign-in passes through cannot reach the frame');
    prevented = false;
    globalThis.window.open = () => null;
    handlers.click({ preventDefault: () => { prevented = true; } });
    assert.equal(prevented, false, 'the link opens it in a tab instead');
  } finally {
    delete globalThis.window;
  }
});
