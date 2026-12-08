// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { mcpSetupText, mcpSetupHint } = require('../../frontend/js/mcp-setup.js');

const ide = { origin: 'https://ide.example', packagePath: '/mcp/soropg-mcp-0123456789ab.tgz', apiKey: 'key_-1' };
const npx = ['npx', '-y', '--allow-remote=root', '--package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz', 'soropg-mcp'];

test('the Claude Code command', () => {
  assert.equal(
    mcpSetupText('claude-code', { ...ide, windows: false }),
    `claude mcp add --env SOROPG_API_URL=https://ide.example --env SOROPG_API_KEY=key_-1 --scope user soropg -- ${npx.join(' ')}`,
  );
  assert.match(
    mcpSetupText('claude-code', { ...ide, windows: true }),
    / --scope user soropg "--" cmd \/c npx -y --allow-remote=root /,
  );
});

test('a key with shell characters is quoted', () => {
  const command = (windows) => mcpSetupText('claude-code', { ...ide, windows, apiKey: "a b;$c&'d" });
  assert.ok(command(false).includes("--env 'SOROPG_API_KEY=a b;$c&'\\''d' --scope"));
  assert.ok(command(true).includes("--env 'SOROPG_API_KEY=a b;$c&''d' --scope"));
});

test('the Codex config', () => {
  assert.equal(
    mcpSetupText('codex', { ...ide, windows: true }),
    [
      '[mcp_servers.soropg]',
      'command = "cmd"',
      'args = ["/c", "npx", "-y", "--allow-remote=root", "--package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz", "soropg-mcp"]',
      'env = { SOROPG_API_URL = "https://ide.example", SOROPG_API_KEY = "key_-1" }',
    ].join('\n'),
  );
  assert.match(mcpSetupText('codex', { ...ide, windows: false }), /^command = "npx"$/m);
});

test('the JSON config', () => {
  const env = { SOROPG_API_URL: 'https://ide.example', SOROPG_API_KEY: 'key_-1' };
  const config = (windows) => JSON.parse(mcpSetupText('json', { ...ide, windows })).mcpServers.soropg;
  assert.deepEqual(config(false), { command: 'npx', args: npx.slice(1), env });
  assert.deepEqual(config(true), { command: 'cmd', args: ['/c', ...npx], env });
});

test('the hint says where it goes', () => {
  assert.match(mcpSetupHint('claude-code', true), /PowerShell or Command Prompt/);
  assert.match(mcpSetupHint('codex', false), /config\.toml/);
  assert.match(mcpSetupHint('json', false), /MCP config/);
});
