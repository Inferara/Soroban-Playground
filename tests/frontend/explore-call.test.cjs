// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const { explainContractError } = require('../../frontend/js/contract-errors.js');

const SCRIPT = fs.readFileSync(path.join(__dirname, '../../frontend/js/explore.js'), 'utf8');

// Explore, about to call `set(value: 5)`. `writes` is what the simulation says; `answer` is what the
// user does when asked.
function page({ writes = true, fails = null, loadSourceAccount = async () => ({}), publicKey = 'GLOCAL', answer = async () => true, keypair = { local: true }, network = 'TESTNET',
  networkPassphrase = network === 'PUBLIC' ? 'public passphrase' : 'another passphrase' } = {}) {
  const asked = [];
  const sent = [];
  const signed = [];
  const sources = [];
  const now = { ms: Date.now() };
  const consoleDiv = {
    text: '',
    set textContent(value) { this.text = value; },
    replaceChildren(...nodes) { this.text = nodes.map((node) => node.textContent).join(' '); },
  };
  const server = (name) => ({
    simulateTransaction: async () => (fails ? { error: fails } : {
      result: { auth: [], retval: 'done' },
      transactionData: { getReadWrite: () => (writes ? ['entry'] : []) },
    }),
    sendTransaction: async () => { sent.push(name); return { hash: 'HASH', status: 'PENDING' }; },
    getTransaction: async () => ({ status: 'SUCCESS' }),
  });
  class TransactionBuilder {
    constructor(source) { sources.push(source.id); }
    addOperation() { return this; }
    setTimeout(seconds) { this.seconds = seconds; return this; }
    build() {
      return {
        source: 'GLOCAL',
        fee: '1234567',
        timeBounds: { maxTime: String(Math.floor(now.ms / 1000) + this.seconds) },
      };
    }
  }
  const context = vm.createContext({
    console: { error() {} },
    Date: { now: () => now.ms },
    Number,
    document: { createElement: () => ({ style: {}, appendChild() {}, append(...nodes) { this.textContent = nodes.map((node) => node.textContent).join(' '); }, textContent: '' }) },
    explainContractError,
    StellarSdk: {
      Networks: { PUBLIC: 'public passphrase' },
      BASE_FEE: '100',
      Contract: class { call() {} },
      TransactionBuilder,
      Account: class { constructor(id) { this.id = id; } },
      scValToNative: (value) => value,
      rpc: { assembleTransaction: (tx) => ({ build: () => tx }) },
    },
    askToConfirm: async (question) => { asked.push(question); return answer(context, now); },
    loadSourceAccount,
    signTransaction: async (tx) => { signed.push(tx); return tx; },
    publicKey,
    keypair,
    network,
    networkPassphrase,
    rpc: server('first'),
  });
  vm.runInContext(SCRIPT, context);
  const button = { disabled: false };
  const call = () => context.callContractMethod({
    contractId: 'CABC',
    methodName: 'set',
    button,
    consoleDiv,
    spec: null,
    readArgs: () => [{ name: 'value', typed: '5' }],
    toScVals: () => [],
  });
  return { asked, sent, signed, sources, consoleDiv, button, call, server };
}

test('a call that writes asks first, and says what it will do', async () => {
  const { asked, sent, button, call } = page();
  await call();
  assert.equal(asked.length, 1);
  assert.equal(asked[0].title, 'Send a transaction on Testnet?');
  assert.equal(asked[0].warning, '');
  assert.deepEqual(Array.from(asked[0].details, (pair) => pair.join(' = ')), [
    'Network = Testnet',
    'Contract = CABC',
    'Function = set',
    'Arguments = value: 5',
    'Wallet = GLOCAL',
    'Fee = Up to 0.1234567 XLM',
  ]);
  assert.deepEqual(sent, ['first']);
  assert.equal(button.disabled, false);
});

test('saying no signs and sends nothing', async () => {
  const { sent, signed, consoleDiv, button, call } = page({ answer: async () => false });
  await call();
  assert.deepEqual([sent, signed], [[], []]);
  assert.equal(consoleDiv.text, 'Not sent.');
  assert.equal(button.disabled, false);
});

test('Mainnet is called out, also when it is set up as the local network', async () => {
  const mainnet = page({ network: 'PUBLIC' });
  await mainnet.call();
  assert.equal(mainnet.asked[0].title, 'Send a transaction on Mainnet?');
  assert.match(mainnet.asked[0].warning, /real funds/);

  const local = page({ network: 'LOCAL', networkPassphrase: 'public passphrase' });
  await local.call();
  assert.equal(local.asked[0].details[0][1], 'Local (Mainnet)');
  assert.match(local.asked[0].warning, /real funds/);
});

test('a call that only reads does not ask', async () => {
  const { asked, sent, consoleDiv, call } = page({ writes: false });
  await call();
  assert.deepEqual([asked, sent], [[], []]);
  assert.equal(consoleDiv.text, 'done');
});

const missing = async () => { throw new Error('Failed to load account GLOCAL. RPC: Account not found: GLOCAL. Horizon: Not Found'); };

test('reading needs no account', async () => {
  const unfunded = page({ writes: false, loadSourceAccount: missing });
  await unfunded.call();
  assert.equal(unfunded.consoleDiv.text, 'done');
  assert.deepEqual(unfunded.sources, ['GLOCAL']);

  const noWallet = page({ writes: false, publicKey: null, keypair: null });
  await noWallet.call();
  assert.equal(noWallet.consoleDiv.text, 'done');
  assert.match(noWallet.sources[0], /^G[A-Z2-7]{55}$/);
});

test('writing without an account says what to do, and sends nothing', async () => {
  for (const [options, expected] of [
    [{ loadSourceAccount: missing, network: 'PUBLIC' }, /has no account on Mainnet yet\. Fund it first/],
    [{ publicKey: null, keypair: null }, /Connect a wallet first/],
    [{ loadSourceAccount: async () => { throw new Error('Failed to fetch'); } }, /^Failed to fetch$/],
  ]) {
    const { asked, sent, consoleDiv, call } = page(options);
    await call();
    assert.match(consoleDiv.text, expected);
    assert.deepEqual([asked, sent], [[], []]);
  }
});

test('a contract error is explained, with the original under it', async () => {
  const { consoleDiv, call } = page({ fails: 'HostError: Error(WasmVm, InvalidAction)' });
  await call();
  assert.match(consoleDiv.text, /^The contract panicked\..* Details HostError: Error\(WasmVm, InvalidAction\)$/);
});

test('a wallet that asks in its own window is not asked for twice', async () => {
  const { asked, sent, call } = page({ keypair: null });
  await call();
  assert.deepEqual([asked, sent], [[], ['first']]);
});

test('a network switched during the question does not change where the call goes', async () => {
  const shown = page({
    answer: async (context) => { context.rpc = shown.server('second'); context.network = 'PUBLIC'; return true; },
  });
  await shown.call();
  assert.deepEqual(shown.sent, ['first']);
});

test('an answer after the call has expired sends nothing', async () => {
  const { sent, signed, consoleDiv, call } = page({
    answer: async (_context, now) => { now.ms += 10 * 60 * 1000; return true; },
  });
  await call();
  assert.deepEqual([sent, signed], [[], []]);
  assert.match(consoleDiv.text, /expired/);
});
