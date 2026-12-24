// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  createPortalSignIn, openPortalPage, PORTAL_SIGN_IN_OFF_KEY, PORTAL_RENEW_MS,
} = require('../../frontend/js/portal-sign-in.js');
const { setSignInState, signOutInPlace } = require('../../frontend/js/sign-in.js');

// The IDE's server and the portal's page, with a record of what happened in what order.
function world({ session = null, code = 'c0de', finish = true, limitMs = 200 } = {}) {
  const log = [];
  const stored = new Map();
  const w = { log, stored, session, code, finish, clock: 1_000_000, portal: null, logoutWorks: true };
  let shown = session;
  const view = () => (shown ? { signedIn: true, ...shown } : { signedIn: false, id: null });
  w.follower = createPortalSignIn({
    limitMs,
    now: () => w.clock,
    storage: { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, v), removeItem: (k) => stored.delete(k) },
    getState: view,
    refresh: async () => { shown = w.session; log.push(`shows ${shown ? shown.id : 'nobody'}`); },
    signOut: async () => {
      if (!w.logoutWorks) return false;
      w.session = shown = null;
      log.push('signed out');
      return true;
    },
    showProgress: (busy) => log.push(busy ? 'busy' : 'not busy'),
    post: async (path, body) => {
      log.push(path);
      if (path.endsWith('start')) return { state: 's', challenge: 'ch' };
      assert.deepEqual(body, { state: 's', code: 'c0de', renew: view().signedIn });
      if (!w.finish || (body.renew && !w.session)) throw new Error('HTTP 401');
      w.session = { id: w.portal, followsPortal: true };
      return {};
    },
    send: (message) => {
      if (message.type !== 'code') return;
      assert.equal(message.challenge, 'ch');
      if (w.code === 'silent') return; // No answer at all.
      setImmediate(() => w.follower.hear({ type: 'code', request: message.request, id: w.portal, code: w.code }));
    },
  });
  w.portalSays = (id) => { w.portal = id; return w.follower.hear({ type: 'user', id }); };
  return w;
}

const SIGN_IN = ['/auth/portal/start', '/auth/portal/finish'];

test('somebody signed in to the portal is signed in here, once', async () => {
  const w = world();
  await w.portalSays('7');
  assert.deepEqual(w.log, ['busy', ...SIGN_IN, 'shows 7', 'not busy']);
  await w.portalSays('7');
  assert.equal(w.log.length, 5, 'nothing more to do');
});

test('nobody signed in to the portal: nothing happens, and a sign-in with the buttons stays', async () => {
  const w = world();
  await w.portalSays(null);
  const own = world({ session: { id: '7', followsPortal: false } });
  await own.portalSays(null);
  assert.deepEqual([w.log, own.log], [[], []]);
});

for (const [name, options] of [['no code', { code: null }], ['no answer', { code: 'silent' }], ['a refusal', { finish: false }]]) {
  test(`${name}: the buttons come back, and it isn't tried again`, async () => {
    const w = world(options);
    // Node doesn't wait for AbortSignal.timeout's timer by itself.
    const awake = setInterval(() => {}, 1000);
    await w.portalSays('7').finally(() => clearInterval(awake));
    assert.deepEqual(w.log.slice(-2), ['shows nobody', 'not busy']);
    const steps = w.log.length;
    await w.portalSays('7');
    w.clock += 10 * PORTAL_RENEW_MS;
    await w.follower.tick();
    await w.portalSays('7');
    assert.equal(w.log.length, steps);
  });
}

test('signing out of the portal signs out here, however the session began', async () => {
  const w = world();
  await w.portalSays('7');
  await w.portalSays(null);
  assert.equal(w.log.at(-1), 'signed out');
  // Closed while they signed out of the portal: at the next opening.
  const later = world({ session: { id: '7', followsPortal: true } });
  await later.portalSays(null);
  assert.deepEqual(later.log, ['signed out']);
});

test("another person on the portal: the old session is gone before the new one is asked for", async () => {
  const w = world({ session: { id: '7', followsPortal: true } });
  await w.portalSays('8');
  assert.deepEqual(w.log, ['signed out', 'busy', ...SIGN_IN, 'shows 8', 'not busy']);
  const stuck = world({ session: { id: '7', followsPortal: true } });
  stuck.logoutWorks = false;
  await stuck.portalSays('8');
  assert.deepEqual(stuck.log, [], "without a sign-out the new one isn't started");
});

test('a sign-out during a sign-in is carried out after it', async () => {
  const w = world();
  const first = w.portalSays('7');
  await new Promise((resolve) => setImmediate(resolve));
  await w.follower.hear({ type: 'user', id: null });
  await first;
  assert.equal(w.session, null);
  assert.equal(w.log.at(-1), 'signed out');
});

test('the sign out button here keeps the automatic sign-in off until the portal changes', async () => {
  const w = world();
  await w.portalSays('7');
  w.follower.signingOutHere();
  assert.equal(w.stored.get(PORTAL_SIGN_IN_OFF_KEY), '7');
  // The page is opened again, signed out, and then signed in with another account.
  const again = world();
  again.stored.set(PORTAL_SIGN_IN_OFF_KEY, '7');
  await again.portalSays('7');
  const other = world({ session: { id: '9', followsPortal: false } });
  other.stored.set(PORTAL_SIGN_IN_OFF_KEY, '7');
  await other.portalSays('7');
  assert.deepEqual([again.log, other.log], [[], []]);
  await again.portalSays(null);
  await again.portalSays('7');
  assert.equal(again.session.id, '7');
});

test('signing out in another tab isn\'t undone by a renewal in this one', async () => {
  const w = world();
  await w.portalSays('7');
  // The other tab: its button leaves the entry, and the session ends. This tab hasn't heard.
  w.stored.set(PORTAL_SIGN_IN_OFF_KEY, '7');
  w.session = null;
  w.log.length = 0;
  w.clock += PORTAL_RENEW_MS;
  await w.follower.tick();
  await w.portalSays('7');
  assert.deepEqual(w.log, ['shows nobody']);
  assert.equal(w.session, null);

  // The session ended while the renewal was on its way: the server refuses, and it's shown.
  const late = world();
  await late.portalSays('7');
  late.session = null;
  late.log.length = 0;
  late.clock += PORTAL_RENEW_MS;
  await late.follower.tick();
  assert.deepEqual(late.log, [...SIGN_IN, 'shows nobody']);
  assert.equal(late.session, null);
});

test('somebody who came in with the buttons: a failed try isn\'t repeated either', async () => {
  const w = world({ session: { id: '7', followsPortal: false }, code: null });
  for (let i = 0; i < 5; i += 1) await w.portalSays('7');
  assert.equal(w.log.filter((step) => step === SIGN_IN[0]).length, 1);
  assert.equal(w.session.id, '7');
});

test('the session is confirmed every 15 minutes, and a failure waits for the next time', async () => {
  const w = world();
  await w.portalSays('7');
  await w.follower.tick();
  assert.equal(w.log.length, 5);
  w.clock += PORTAL_RENEW_MS;
  w.code = null;
  await w.follower.tick();
  assert.deepEqual(w.log.slice(5), ['/auth/portal/start', 'shows 7'], 'no progress shown');
  await w.follower.tick();
  assert.equal(w.log.length, 7);
  w.code = 'c0de';
  w.clock += PORTAL_RENEW_MS;
  await w.follower.tick();
  assert.deepEqual(w.log.slice(7), [...SIGN_IN, 'shows 7']);
});

test('messages that make no sense are ignored', async () => {
  const w = world();
  for (const message of [null, 'user', { type: 'user' }, { type: 'user', id: '7; x' }, { type: 'code', request: '1', code: 'x' }]) {
    await w.follower.hear(message);
  }
  assert.deepEqual(w.log, []);
});

test("only the portal's page in our own hidden frame is heard, and only it is written to", () => {
  const heard = [];
  const posted = [];
  const contentWindow = { postMessage: (...args) => posted.push(args) };
  let listener;
  globalThis.document = { createElement: () => ({ contentWindow, setAttribute() {}, addEventListener() {} }), body: { append() {} } };
  globalThis.window = { addEventListener: (_name, given) => { listener = given; } };
  try {
    const page = openPortalPage('https://portal.example/ide-signin.html', (data) => heard.push(data));
    page.open(() => {});
    page.send({ type: 'who' });
    assert.deepEqual(posted, [[{ type: 'who' }, 'https://portal.example']]);
    listener({ origin: 'https://other.example', source: contentWindow, data: 'other origin' });
    listener({ origin: 'https://portal.example', source: {}, data: 'other window' });
    listener({ origin: 'https://portal.example', source: contentWindow, data: 'the page' });
    assert.deepEqual(heard, ['the page']);
  } finally {
    delete globalThis.document;
    delete globalThis.window;
  }
});

test('losing the sign-in leaves the editor, the projects and the page alone', async () => {
  const touched = [];
  const watched = (name) => new Proxy({}, { get: (_t, key) => (...args) => { touched.push(`${name}.${String(key)}`); return args.length ? null : undefined; } });
  const element = () => ({ append() {}, setAttribute() {}, addEventListener() {} });
  const slot = { replaceChildren() {}, append() {} };
  globalThis.document = { getElementById: (id) => { assert.equal(id, 'sign-in-slot'); return slot; }, createElement: element };
  globalThis.window = { location: watched('location') };
  globalThis.localStorage = watched('localStorage');
  globalThis.editor = watched('editor');
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (path) => { assert.equal(path, '/auth/logout'); return new Response(null, { status: 204 }); };
  try {
    setSignInState({ signInRequired: true, signedIn: true, name: 'Ada', id: '7', followsPortal: true });
    assert.equal(await signOutInPlace(), true);
    assert.deepEqual(touched, []);
  } finally {
    globalThis.fetch = realFetch;
    for (const name of ['document', 'window', 'localStorage', 'editor']) delete globalThis[name];
  }
});
