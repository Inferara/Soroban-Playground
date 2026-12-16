// Links from the IDE to the Stellar Security Portal.

const PORTAL_URL = 'https://stellarsecurityportal.com';

// The portal's decompiler (Dev Tools) for a deployed contract. The portal covers testnet and
// mainnet only; anything else, or a string that isn't a contract address, gets no link.
function portalDecompilerUrl(contractAddress) {
  const portalNetwork = { TESTNET: 'testnet', PUBLIC: 'mainnet' }[network];
  if (!portalNetwork || !/^C[A-Z2-7]{55}$/.test(String(contractAddress))) return null;
  const query = new URLSearchParams({ address: contractAddress, network: portalNetwork });
  return `${PORTAL_URL}/dev-tools?${query}`;
}

// Audit findings on the portal with the problem that a Scout warning (its lint name) is about. They
// were picked by hand from the portal on 2026-12-08, and only where the problem is the same, so a
// warning without a close match gets no link. Scout doesn't notice a function that forgets to check
// who calls it, so 735 goes with the warning about an admin parameter, which such contracts often get.
const SCOUT_LINT_FINDINGS = {
  // Who may do what.
  unprotected_update_current_contract_wasm: [305],
  missing_new_admin_auth: [195],
  unnecessary_admin_parameter: [291, 735],
  delegated_spending_from_auth: [621],
  init_instead_of_constructor: [618],
  // Storage and limits.
  dynamic_storage: [280],
  dos_unexpected_revert_with_storage: [57],
  dos_unbounded_operation: [1029],
  uncached_storage_modification: [313],
  ineffective_extend_ttl: [796],
  storage_change_events: [200],
  vec_could_be_mapping: [1106],
  // Arithmetic and prices.
  divide_before_multiply: [215],
  integer_overflow_or_underflow: [202],
  front_running: [463],
  // Errors, interfaces and versions.
  avoid_panic_error: [383],
  token_interface_inference: [1041],
  soroban_version: [733],
  known_vulnerabilities: [386],
};

// Each finding's title on the portal, and the project it was found in.
const PORTAL_FINDINGS = {
  57: ['Anyone can prevent sources and destinations updates on the xCall Manager contract', 'ICON xCall'],
  195: ['Missing Admin Verification', 'Reflector Oracle Protocol'],
  200: ['Missing Events', 'Reflector DAO and Subscription contracts'],
  202: ['Unchecked arithmetic', 'Reflector DAO and Subscription contracts'],
  215: ['Precision loss issues: division-before-multiplication', 'Slender'],
  280: ['The Aggregator Stores Dynamically Sized Data in Instance Storage', 'Soroswap Aggregator'],
  291: ['Adversaries can modify bridge parameters to steal funds', 'Tricorn Bridge'],
  305: ['Unauthorized Contract Upgrade Possible Due to Insufficient Access Control', 'Wombat Exchange'],
  313: ['Changes to reward_info are not saved in the data array', 'Wombat Exchange'],
  383: ['Inconsistency in Panic Handling', 'OpenZeppelin Stellar Contracts Library'],
  386: ['Vulnerable Dependencies', 'OpenZeppelin Stellar Contracts Library'],
  463: ['Sandwich Attack Due to Lack of Slippage Tolerance', 'Soroswap Aggregator'],
  618: ['It Is Possible To Front-Run The Initialization Of The Orchestrator Contract', 'EquitX'],
  621: ['Delegated Operations Need Signatures From Both Spender And From Accounts', 'EquitX'],
  733: ['Outdated soroban-sdk Dependency Contains Three Known CVEs', 'ROZO'],
  735: ['Missing admin authorization in set_invocation_costs_config() allows anyone to set invocation costs', 'Reflector DAO and Subscription contracts'],
  796: ['Missing TTL extension for persistent storage DataKey entries can lead to DoS', 'Spectra Finance'],
  1029: ['Unbounded Entered Markets Enable Compute-Budget DoS on Liquidations', 'Peridot Finance'],
  1041: ['pToken Is Not SEP-41 Compliant, Breaking Integrations', 'Peridot Finance'],
  1106: ['Inefficient owner verification using linear search increases gas cost', 'Volta Circuit'],
};

// The portal findings to show under a Scout report: [{ lint, findings: [{ id, title, project }] }],
// in the order the warnings first appear. The lints come from the `#[warn(name)]` notes; rustc
// prints that note once per lint, not per warning.
function portalFindingsForScoutReport(report) {
  const lints = new Set([...String(report).matchAll(/#\[warn\(([a-z0-9_]+)\)\]/g)].map((match) => match[1]));
  return [...lints].filter((lint) => Object.hasOwn(SCOUT_LINT_FINDINGS, lint)).map((lint) => ({
    lint,
    findings: SCOUT_LINT_FINDINGS[lint].map((id) => {
      const [title, project] = PORTAL_FINDINGS[id];
      return { id, title, project };
    }),
  }));
}

// Adds links to similar audit findings on the portal under a Scout report, if there are any.
function appendPortalVulnerabilityLinks(consoleEl, report) {
  const related = portalFindingsForScoutReport(report);
  if (!consoleEl || related.length === 0) return;
  const box = document.createElement('div');
  box.className = 'portal-related';
  const title = document.createElement('div');
  title.className = 'portal-related-title';
  title.textContent = 'Similar audit findings on the Stellar Security Portal:';
  box.appendChild(title);
  for (const { lint, findings } of related) {
    for (const finding of findings) {
      const row = document.createElement('div');
      row.className = 'portal-related-row';
      const name = document.createElement('code');
      name.textContent = lint;
      const link = document.createElement('a');
      link.href = `${PORTAL_URL}/vulnerability/${finding.id}`;
      link.target = '_blank';
      link.rel = 'noopener';
      link.textContent = finding.title;
      row.append(name, ' ', link, ` (${finding.project})`);
      box.appendChild(row);
    }
  }
  // Shows the links, unless the user has scrolled up to read the report.
  const atBottom = consoleEl.scrollTop + consoleEl.clientHeight >= consoleEl.scrollHeight - 4;
  consoleEl.appendChild(box);
  if (atBottom) {
    consoleEl.scrollTop += box.getBoundingClientRect().top - consoleEl.getBoundingClientRect().top;
    consoleEl.scrollLeft = 0;
  }
}

// A page of the portal that counts a visit to this one in the portal's analytics. It is another
// origin, so its script can't read anything here: not the keys, the code or this page's address.
const VIEW_COUNTER_URL = `${PORTAL_URL}/ide-view.html`;

// Only the hosted IDE has that page (it refuses to be framed by any other address), and only the
// full screen IDE is counted: the portal counts its own pages.
function countsViews(pageOrigin, inFrame) {
  return !inFrame && pageOrigin === 'https://ide.stellarsecurityportal.com';
}

// Nothing waits for the frame, and nothing is shown if it is missing or blocked.
function countFullScreenView() {
  const frame = document.createElement('iframe');
  // Out of sight, but laid out: in a frame with no size the tag also reports a scroll to the end.
  frame.style.cssText = 'position: fixed; left: 0; bottom: 0; width: 1px; height: 1px; border: 0; opacity: 0; pointer-events: none';
  frame.setAttribute('aria-hidden', 'true');
  frame.tabIndex = -1;
  frame.title = 'Counts visits';
  frame.sandbox = 'allow-scripts allow-same-origin';
  frame.src = VIEW_COUNTER_URL;
  document.body.append(frame);
}

if (typeof module !== 'undefined') {
  module.exports = { countsViews, portalFindingsForScoutReport, SCOUT_LINT_FINDINGS, PORTAL_FINDINGS };
}
