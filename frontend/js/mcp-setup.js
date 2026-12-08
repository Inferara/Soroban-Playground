// What to paste to add this IDE's MCP server to an AI client. The package comes from this IDE, and
// npm 12 only installs a package from an address with --allow-remote. On Windows, npx is a script
// that clients can't start themselves, so `cmd /c` does.
//
//   client      'claude-code' (a command), 'codex' (TOML) or 'json' (any other client's config)
//   windows     whether the client runs on Windows
function mcpSetupText(client, { windows, origin, packagePath, apiKey }) {
  const npx = ['npx', '-y', '--allow-remote=root', `--package=${origin}${packagePath}`, 'soropg-mcp'];
  const [command, ...args] = windows ? ['cmd', '/c', ...npx] : npx;
  const env = { SOROPG_API_URL: origin, SOROPG_API_KEY: apiKey };

  if (client === 'claude-code') {
    // --env takes every word up to the next option, so the name can't follow it directly. Windows
    // PowerShell drops a bare --, and Command Prompt only knows double quotes.
    const vars = Object.entries(env).map(([name, value]) => `--env ${shellWord(`${name}=${value}`, windows)}`).join(' ');
    return `claude mcp add ${vars} --scope user soropg ${windows ? '"--"' : '--'} ${[command, ...args].join(' ')}`;
  }
  if (client === 'codex') {
    const vars = Object.entries(env).map(([name, value]) => `${name} = ${JSON.stringify(value)}`).join(', ');
    return [
      '[mcp_servers.soropg]',
      `command = ${JSON.stringify(command)}`,
      `args = [${args.map((arg) => JSON.stringify(arg)).join(', ')}]`,
      `env = { ${vars} }`,
    ].join('\n');
  }
  return JSON.stringify({ mcpServers: { soropg: { command, args, env } } }, null, 2);
}

// One word of a command, in quotes if it has anything the shell (PowerShell on Windows) could read
// as more than text. A key that the user typed can have anything in it.
function shellWord(word, windows) {
  if (/^[\w./:=+-]*$/.test(word)) return word;
  return `'${word.replaceAll("'", windows ? "''" : "'\\''")}'`;
}

// Where that text goes.
function mcpSetupHint(client, windows) {
  if (client === 'claude-code') return windows ? 'Run this in PowerShell or Command Prompt:' : 'Run this in a terminal:';
  if (client === 'codex') return windows ? 'Add this to %USERPROFILE%\\.codex\\config.toml:' : 'Add this to ~/.codex/config.toml:';
  return "Add this to your client's MCP config:";
}

if (typeof module !== 'undefined') module.exports = { mcpSetupText, mcpSetupHint };
