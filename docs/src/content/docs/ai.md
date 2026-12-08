---
title: AI Assistants
description: Connect Claude Code, Codex, and other MCP clients to your SoroPG workspace.
---

SoroPG can connect to AI coding assistants through the `soropg-mcp` MCP server. This lets an assistant read and edit files in your open SoroPG browser workspace, then run SoroPG build, test, and audit commands.

## Before you start

You need:

- Node.js 20 or newer.
- SoroPG open in your browser.
- An MCP API key from the SoroPG AI Assisted Development / MCP Setup panel.

Keep the SoroPG tab open while your assistant is connected.

## Which package

Use the package the IDE itself serves. It is built from this IDE's source for this IDE's API; the `soropg-mcp` package on the npm registry is a separate build, made for a different server.

**AI > MCP Setup** in the IDE has the exact text to copy for Claude Code, Codex and other clients, on Windows, macOS and Linux, with your key already in it. The package's address (for example `https://your-ide-address/mcp/soropg-mcp-HASH.tgz`) is named after the package itself, so it changes only when the MCP server changes, not with every IDE update, and an address you already use keeps working. When the IDE needs a newer MCP server than the one you have, its tools answer with a message that contains the new command: put it in your MCP config in place of the old one and restart your client.

## Quick check

Run this once in a terminal to make sure npm can start the MCP server:

```bash
npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help
```

You do not need to keep this command running. Your AI assistant will start `soropg-mcp` from its MCP config.

## Codex setup

Open `~/.codex/config.toml` and add:

```toml
[mcp_servers.soropg]
command = "npx"
args = ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"]
env = { SOROPG_API_URL = "https://your-ide-address", SOROPG_API_KEY = "paste-your-soropg-api-key-here" }
```

Restart Codex. You should see SoroPG tools such as `soropg_list_projects`, `soropg_read_file`, and `soropg_run_command`.

## Claude Code setup

Add this MCP server to your Claude Code config:

```json
{
  "mcpServers": {
    "soropg": {
      "command": "npx",
      "args": ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"],
      "env": {
        "SOROPG_API_URL": "https://your-ide-address",
        "SOROPG_API_KEY": "paste-your-soropg-api-key-here"
      }
    }
  }
}
```

Restart Claude Code after saving the config.

## Windows

On Windows, `npx` is a script that most clients can't start themselves. Let `cmd` start it:

```json
"command": "cmd",
"args": ["/c", "npx", "-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"]
```

The Claude Code command needs quotes around the `--`, because PowerShell drops a bare one:

```powershell
claude mcp add --env SOROPG_API_URL=https://your-ide-address --env SOROPG_API_KEY=your-key --scope user soropg "--" cmd /c npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp
```

If PowerShell says that running scripts is disabled, run the command in Command Prompt.

## Optional settings

Every config needs `SOROPG_API_URL` (the API URL on the IDE's AI page) and `SOROPG_API_KEY`.

Use these only if needed:

```bash
SOROPG_API_URL=https://your-ide-address
SOROPG_PROJECT_ID=workspace-id
```

- `SOROPG_API_URL` is required: the address of the IDE you use, the API URL its AI page shows.
- `SOROPG_PROJECT_ID` sets a default workspace. If you skip it, ask the assistant to run `soropg_list_projects` first.

## What the assistant can do

The MCP server gives your assistant access to SoroPG tools for listing projects, reading files, creating files, replacing files, applying patches, deleting files, moving files, and running build, test, or audit.

The assistant can only reach workspaces exposed through your active SoroPG browser session and API key.

## Troubleshooting

If the assistant cannot connect, run:

```bash
npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help
```

If that fails, install or update Node.js.

If npm says `EALLOWREMOTE`, the command is missing `--allow-remote=root`: npm 12 and newer only install a package from a web address with it.

If the assistant says `SOROPG_API_KEY` is missing, check that the key is pasted into the MCP config and restart the assistant.

If no projects are found, keep the SoroPG browser tab open and ask the assistant to run `soropg_list_projects`.

If you are running a local SoroPG development server, set `SOROPG_API_URL` to its local origin:

```toml
env = { SOROPG_API_URL = "http://127.0.0.1:3003", SOROPG_API_KEY = "paste-your-soropg-api-key-here" }
```
