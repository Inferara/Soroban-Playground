import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { IdeClient } from "../src/ideClient.js";
import { MCP_VERSION, VERSION_HEADER } from "../src/version.js";

describe("version", () => {
  it("matches package.json", () => {
    const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
    expect(MCP_VERSION).toBe(pkg.version);
  });

  it("is sent with every call to the IDE", async () => {
    const seen: Headers[] = [];
    const client = new IdeClient(
      { apiUrl: "https://ide.example", apiKey: "k".repeat(40) },
      (async (_url: string, init: RequestInit) => {
        seen.push(new Headers(init.headers));
        return new Response("[]", { status: 200 });
      }) as unknown as typeof fetch,
    );
    await client.listProjects();
    expect(seen).toHaveLength(1);
    expect(seen[0].get(VERSION_HEADER)).toBe(MCP_VERSION);
  });

  it("shows the IDE's refusal, which names the command to use", async () => {
    const message = "This IDE needs SoroPG MCP server 0.3.0 or newer. Replace the command with: npx -y --package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz soropg-mcp";
    const client = new IdeClient(
      { apiUrl: "https://ide.example", apiKey: "k".repeat(40) },
      (async () => new Response(JSON.stringify({ error: message }), { status: 426 })) as unknown as typeof fetch,
    );
    await expect(client.listProjects()).rejects.toThrow(message);
  });
});
