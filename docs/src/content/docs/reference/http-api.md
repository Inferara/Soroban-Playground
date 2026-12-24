---
title: HTTP API
description: Reference for SoroPG server endpoints used by the frontend.
---

The SoroPG frontend calls these endpoints on the same origin as the editor. Build, test, audit, and interface endpoints stream plain text responses. On a server with sign-in, builds, tests, audits and the AI assistant need a signed-in user (the session cookie).

These endpoints are primarily internal to the SoroPG frontend. They are useful for understanding behavior or building local tooling, but request and stream formats are optimized for the browser UI.

## Builds, tests and audits

`POST /compile` builds the project to WASM, `POST /test` runs its unit tests, and `POST /scout-audit` runs Scout on it. All three take the same request and answer the same way.

Request body:

```json
{
  "files": {
    "Cargo.toml": "...",
    "src/lib.rs": "...",
    "src/test.rs": "..."
  }
}
```

A single-file project can be sent as `{ "code": "..." }`. A project may have at most 100 files and 2 MB in total, and only crates.io dependencies.

Response:

- `200 text/plain`, streamed: first the place in the build queue if the job has to wait, then the job's output. A space is sent every 25 seconds to keep the connection open.
- `400` with the reason, if the project can't be run as sent.
- `401`, if the server needs sign-in and you aren't signed in: `{ "error": "...", "code": "sign_in_required" }`.

The status is `200` even for a job that fails, because the answer starts before the job ends. When a job fails, or the queue refuses it (the queue is full, you already have a job waiting, or you reached the hourly or daily limit), the stream says so in a part that starts with `Build Errors:`, `Test Errors:` or `Scout Audit Errors:`.

A successful `/compile` ends with the WASM in base64, between the lines `<<<SOROBAN_WASM_BASE64_START>>>` and `<<<SOROBAN_WASM_BASE64_END>>>`.

## POST /interface

Reads a deployed contract's interface with the Stellar CLI. It works without signing in.

Request body:

```json
{
  "contract": "CONTRACT_ID",
  "network": "testnet"
}
```

`network` is `testnet`, `futurenet`, `public` or `mainnet` (the same as `public`).

Response:

- `200 text/plain`, streamed: the interface, or a message that starts with `Interface Errors:`.
- `400` for an unknown network or something that isn't a contract id.
- `429` if the build queue can't take it right now.

## GET /friendbot

Funds an account through the friendbot configured on the server.

Query parameters:

- `addr`: account public key to fund (a `G...` account id).

The server calls only the friendbot set in its `FRIENDBOT_URL` environment variable (for example `http://localhost:8000/friendbot` for a local quickstart network). When `FRIENDBOT_URL` is not set the endpoint answers 404. The page itself funds accounts by calling the friendbot directly, so most setups don't need this.

Example:

```text
/friendbot?addr=G...
```

The response keeps the upstream status code; the body is returned as plain text.

## Sign-in

- `GET /api/auth/me`: whether this server needs sign-in and who is signed in: `{ "signInRequired": true, "signedIn": true, "name": "..." }`. On a server that signs people in from the portal it also has `id`, `portalPage` and `followsPortal`.
- `GET /auth/login?with=google` (or `discord`): starts signing in. `404` on a server without sign-in. With `&then=popup` (the IDE in the portal's frame opens it in a window of its own), the sign-in ends on `/signed-in.html`, which tells the page in the frame and closes.
- `POST /auth/logout`: signs out.
- `POST /auth/portal/start`, `POST /auth/portal/finish` and `POST /auth/portal/end`: used by the IDE's own page to sign in somebody who is signed in to the portal, and to sign them out when they are gone from there. `404` where that is off.

## GET /api/features

What this server offers: `githubPublish` (whether the "Publish to GitHub" form is on), `mcpPackage` (the path of its MCP server package, or null) and `mcpSetupCommand` (the command that sets the MCP server up).

## POST /api/ai/assistant

Sends a message to the AI assistant about a workspace open in the browser. Like the MCP bridge API below, it takes the user's key as a bearer token.

```json
{
  "session_id": "...",
  "active_workspace_id": "...",
  "message": "..."
}
```

The answer is `200 application/x-ndjson`: one JSON event per line, as they happen. Otherwise it is JSON with `error` and, in most cases, a `code`: `401` without sign-in, `429` when a limit is reached (with `Retry-After` when waiting helps), and `503` when the assistant isn't set up or isn't available.

## MCP bridge API

The MCP bridge API is used by the local TypeScript MCP server in `mcp/`. It is authenticated with:

```text
Authorization: Bearer USER_API_KEY
```

The browser IDE generates the key from **Settings > AI / MCP Access** and keeps the user's current workspaces connected while the tab is open. The v1 bridge does not persist remote projects after the browser session expires.

Project endpoints:

- `GET /api/mcp/v1/projects`
- `GET /api/mcp/v1/projects/{project_id}`
- `GET /api/mcp/v1/projects/{project_id}/files`
- `GET /api/mcp/v1/projects/{project_id}/file?path=src/lib.rs`
- `POST /api/mcp/v1/projects/{project_id}/file`
- `DELETE /api/mcp/v1/projects/{project_id}/file?path=src/lib.rs`
- `POST /api/mcp/v1/projects/{project_id}/move`
- `POST /api/mcp/v1/projects/{project_id}/commands`

Browser relay endpoints:

- `POST /api/mcp/v1/browser/heartbeat`
- `GET /api/mcp/v1/browser/changes?session_id=...&since=0`
- `POST /api/mcp/v1/browser/close`: the page is going away, so its projects can't be read or changed any more. Edits it hadn't fetched are kept for 10 minutes, for the next page that shares the project.

The heartbeat's `accepted` lists the workspaces whose files the server took. It doesn't take a workspace that an agent has changed since the page last fetched changes: the page merges the two, and sends the result.

`GET /api/mcp/v1/projects` answers `404` when no page shares anything with this key. In its answer, `active` is true for the workspace that is open in the page.

A command's answer has its `output` as plain text, and how long it waited in the build queue (`queue_seconds`) and ran (`run_seconds`).

Replacing a file answers `409` if the user has changed it in the browser since an agent last read or wrote it. Read it again first.

Builds, tests and audits started here count against the user signed in on the page that shares the project.

File paths use the same safe relative path rules as the IDE. Command execution is whitelisted to `build`, `test`, and `audit`; `deploy` returns an unsupported v1 error so transaction signing remains in the browser wallet flow.

## Static routes

The same Rust process also serves:

- `/` from the SoroPG frontend directory.
- `/docs/` from the generated Starlight documentation build.
- `/llms.txt` from the frontend static directory for AI-agent context.
