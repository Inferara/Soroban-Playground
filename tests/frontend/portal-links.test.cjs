// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { countsViews, portalFindingsForScoutReport, SCOUT_LINT_FINDINGS, PORTAL_FINDINGS } = require('../../frontend/js/portal-links.js');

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

test('only the hosted IDE, full screen, counts its views', () => {
  const hosted = 'https://ide.stellarsecurityportal.com';
  assert.equal(countsViews(hosted, false), true);
  assert.equal(countsViews(hosted, true), false, "in the portal's frame");
  assert.equal(countsViews('http://127.0.0.1:3003', false), false, 'a copy someone runs themselves');
});

test('no analytics event carries a contract address', () => {
  const dir = path.join(__dirname, '../../frontend/js');
  const calls = fs.readdirSync(dir).filter((name) => name.endsWith('.js')).flatMap((name) => (
    [...fs.readFileSync(path.join(dir, name), 'utf8').matchAll(/(?<!function )trackAnalyticsEvent\([\s\S]*?\);/g)].map(([call]) => `${name}: ${call}`)
  ));
  assert.ok(calls.length >= 5);
  assert.deepEqual(calls.filter((call) => /contract_?id|address/i.test(call)), []);
});
