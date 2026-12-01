// The hosts the page may talk to, besides this server itself. The server's Content-Security-
// Policy allows connections to exactly these (connect-src, built in src/csp.rs from the same
// list; a test there keeps the two equal), so anything else is blocked by the browser too.
//
// - GitHub: importing and publishing projects, and shared code links.
// - Stellar: the SDF's RPC, Horizon and friendbot endpoints, and the public Soroban RPC
//   providers on Stellar's own list ("Publicly Accessible APIs" on
//   https://developers.stellar.org/docs/data/apis/rpc/providers, read on 2026-12-01). A custom
//   network in Settings may use one of these or a server on this computer (localhost).
const ALLOWED_CONNECT_ORIGINS = Object.freeze([
  'https://api.github.com',
  'https://raw.githubusercontent.com',
  'https://gist.githubusercontent.com',
  'https://soroban-testnet.stellar.org',
  'https://rpc-futurenet.stellar.org',
  'https://mainnet.sorobanrpc.com',
  'https://horizon.stellar.org',
  'https://horizon-testnet.stellar.org',
  'https://horizon-futurenet.stellar.org',
  'https://friendbot.stellar.org',
  'https://friendbot-futurenet.stellar.org',
  'https://soroban-rpc.testnet.stellar.gateway.fm',
  'https://soroban-rpc.mainnet.stellar.gateway.fm',
  'https://stellar-soroban-testnet-public.nodies.app',
  'https://stellar-soroban-public.nodies.app',
  'https://stellar.api.onfinality.io',
  'https://rpc.lightsail.network',
  'https://archive-rpc.lightsail.network',
  'https://rpc.ankr.com',
]);

// The Stellar ones, for the custom network settings and their help text.
const ALLOWED_NETWORK_ORIGINS = Object.freeze(
  ALLOWED_CONNECT_ORIGINS.filter((origin) => !/github/.test(origin)),
);

const LOCAL_HOSTNAMES = Object.freeze(['localhost', '127.0.0.1']);

function parseUrlOrNull(value) {
  try {
    return new URL(String(value).trim());
  } catch (error) {
    return null;
  }
}

// Whether a custom network's RPC, Horizon or friendbot URL is one this IDE may use: an allowed
// public endpoint over https, or a server on this computer (http or https, any port).
function isAllowedNetworkUrl(value) {
  const url = parseUrlOrNull(value);
  if (!url || url.username || url.password) return false;
  if (LOCAL_HOSTNAMES.includes(url.hostname)) return url.protocol === 'http:' || url.protocol === 'https:';
  return url.protocol === 'https:' && ALLOWED_NETWORK_ORIGINS.includes(url.origin);
}

// Whether a shared code link (?codeUrl=) points at GitHub or a gist, the only places the
// hosted IDE imports shared code from.
const CODE_URL_HOSTS = Object.freeze(['github.com', 'gist.github.com', 'raw.githubusercontent.com', 'gist.githubusercontent.com']);

function isAllowedCodeUrl(value) {
  const url = parseUrlOrNull(value);
  return Boolean(url && url.protocol === 'https:' && !url.port && !url.username && CODE_URL_HOSTS.includes(url.hostname));
}

if (typeof module !== 'undefined') {
  module.exports = { ALLOWED_CONNECT_ORIGINS, ALLOWED_NETWORK_ORIGINS, isAllowedNetworkUrl, isAllowedCodeUrl };
}
