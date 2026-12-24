// Signs in whoever is signed in to the Stellar Security Portal (server side: src/auth.rs, "With
// PORTAL_AUTO_SIGN_IN=on"), and follows the portal when they sign out or somebody else signs in.
//
// A hidden page of the portal (its UI/public/ide-signin.html) says who is signed in there and gets a
// one-time code for this IDE's server. The two pages talk with postMessage, each with the other's
// exact address, and each checks who it hears. The portal's token never comes here.
//
// The page is never reloaded for this, and only its own entry in localStorage is touched: signing in
// or out in the middle of work leaves the editor and the projects alone.

// The portal's login id for which signing in by itself is off, since that person signed out here.
const PORTAL_SIGN_IN_OFF_KEY = 'soropg-portal-sign-in-off';
// A sign-in that takes longer than this has failed, and the buttons are shown.
const PORTAL_SIGN_IN_LIMIT_MS = 8000;
// How often the session here is confirmed. The server ends it an hour after the last time.
const PORTAL_RENEW_MS = 15 * 60 * 1000;

// How often it's checked whether there is something to do: a renewal, or a session still to be ended.
const PORTAL_TICK_MS = 5 * 1000;

// `send` posts a message to the portal's page. `getState` is the sign-in state sign-in.js keeps, and
// `refresh` asks the server for it again. `drop(id)` makes the page forget that person at once and stop
// using their session, `endSession(id)` ends it on the server and says whether it's gone, and
// `release()` lets the page use the browser's session again. `post` posts JSON to this server and gives
// the answer's JSON, or throws. `showProgress` shows or removes "Signing in…".
function createPortalSignIn({ send, getState, refresh, drop, endSession, release, post, showProgress, storage, now = Date.now, limitMs = PORTAL_SIGN_IN_LIMIT_MS }) {
  let portalId; // Who is signed in to the portal: an id, null for nobody, undefined until it answers.
  let failedFor = null; // Not tried again for the same person until the page is opened anew.
  let renewAt = 0;
  let dropped = null; // Whose session the page has stopped using, until the server has ended it.
  let waiting = null; // The code that was asked for: { request, resolve }.
  let requests = 0;
  let queued = 0;
  let queue = Promise.resolve();

  // One thing at a time: a sign-out that arrives during a sign-in is handled after it.
  function enqueue(task) {
    queued += 1;
    queue = queue.then(task).catch(() => {}).then(() => { queued -= 1; });
    return queue;
  }

  // No step may hold up the queue for good, whatever its own limit: after this long it has failed.
  function within(step) {
    let timer;
    const limit = new Promise((resolve) => { timer = setTimeout(resolve, limitMs + 1000, false); });
    return Promise.race([Promise.resolve(step).catch(() => false), limit]).finally(() => clearTimeout(timer));
  }

  function askForCode(challenge, signal) {
    return new Promise((resolve, reject) => {
      requests += 1;
      waiting = { request: String(requests), resolve };
      signal.addEventListener('abort', () => reject(signal.reason), { once: true });
      send({ type: 'code', request: waiting.request, challenge });
    });
  }

  function stopUsing(id) {
    dropped = id;
    drop(id);
  }

  // Stops using the session here if the portal's sign-in is gone or somebody else's by now. `before` is
  // who was signed in to the portal until this. Not for somebody who signed in with the buttons and was
  // never signed in to the portal here, nor for one who came after the portal's person signed out here.
  function leaveIfOver(before) {
    const state = getState();
    if (!state.signedIn) return;
    const over = portalId === null
      ? state.followsPortal || before
      : state.id !== portalId && storage.getItem(PORTAL_SIGN_IN_OFF_KEY) !== portalId;
    if (over) stopUsing(state.id);
  }

  // Ends the dropped session on the server. Until that has worked, nobody is signed in here.
  async function settle() {
    if (dropped === null) return true;
    if (dropped === portalId) {
      // Back to the same person before their session was ended.
      dropped = null;
      release();
      await within(refresh());
      return true;
    }
    const id = dropped;
    if (!(await within(endSession(id)))) return false;
    if (dropped === id) {
      dropped = null;
      release();
    }
    return dropped === null;
  }

  async function signInAs(id) {
    const { signedIn: renewal, followsPortal } = getState();
    if (!renewal) showProgress(true);
    try {
      const signal = AbortSignal.timeout(limitMs);
      const started = await post('/auth/portal/start', {}, signal);
      const answer = await askForCode(started.challenge, signal);
      // Somebody else is signed in to the portal by now, and this page hasn't heard.
      if (answer.id != null && String(answer.id) !== id) hear({ type: 'user', id: answer.id });
      if (typeof answer.code !== 'string' || portalId !== id) throw new Error('no code');
      await post('/auth/portal/finish', { state: started.state, code: answer.code, renew: renewal }, signal);
    } catch (error) {
      if (!followsPortal) failedFor = id;
    } finally {
      waiting = null;
      renewAt = now() + PORTAL_RENEW_MS;
      // The portal's person changed meanwhile: this one isn't shown any more.
      if (portalId !== id) stopUsing(id);
      await within(refresh());
      if (!renewal) showProgress(false);
    }
  }

  async function follow(id, before) {
    if (id !== portalId) return; // Something newer has been heard.
    if (id === null) storage.removeItem(PORTAL_SIGN_IN_OFF_KEY);
    leaveIfOver(before);
    if (!(await settle()) || id !== portalId || id === null) return;
    let state = getState();
    const off = storage.getItem(PORTAL_SIGN_IN_OFF_KEY);
    if (off === id) {
      // They signed out here, perhaps in another tab, which this one hasn't heard of.
      if (state.signedIn && state.id === id) {
        await within(refresh());
        state = getState();
      }
      // Only a sign-in with the buttons as the same person takes that back.
      if (!state.signedIn || state.id !== id || state.followsPortal) return;
    }
    if (state.signedIn && state.id === id && state.followsPortal) {
      if (now() >= renewAt) await signInAs(id);
      return;
    }
    if (off) storage.removeItem(PORTAL_SIGN_IN_OFF_KEY);
    if (failedFor === id) return;
    await signInAs(id);
  }

  // A message from the portal's page. The caller has checked where it came from.
  function hear(message) {
    if (!message || typeof message !== 'object') return queue;
    if (message.type === 'code' && waiting && message.request === waiting.request) waiting.resolve(message);
    if (message.type !== 'user') return queue;
    if (message.id !== null && !/^[0-9]+$/.test(String(message.id))) return queue;
    const before = portalId;
    portalId = message.id === null ? null : String(message.id);
    const id = portalId;
    leaveIfOver(before); // At once, whatever is still under way.
    return enqueue(() => follow(id, before));
  }

  return {
    hear,
    ask() {
      send({ type: 'who' });
    },
    // Called now and then: tries again to end a session that is over, and confirms the one there is
    // when it is time to.
    tick() {
      if (queued) return queue;
      const state = getState();
      const due = portalId && state.signedIn && state.followsPortal && now() >= renewAt;
      if (dropped !== null || due) return enqueue(() => follow(portalId, portalId));
      return queue;
    },
    // The person is about to sign out here with the button.
    signingOutHere() {
      if (portalId) storage.setItem(PORTAL_SIGN_IN_OFF_KEY, portalId);
    },
  };
}

// Opens the portal's page out of sight. Without an answer from it, nothing changes here.
function openPortalPage(address, listener) {
  const origin = new URL(address).origin;
  const frame = document.createElement('iframe');
  frame.hidden = true;
  frame.title = 'Stellar Security Portal sign-in';
  frame.setAttribute('aria-hidden', 'true');
  frame.src = address;
  window.addEventListener('message', (event) => {
    if (event.origin !== origin || event.source !== frame.contentWindow) return;
    listener(event.data);
  });
  const send = (message) => frame.contentWindow?.postMessage(message, origin);
  return { send, open: (onLoad) => { frame.addEventListener('load', onLoad); document.body.append(frame); } };
}

async function postToServer(path, body, signal) {
  const response = await fetch(path, {
    method: 'POST',
    cache: 'no-store',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal,
  });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return response.json();
}

// Starts following the portal's sign-in. `hooks` are the ones of createPortalSignIn that sign-in.js has.
function startPortalSignIn(portalPage, hooks) {
  let follower;
  const page = openPortalPage(portalPage, (message) => follower.hear(message));
  follower = createPortalSignIn({ ...hooks, send: page.send, post: postToServer, storage: window.localStorage });
  page.open(() => follower.ask());
  setInterval(() => follower.tick(), PORTAL_TICK_MS);
  // Back to this page: the portal's sign-in may have run out meanwhile, which isn't announced.
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') follower.ask();
  });
  return follower;
}

if (typeof module !== 'undefined') {
  module.exports = { createPortalSignIn, openPortalPage, PORTAL_SIGN_IN_OFF_KEY, PORTAL_RENEW_MS };
}
