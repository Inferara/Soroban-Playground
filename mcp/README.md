# SoroPG MCP Server

`soropg-mcp` lets MCP-compatible coding agents work with Soroban Playground
workspaces. It connects your local MCP client to the SoroPG browser IDE through
the SoroPG API.

```text
MCP client -> soropg-mcp over stdio -> SoroPG API -> open browser IDE workspace
```

Use the package the IDE itself serves. It is built from this repository for this IDE's API; the `soropg-mcp` package on the npm registry is a separate build, made for a different server.

**AI > MCP Setup** in the IDE has the exact text to copy for Claude Code, Codex and other clients, on Windows, macOS and Linux, with your key already in it. The package's address (for example `https://your-ide-address/mcp/soropg-mcp-HASH.tgz`) is named after the package itself, so it changes only when the MCP server changes, not with every IDE update, and an address you already use keeps working. When the IDE needs a newer MCP server than the one you have, its tools answer with a message that contains the new command: put it in your MCP config in place of the old one and restart your client. `scripts/pack-mcp.sh` builds the package and the server image serves it.

The server does not copy your project to disk and does not need to be run from
the Soroban Playground repository.

## Prerequisites

- Node.js 20 or newer.
- A SoroPG browser tab with the AI Assisted Development / MCP Setup panel open.
- A SoroPG MCP API key from that panel.

## Quick Check

Run this once to make sure Node can start the IDE's MCP server:

```bash
npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help
```

You do not need to keep this command running. The command speaks MCP over stdio,
so it is normally started by Claude Code, Codex, or another MCP client from the
configuration below.

## Environment Variables

`SOROPG_API_URL` (the API URL on the IDE's AI page) and `SOROPG_API_KEY` are required, unless you use a config file.

```bash
SOROPG_API_URL=https://your-ide-address
SOROPG_API_KEY=your-key-from-soropg
SOROPG_PROJECT_ID=workspace-id
```

- `SOROPG_API_KEY`: required API key from the SoroPG AI Assisted Development / MCP Setup panel.
- `SOROPG_API_URL`: required: the address of the IDE you use, the API URL its AI page shows.
- `SOROPG_PROJECT_ID`: optional default workspace id. You can also pass
  `projectId` to each tool.
- `SOROPG_CONFIG`: optional path to a JSON config file.

Default config file location:

```text
~/.config/soropg-mcp/config.json
```

Example config file:

```json
{
  "apiUrl": "https://your-ide-address",
  "apiKey": "your-key-from-soropg",
  "projectId": "workspace-id"
}
```

## Claude Code Config

Add this to your Claude Code MCP configuration:

```json
{
  "mcpServers": {
    "soropg": {
      "command": "npx",
      "args": ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"],
      "env": {
        "SOROPG_API_URL": "https://your-ide-address",
        "SOROPG_API_KEY": "your-key-from-soropg"
      }
    }
  }
}
```

## Codex Config

Add this to `~/.codex/config.toml`:

```toml
[mcp_servers.soropg]
command = "npx"
args = ["-y", "--allow-remote=root", "--package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz", "soropg-mcp"]
env = { SOROPG_API_URL = "https://your-ide-address", SOROPG_API_KEY = "your-key-from-soropg" }
```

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

## Tools

- `soropg_list_projects`
- `soropg_get_project`
- `soropg_list_files`
- `soropg_read_file`
- `soropg_create_file`
- `soropg_replace_file`
- `soropg_apply_patch`
- `soropg_delete_file`
- `soropg_move_file`
- `soropg_run_command`

`soropg_apply_patch` expects unified diff hunks for one target file. Include
`@@ -old,+new @@` hunk headers. Do not send raw inserted `+` lines or Codex
`*** Begin Patch` format; use `soropg_replace_file` for full-file rewrites.

Allowed commands are `build`, `test`, and `audit`. `deploy` is present for
tool compatibility but returns unsupported in v1 so wallet signing stays in the
browser flow.

## Troubleshooting

Run `npx -y --allow-remote=root --package=https://your-ide-address/mcp/soropg-mcp-HASH.tgz soropg-mcp --help` to confirm Node can start the MCP server.

If npm says `EALLOWREMOTE`, the command is missing `--allow-remote=root`: npm 12 and newer only install a package from a web address with it.

If your MCP client says the server exited, check that `SOROPG_API_KEY` is set or
that `~/.config/soropg-mcp/config.json` contains `apiKey`.

If tools cannot find a workspace, keep the SoroPG browser IDE tab open and run
`soropg_list_projects`. Set `SOROPG_PROJECT_ID` only after you know the workspace
id.

If you are using a local SoroPG development server, set `SOROPG_API_URL`, for
example:

```bash
SOROPG_API_URL=http://127.0.0.1:3003
```

## Building the package

Nothing is published to the npm registry. The IDE serves its own build: `scripts/pack-mcp.sh <output directory>` installs this directory from its lockfile, bundles the server into one file and packs it, and the server image serves it as `/mcp/soropg-mcp-<hash>.tgz`, named after its content. To test a change, run `npm test` here; to try the package, run the script and point `npx -y --allow-remote=root --package=<path to the .tgz> soropg-mcp` at the result.
