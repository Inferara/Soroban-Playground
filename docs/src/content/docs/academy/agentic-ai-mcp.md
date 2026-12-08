---
title: "SoroPG + Agentic AI via MCP"
description: Connect Codex, Claude Code, or another MCP client to a live SoroPG browser workspace.
---

SoroPG can expose your open browser workspace to agentic coding tools through the `soropg-mcp` server. This lets tools such as Codex or Claude Code inspect files, edit projects, and run SoroPG build, test, and audit commands while SoroPG remains the live contract workspace.

Keep the SoroPG tab open while using MCP. The browser session is the bridge.

## What MCP adds

The built-in AI assistant is useful for focused browser-based edits. MCP is for external agentic tools that can work across files, inspect project state, and run tool calls as part of a longer coding task.

Through MCP, an agent can:

- List SoroPG projects.
- Read files from a workspace.
- Create, replace, patch, move, or delete files.
- Run build, test, and audit commands.

Only expose workspaces you are comfortable letting the agent inspect or edit.

## Open MCP setup in SoroPG

1. Open **Academy**.
2. Select **SoroPG + Agentic AI = Magic: Claude Code or Codex via MCP**.
3. Click **Open MCP Setup**.

The setup panel shows the browser bridge state, API URL, active workspace, and the API key your local MCP server needs.

## Generate a browser key

Generate a SoroPG MCP key from the setup panel. This key authorizes the local `soropg-mcp` process to reach your open browser session.

Use the package the IDE itself serves. It is built from this IDE's source for this IDE's API; the `soropg-mcp` package on the npm registry is a separate build, made for a different server.

**AI > MCP Setup** in the IDE has the exact text to copy for Claude Code, Codex and other clients, on Windows, macOS and Linux, with your key already in it. The package's address (for example `https://your-ide-address/mcp/soropg-mcp-HASH.tgz`) is named after the package itself, so it changes only when the MCP server changes, not with every IDE update, and an address you already use keeps working. When the IDE needs a newer MCP server than the one you have, its tools answer with a message that contains the new command: put it in your MCP config in place of the old one and restart your client.

Keep the key private. If you rotate or clear it, update your MCP client config.

## Confirm Node.js

The MCP server is started with `npx`, so your local machine needs Node.js 20 or newer.

Run:

```bash
npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help
```

This checks that npm can fetch and start the package. Your MCP client will run the server automatically after configuration.

## Configure Codex

Add a SoroPG MCP server entry to `~/.codex/config.toml`:

```toml
[mcp_servers.soropg]
command = "npx"
args = ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"]
env = { SOROPG_API_URL = "https://your-ide-address", SOROPG_API_KEY = "paste-your-soropg-api-key-here" }
```

Restart Codex after saving the file.

For local SoroPG development, include the local server URL:

```toml
[mcp_servers.soropg]
command = "npx"
args = ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"]
env = { SOROPG_API_URL = "http://127.0.0.1:3003", SOROPG_API_KEY = "paste-your-soropg-api-key-here" }
```

## Configure Claude Code

Add the MCP server to your Claude Code config:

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

## On Windows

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

## Verify the connection

Ask the agent to list SoroPG projects. It should call a tool such as `soropg_list_projects` and return the workspaces exposed by your open browser tab.

Then ask it to read one file from the active workspace. Start with inspection before allowing edits.

Good first prompt:

```text
List my SoroPG projects, identify the active workspace, then read src/lib.rs and summarize the contract without editing anything.
```

## Let the agent make one controlled edit

Once inspection works, ask for a small, reviewable change.

Example:

```text
In the active SoroPG workspace, add one unit test for the existing hello function.
Use the smallest patch possible, then run the SoroPG test command.
```

Review every changed file in SoroPG after the agent finishes. If the agent ran tests, read the output. If it did not run tests, run them yourself.

## Finish the course

Return to Academy and mark the course complete after you have:

- Generated a SoroPG MCP key.
- Configured an external MCP client.
- Confirmed the agent can list projects.
- Asked the agent to inspect or safely edit a workspace.
- Reviewed the result in SoroPG.

## Troubleshooting

If the agent cannot find projects, keep the SoroPG browser tab open and refresh the MCP setup panel.

If the agent says the API key is missing, paste the current key into the MCP config and restart the client.

If `npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help` fails, update Node.js or check npm access. If npm says `EALLOWREMOTE`, the command is missing `--allow-remote=root`: npm 12 and newer only install a package from a web address with it.

If you are using a local SoroPG server, set `SOROPG_API_URL` to the local origin.
