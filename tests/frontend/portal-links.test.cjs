// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { portalFindingsForScoutReport, SCOUT_LINT_FINDINGS, PORTAL_FINDINGS } = require('../../frontend/js/portal-links.js');

const warned = (...lints) => lints.map((lint) => `  = note: \`#[warn(${lint})]\` on by default
`).join('');
const ids = (report) => portalFindingsForScoutReport(report).map(({ lint, findings }) => [lint, findings.map(({ id }) => id)]);

test('each kind of warning gets its own findings, once, in the order of the report', () => {
  assert.deepEqual(
    ids(warned('init_instead_of_constructor', 'dynamic_storage', 'missing_new_admin_auth', 'init_instead_of_constructor', 'unnecessary_admin_parameter')),
    [['init_instead_of_constructor', [618]], ['dynamic_storage', [280]], ['missing_new_admin_auth', [195]], ['unnecessary_admin_parameter', [291, 735]]],
  );
});

test('a warning with no similar finding gets no link', () => {
  assert.deepEqual(ids(warned('avoid_vec_map_input', 'token_interface_events', 'constructor')), []);
  assert.deepEqual(ids('warning: unused variable'), []);
});

test('every finding has a title and a project, and every one is used', () => {
  const linked = new Set(Object.values(SCOUT_LINT_FINDINGS).flat().map(String));
  assert.deepEqual([...linked].sort(), Object.keys(PORTAL_FINDINGS).sort());
  for (const [title, project] of Object.values(PORTAL_FINDINGS)) assert.ok(title && project);
});
