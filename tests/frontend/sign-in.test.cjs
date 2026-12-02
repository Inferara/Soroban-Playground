// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  signInRefusalMessage,
  failedResponseText,
  takeSignInResult,
  SIGN_IN_RESULT_MESSAGES,
} = require('../../frontend/js/sign-in.js');

const SIGN_IN = 'Sign in with Google or Discord to build, test, run Scout and use the AI assistant.';

test('a sign-in refusal is shown as its sentence', async () => {
  const refusal = new Response(JSON.stringify({ error: SIGN_IN, code: 'sign_in_required' }), { status: 401 });
  assert.equal(await signInRefusalMessage(refusal), SIGN_IN);
  assert.equal(await failedResponseText(refusal), SIGN_IN);
});

test('other failures keep their own text', async () => {
  const busy = new Response('The build queue is full right now.', { status: 429 });
  assert.equal(await signInRefusalMessage(busy), null);
  assert.equal(await failedResponseText(busy), 'The build queue is full right now.');
  const otherUnauthorized = new Response('Missing bearer token', { status: 401 });
  assert.equal(await failedResponseText(otherUnauthorized), 'Missing bearer token');
  const otherJson = new Response(JSON.stringify({ error: 'nope' }), { status: 401 });
  assert.equal(await failedResponseText(otherJson), JSON.stringify({ error: 'nope' }));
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
