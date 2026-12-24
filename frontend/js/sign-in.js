// Sign-in through the Stellar Security Portal (server side: src/auth.rs).
//
// The portal's tokens never reach this page: the server keeps them and gives the browser an
// HttpOnly session cookie. The page only asks /api/auth/me whether sign-in is on and who is
// signed in, links to /auth/login, and posts to /auth/logout.
//
// In the portal's frame (its Dev Tools page has an IDE tab) the sign-in opens in a window of its
// own, since Google won't show its page inside a frame. That window ends on signed-in.html, which
// tells this page on SIGN_IN_CHANNEL and closes; the portal and the IDE are one site, so the
// session cookie it got is this frame's too.
//
// Where the server has it on, somebody who is signed in to the portal needs none of this: see
// portal-sign-in.js. The buttons stay for when that doesn't work.

const SIGN_IN_PROVIDERS = [
  { id: 'google', label: 'Google' },
  { id: 'discord', label: 'Discord' },
];

const SIGN_IN_RESULT_MESSAGES = {
  failed: "Sign-in didn't finish. Please try again.",
  disabled: 'This portal account is disabled, so it can\'t sign in to the IDE.',
  unavailable: "The Stellar Security Portal didn't answer. Please try signing in again in a few minutes.",
};

const SIGN_IN_ENDED = 'Your sign-in has ended. Please sign in again.';

const SIGN_IN_CHANNEL = 'soropg-sign-in';

// Whether the IDE is shown in another page's frame (the portal's).
const IN_FRAME = (() => {
  if (typeof window === 'undefined') return false;
  try {
    return window.self !== window.top;
  } catch (error) {
    return true; // Another origin's top window can't even be compared in some browsers.
  }
})();

// How often the page asks whether it's still signed in. Asking also keeps the sign-in going.
const SIGN_IN_CHECK_MS = 5 * 60 * 1000;

let signInState = { signInRequired: false, signedIn: false, name: null };
// Set once a sign-in ended while the page was open.
let signInEnded = false;
// Follows the portal's own sign-in (portal-sign-in.js), where the server has that on.
let portalSignIn = null;
// Whose session this page has stopped using, while the server still has to end it.
let droppedId = null;
// Goes up with every such change: an answer to an earlier question about the sign-in is out of date.
let sessionChanges = 0;
// The browser's own fetch: the page's is replaced where the portal is followed.
const sessionFetch = (input, init) => browserFetch(input, init);
let browserFetch = (input, init) => fetch(input, init);
// The server's answer about a sign-in is waited for this long.
const SIGN_IN_LIMIT_MS = 8000;

// Takes a new sign-in state, and shows it if it changed.
function setSignInState(state) {
  const changed = ['signInRequired', 'signedIn', 'name', 'id'].some((key) => state[key] !== signInState[key]);
  if (state.signedIn) signInEnded = false;
  else if (signInState.signedIn) signInEnded = true;
  signInState = state;
  if (!changed || typeof document === 'undefined') return;
  const slot = document.getElementById('sign-in-slot');
  if (slot) renderSignIn(slot, signInState, signInEnded ? SIGN_IN_ENDED : null);
}

// The message to show for a response that was refused for want of sign-in, or null. Such a refusal
// also means that nobody is signed in any more, whatever the page last heard.
async function signInRefusalMessage(response) {
  if (!response || response.status !== 401) return null;
  let payload;
  try {
    payload = await response.clone().json();
  } catch (error) {
    return null; // Not the sign-in answer.
  }
  if (!payload || payload.code !== 'sign_in_required') return null;
  setSignInState({ signInRequired: true, signedIn: false, name: null });
  return signInEnded ? SIGN_IN_ENDED : payload.error || 'Sign in to continue.';
}

// What to show for a failed response: its text, and the status line, which is `failedStatus` unless
// all that's missing is a sign-in.
async function describeFailedResponse(response, failedStatus) {
  const refusal = await signInRefusalMessage(response);
  if (!refusal) return { text: await response.text(), status: failedStatus };
  return { text: refusal, status: signInEnded ? 'Signed out. Please sign in again.' : 'Please sign in first.' };
}

// Reads ?signin=... that the server adds after a sign-in that didn't finish, and removes it.
function takeSignInResult(location, history) {
  const url = new URL(location.href);
  const result = url.searchParams.get('signin');
  if (!result) return null;
  url.searchParams.delete('signin');
  if (history && typeof history.replaceState === 'function') {
    history.replaceState(null, '', url.pathname + url.search + url.hash);
  }
  return SIGN_IN_RESULT_MESSAGES[result] || null;
}

function isSignedOutWhereNeeded() {
  return signInState.signInRequired && !signInState.signedIn;
}

function renderSignIn(slot, state, notice) {
  slot.replaceChildren();
  if (!state.signInRequired) {
    slot.hidden = true;
    return;
  }
  slot.hidden = false;
  if (state.signedIn) {
    const name = document.createElement('span');
    name.className = 'sign-in-name';
    name.textContent = state.name || 'Signed in';
    name.title = 'Signed in through the Stellar Security Portal';
    const signOut = document.createElement('button');
    signOut.type = 'button';
    signOut.className = 'sign-in-button';
    signOut.textContent = 'Sign out';
    signOut.addEventListener('click', async () => {
      signOut.disabled = true;
      portalSignIn?.signingOutHere();
      try {
        await fetch('/auth/logout', { method: 'POST' });
      } finally {
        window.location.reload();
      }
    });
    slot.append(name, signOut);
  } else {
    const label = document.createElement('span');
    label.className = 'sign-in-label';
    label.textContent = 'Sign in with';
    label.title = 'Building, testing, Scout and the AI assistant need a Stellar Security Portal sign-in. Sign in with Google or Discord.';
    slot.append(label);
    for (const provider of SIGN_IN_PROVIDERS) {
      const link = document.createElement('a');
      link.className = 'sign-in-button';
      link.href = `/auth/login?with=${provider.id}`;
      link.textContent = provider.label;
      if (IN_FRAME) openSignInWindow(link);
      slot.append(link);
    }
  }
  if (notice) {
    const message = document.createElement('span');
    message.className = 'sign-in-notice';
    message.setAttribute('role', 'status');
    message.textContent = notice;
    slot.append(message);
  }
}

// In a frame: the link opens the sign-in in a small window. Where the browser blocks that, the
// link opens it in a new tab instead, which also ends on signed-in.html. Neither keeps a way back
// to this page (opener): the sign-in passes through other sites, and the window reports back on
// the BroadcastChannel only.
function openSignInWindow(link) {
  link.href += '&then=popup';
  link.target = '_blank';
  link.rel = 'noopener';
  link.addEventListener('click', (event) => {
    // Not the noopener feature: with it, window.open returns null even when the window opened.
    const opened = window.open(link.href, 'soropg-sign-in', 'popup,width=520,height=720');
    if (!opened) return;
    opened.opener = null;
    event.preventDefault();
  });
}

// What the sign-in window said: ask who is signed in now, and say if it didn't finish.
async function onSignInWindowMessage(event) {
  if (!event.data || event.data.type !== 'signed-in') return;
  const state = await fetchSignInState();
  if (state) setSignInState(state);
  const notice = event.data.result === 'ok' ? null : SIGN_IN_RESULT_MESSAGES[event.data.result] || SIGN_IN_RESULT_MESSAGES.failed;
  const slot = document.getElementById('sign-in-slot');
  if (notice && slot) renderSignIn(slot, signInState, notice);
}

// In a frame: a link that opens the IDE full screen, in a tab of its own.
function addFullScreenLink() {
  const menu = document.getElementById('header-menu');
  if (!menu || document.getElementById('full-screen-link')) return;
  const link = document.createElement('a');
  link.id = 'full-screen-link';
  link.href = '/';
  link.target = '_blank';
  link.rel = 'noopener';
  link.title = 'Open the IDE in a tab of its own';
  link.textContent = 'FULL SCREEN';
  menu.prepend(link);
}

async function fetchSignInState() {
  const asked = sessionChanges;
  try {
    const response = await sessionFetch('/api/auth/me', { cache: 'no-store', signal: AbortSignal.timeout(SIGN_IN_LIMIT_MS) });
    if (!response.ok) return null;
    const state = await response.json();
    if (asked !== sessionChanges) return null;
    // Still there on the server, but over for this page.
    if (droppedId !== null && state.id === droppedId) return { ...state, signedIn: false, name: null, id: null, followsPortal: false };
    return state;
  } catch (error) {
    // Without an answer the page works as before; the server still refuses what needs sign-in.
  }
  return null;
}

// For when somebody's portal sign-in is gone: the page forgets them at once, without a reload, and
// uses their session for nothing more. The cookie can't be removed from here, so until the server has
// ended the session, requests go without it.
function dropSession(id) {
  droppedId = id;
  sessionChanges += 1;
  setSignInState({ ...signInState, signedIn: false, name: null, id: null, followsPortal: false });
}

function releaseSession() {
  droppedId = null;
  sessionChanges += 1;
}

// `fetch`, without the cookie while a session is being dropped.
function fetchWithoutDropped(input, init) {
  return droppedId === null ? sessionFetch(input, init) : sessionFetch(input, { ...init, credentials: 'omit' });
}

// Ends this browser's session if it is that person's, and says whether it's gone.
async function endSessionOf(id) {
  try {
    const response = await sessionFetch('/auth/portal/end', {
      method: 'POST',
      cache: 'no-store',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id }),
      signal: AbortSignal.timeout(SIGN_IN_LIMIT_MS),
    });
    return response.ok || response.status === 404; // 404: a restarted server without this, and so without the session.
  } catch (error) {
    return false; // Tried again soon. The server ends such a session by itself within the hour.
  }
}

function showSignInProgress(slot, busy) {
  if (!slot || signInState.signedIn) return;
  if (!busy) {
    renderSignIn(slot, signInState, null);
    return;
  }
  const label = document.createElement('span');
  label.className = 'sign-in-label';
  label.setAttribute('role', 'status');
  label.textContent = 'Signing in…';
  slot.replaceChildren(label);
}

async function checkSignIn() {
  if (!signInState.signInRequired || document.visibilityState !== 'visible') return;
  const state = await fetchSignInState();
  if (state) setSignInState(state);
}

async function initSignIn() {
  const slot = document.getElementById('sign-in-slot');
  const notice = takeSignInResult(window.location, window.history);
  signInState = (await fetchSignInState()) || signInState;
  if (slot) renderSignIn(slot, signInState, notice);
  if (signInState.portalPage) {
    browserFetch = window.fetch.bind(window);
    window.fetch = fetchWithoutDropped;
    portalSignIn = startPortalSignIn(signInState.portalPage, {
      getState: () => signInState,
      refresh: async () => {
        const state = await fetchSignInState();
        if (state) setSignInState(state);
      },
      drop: dropSession,
      endSession: endSessionOf,
      release: releaseSession,
      showProgress: (busy) => showSignInProgress(slot, busy),
    });
  }
  setInterval(checkSignIn, SIGN_IN_CHECK_MS);
  // Back to this tab: it may have been signed in or out in another one meanwhile.
  document.addEventListener('visibilitychange', checkSignIn);
  if (IN_FRAME) {
    addFullScreenLink();
    if (typeof BroadcastChannel === 'function') {
      new BroadcastChannel(SIGN_IN_CHANNEL).addEventListener('message', onSignInWindowMessage);
    }
    // Where the channel is missing or the window was closed early: ask again when the frame is
    // used next. visibilitychange doesn't fire for a frame when a window opens over it.
    window.addEventListener('focus', checkSignIn);
  }
  return signInState;
}

if (typeof module !== 'undefined') {
  module.exports = {
    signInRefusalMessage, describeFailedResponse, setSignInState, takeSignInResult, SIGN_IN_ENDED, SIGN_IN_RESULT_MESSAGES,
    openSignInWindow, dropSession, releaseSession, endSessionOf, fetchWithoutDropped, fetchSignInState, showSignInProgress,
  };
}
