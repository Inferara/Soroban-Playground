// Sign-in through the Stellar Security Portal (server side: src/auth.rs).
//
// The portal's tokens never reach this page: the server keeps them and gives the browser an
// HttpOnly session cookie. The page only asks /api/auth/me whether sign-in is on and who is
// signed in, links to /auth/login, and posts to /auth/logout.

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

// How often the page asks whether it's still signed in. Asking also keeps the sign-in going.
const SIGN_IN_CHECK_MS = 5 * 60 * 1000;

let signInState = { signInRequired: false, signedIn: false, name: null };
// Set once a sign-in ended while the page was open.
let signInEnded = false;

// Takes a new sign-in state, and shows it if it changed.
function setSignInState(state) {
  const changed = ['signInRequired', 'signedIn', 'name'].some((key) => state[key] !== signInState[key]);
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

async function fetchSignInState() {
  try {
    const response = await fetch('/api/auth/me', { cache: 'no-store' });
    if (response.ok) return await response.json();
  } catch (error) {
    // Without an answer the page works as before; the server still refuses what needs sign-in.
  }
  return null;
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
  setInterval(checkSignIn, SIGN_IN_CHECK_MS);
  // Back to this tab: it may have been signed in or out in another one meanwhile.
  document.addEventListener('visibilitychange', checkSignIn);
  return signInState;
}

if (typeof module !== 'undefined') {
  module.exports = {
    signInRefusalMessage, describeFailedResponse, setSignInState, takeSignInResult, SIGN_IN_ENDED, SIGN_IN_RESULT_MESSAGES,
  };
}
