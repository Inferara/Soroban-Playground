// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { isAllowedNetworkUrl, isAllowedCodeUrl, ALLOWED_NETWORK_ORIGINS } = require('../../frontend/js/allowed-hosts.js');

test('a custom network may use a local server or a listed public endpoint', () => {
  for (const ok of [
    'http://localhost:8000/rpc',
    'http://127.0.0.1:8000',
    'https://localhost/rpc',
    'https://soroban-testnet.stellar.org',
    'https://soroban-rpc.mainnet.stellar.gateway.fm/',
    'https://rpc.ankr.com/stellar_soroban',
  ]) {
    assert.ok(isAllowedNetworkUrl(ok), ok);
  }
  for (const bad of [
    'https://example.com/rpc',
    'http://soroban-testnet.stellar.org', // not https
    'https://soroban-testnet.stellar.org.evil.com',
    'https://evil.com/?https://soroban-testnet.stellar.org',
    'https://user:pass@soroban-testnet.stellar.org',
    'ftp://localhost',
    'http://192.168.1.10:8000',
    'not a url',
    'https://api.github.com', // GitHub isn't a network endpoint
  ]) {
    assert.ok(!isAllowedNetworkUrl(bad), bad);
  }
  assert.ok(ALLOWED_NETWORK_ORIGINS.every((origin) => origin.startsWith('https://') && !origin.includes('github')));
});

test('shared code comes only from GitHub or a gist', () => {
  for (const ok of [
    'https://github.com/stellar/soroban-examples/tree/main/auth',
    'https://gist.github.com/someone/abc123',
    'https://raw.githubusercontent.com/o/r/main/src/lib.rs',
    'https://gist.githubusercontent.com/o/abc/raw/lib.rs',
  ]) {
    assert.ok(isAllowedCodeUrl(ok), ok);
  }
  for (const bad of [
    'https://example.com/lib.rs',
    'http://github.com/o/r',
    'https://github.com.evil.com/o/r',
    'https://github.com:8443/o/r',
    'javascript:alert(1)',
    '',
  ]) {
    assert.ok(!isAllowedCodeUrl(bad), bad);
  }
});
