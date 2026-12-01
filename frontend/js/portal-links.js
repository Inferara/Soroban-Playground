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

// Which of the portal's vulnerability tags each Scout finding (its lint name) relates to. The
// portal's vulnerabilities page filters by one tag (?tag=); it has no free-text search. The tags
// are the portal's curated list, read on 2026-11-30 from GET /api/v1/tags (Access Control,
// Configuration, Deployment, Documentation, Inflation, Logic Bug, Rounding, Rust, Storage,
// Testing). A finding that fits none gets no link.
const SCOUT_LINT_PORTAL_TAGS = {
  // Who may do what.
  unprotected_update_current_contract_wasm: 'Access Control',
  missing_new_admin_auth: 'Access Control',
  unrestricted_transfer_from: 'Access Control',
  unprotected_mapping_operation: 'Access Control',
  unnecessary_admin_parameter: 'Access Control',
  set_contract_storage: 'Access Control',
  delegated_spending_from_auth: 'Access Control',
  // Storage use.
  dynamic_storage: 'Storage',
  unsafe_map_get: 'Storage',
  uncached_storage_modification: 'Storage',
  ineffective_extend_ttl: 'Storage',
  storage_change_events: 'Storage',
  dos_unexpected_revert_with_storage: 'Storage',
  vec_could_be_mapping: 'Storage',
  infinite_recursion_over_storage: 'Storage',
  // Arithmetic and precision.
  divide_before_multiply: 'Rounding',
  incorrect_exponentiation: 'Rounding',
  integer_overflow_or_underflow: 'Logic Bug',
  overflow_check: 'Logic Bug',
  // Rust-level hazards.
  unsafe_unwrap: 'Rust',
  unsafe_expect: 'Rust',
  empty_expect: 'Rust',
  avoid_panic_error: 'Rust',
  assert_violation: 'Rust',
  avoid_unsafe_block: 'Rust',
  avoid_core_mem_forget: 'Rust',
  // Dependencies and versions.
  soroban_version: 'Configuration',
  known_vulnerabilities: 'Configuration',
  contract_import_dependency: 'Configuration',
  // Contract logic.
  front_running: 'Logic Bug',
  insufficiently_random_values: 'Logic Bug',
  dos_unbounded_operation: 'Logic Bug',
  unused_return_enum: 'Logic Bug',
  iterators_over_indexing: 'Logic Bug',
  token_interface_events: 'Logic Bug',
  token_interface_inference: 'Logic Bug',
  init_instead_of_constructor: 'Deployment',
};

// The portal tags a Scout report's findings relate to, with how many findings each has, in the
// order they first appear. Scout prints each finding's lint as `#[warn(name)]`.
function portalTagsForScoutReport(report) {
  const counts = new Map();
  for (const match of String(report).matchAll(/#\[warn\(([a-z0-9_]+)\)\]/g)) {
    const tag = SCOUT_LINT_PORTAL_TAGS[match[1]];
    if (tag) counts.set(tag, (counts.get(tag) || 0) + 1);
  }
  return [...counts.entries()].map(([tag, findings]) => ({ tag, findings }));
}

// Adds "related vulnerabilities on the portal" links under a Scout report, if any finding
// relates to one of the portal's tags.
function appendPortalVulnerabilityLinks(consoleEl, report) {
  const tags = portalTagsForScoutReport(report);
  if (!consoleEl || tags.length === 0) return;
  const box = document.createElement('div');
  box.className = 'portal-related';
  const title = document.createElement('div');
  title.className = 'portal-related-title';
  title.textContent = 'Related vulnerabilities on the Stellar Security Portal:';
  box.appendChild(title);
  for (const { tag, findings } of tags) {
    const link = document.createElement('a');
    link.href = `${PORTAL_URL}/vulnerabilities?${new URLSearchParams({ tag })}`;
    link.target = '_blank';
    link.rel = 'noopener';
    link.textContent = `${tag} (${findings} ${findings === 1 ? 'finding' : 'findings'} here)`;
    box.appendChild(link);
  }
  consoleEl.appendChild(box);
}
