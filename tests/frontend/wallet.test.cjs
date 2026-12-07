// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const SCRIPT = fs.readFileSync(path.join(__dirname, '../../frontend/js/wallet-deploy.js'), 'utf8');

// The wallet script on a page with a browser wallet connected. `kitDisconnect` is what the wallet
// kit does when asked to disconnect; like the kit, it reports a change of address.
function page(kitDisconnect) {
  const clicks = {};
  const alerts = [];
  const saved = new Map();
  let reportState;
  const local = { secret: () => 'SLOCAL', publicKey: () => 'GLOCAL' };
  const context = vm.createContext({
    console: { error() {} },
    KitEventType: { STATE_UPDATED: 'state' },
    StellarWalletsKit: {
      on: (_type, listener) => { reportState = (address) => listener({ payload: { address } }); },
      disconnect: async () => kitDisconnect(reportState),
    },
    StellarSdk: { Keypair: { random: () => local, fromSecret: () => local } },
    localStorage: {
      getItem: (key) => saved.get(key) ?? null,
      setItem: (key, value) => saved.set(key, value),
      removeItem: (key) => saved.delete(key),
    },
    document: {
      querySelectorAll: (selector) => [{ addEventListener: (_type, listener) => { clicks[selector] = listener; } }],
      getElementById: () => ({ addEventListener() {} }),
      addEventListener() {},
    },
    alert: (message) => alerts.push(message),
    prompt: () => 'SLOCAL',
    confirm: () => true,
    updateWalletUi() {},
    showFundingStatus() {},
    fundAddressOnNetwork: async () => {},
    walletKitAddress: null,
    publicKey: null,
    keypair: null,
  });
  vm.runInContext(SCRIPT, context);
  reportState('GBROWSER');
  return { context, alerts, saved, click: (selector) => clicks[selector]() };
}

const works = (reportState) => reportState(undefined);
const fails = () => { throw new Error('the wallet is locked'); };

for (const button of ['.wallet-generate', '.wallet-load-secret']) {
  test(`${button} replaces the browser wallet`, async () => {
    const { context, alerts, click } = page(works);
    assert.equal(context.publicKey, 'GBROWSER');
    await click(button);
    assert.equal(context.publicKey, 'GLOCAL');
    assert.equal(context.walletKitAddress, null);
    assert.deepEqual(alerts, []);
  });

  test(`${button} says when the browser wallet stays connected`, async () => {
    const { context, alerts, click } = page(fails);
    await click(button);
    assert.equal(context.publicKey, 'GLOCAL', 'the new wallet is in use all the same');
    assert.equal(alerts.length, 1);
    assert.match(alerts[0], /browser wallet is still connected/);
  });
}

test('a browser wallet that stays connected is still the one in use', async () => {
  const { context, alerts, click } = page(fails);
  await click('.wallet-disconnect');
  assert.equal(context.publicKey, 'GBROWSER');
  assert.equal(alerts.length, 1);
});

test('disconnecting a browser wallet keeps the key saved in the browser', async () => {
  const { context, saved, click } = page(works);
  saved.set('secretKey', 'SLOCAL');
  await click('.wallet-disconnect');
  assert.equal(context.publicKey, null);
  assert.equal(saved.get('secretKey'), 'SLOCAL');
});

test('disconnecting the local wallet leaves none, or the browser wallet that stayed connected', async () => {
  const plain = page(works);
  await plain.click('.wallet-generate');
  await plain.click('.wallet-disconnect');
  assert.equal(plain.context.publicKey, null);
  assert.equal(plain.saved.has('secretKey'), false);

  const stuck = page(fails);
  await stuck.click('.wallet-generate');
  await stuck.click('.wallet-disconnect');
  assert.equal(stuck.context.publicKey, 'GBROWSER');
  await stuck.click('.wallet-generate');
  assert.equal(stuck.alerts.length, 2, 'the next new wallet says so again');
});
