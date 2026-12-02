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

let signInState = { signInRequired: false, signedIn: false, name: null };

// The message to show for a response that was refused for want of sign-in, or null.
async function signInRefusalMessage(response) {
  if (!response || response.status !== 401) return null;
  try {
    const payload = await response.clone().json();
    if (payload && payload.code === 'sign_in_required') return payload.error || 'Sign in to continue.';
  } catch (error) {
    // Not the sign-in answer.
  }
  return null;
}

// The text of a failed response, with a sign-in refusal said as its plain sentence.
async function failedResponseText(response) {
  return (await signInRefusalMessage(response)) || (await response.text());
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
    label.title = 'Building, testing, Scout and the AI assistant need a Stellar Security Portal sign-in. Portal accounts with a password: use Google or Discord.';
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

async function initSignIn() {
  const slot = document.getElementById('sign-in-slot');
  const notice = takeSignInResult(window.location, window.history);
  try {
    const response = await fetch('/api/auth/me', { cache: 'no-store' });
    if (response.ok) signInState = await response.json();
  } catch (error) {
    // Without an answer the page works as before; the server still refuses what needs sign-in.
  }
  if (slot) renderSignIn(slot, signInState, notice);
  return signInState;
}

if (typeof module !== 'undefined') {
  module.exports = { signInRefusalMessage, failedResponseText, takeSignInResult, SIGN_IN_RESULT_MESSAGES };
}
