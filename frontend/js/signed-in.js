// The end of a sign-in in a popup (signed-in.html): tells the IDE in the portal's frame how it
// went, on a channel only this site's pages hear (sign-in.js listens), and closes the window.
// The portal and the IDE are one site, so the page in the frame and this window share the
// channel and the session cookie.

const SIGN_IN_CHANNEL = 'soropg-sign-in';

(function finishSignIn() {
  const result = new URL(window.location.href).searchParams.get('signin') || 'ok';
  const text = document.getElementById('signed-in-text');
  if (typeof BroadcastChannel === 'function') {
    const channel = new BroadcastChannel(SIGN_IN_CHANNEL);
    channel.postMessage({ type: 'signed-in', result });
    channel.close();
  }
  if (text) {
    text.textContent = result === 'ok'
      ? 'You are signed in. You can close this window.'
      : "Sign-in didn't finish. Close this window and try again.";
  }
  if (result === 'ok') {
    // Only a window a script opened can close itself; otherwise the text above stays.
    setTimeout(() => window.close(), 300);
  }
})();
