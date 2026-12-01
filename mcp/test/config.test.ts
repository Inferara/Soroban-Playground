import { afterEach, describe, expect, it } from "vitest";

import { loadConfig } from "../src/config.js";

const saved = { ...process.env };

function setEnv(values: Record<string, string | undefined>) {
  for (const name of ["SOROPG_API_URL", "SOROPG_API_KEY", "SOROPG_PROJECT_ID"]) delete process.env[name];
  // A config file that doesn't exist, so the user's own file can't leak into the test.
  process.env.SOROPG_CONFIG = "/nonexistent/soropg-mcp-test.json";
  for (const [name, value] of Object.entries(values)) {
    if (value !== undefined) process.env[name] = value;
  }
}

afterEach(() => {
  process.env = { ...saved };
});

describe("loadConfig", () => {
  it("needs the IDE's API URL: there is no default address", () => {
    setEnv({ SOROPG_API_KEY: "k".repeat(40) });
    expect(() => loadConfig()).toThrow(/SOROPG_API_URL/);
  });

  it("takes the URL and key it is given", () => {
    setEnv({ SOROPG_API_URL: "https://ide.example/", SOROPG_API_KEY: "k".repeat(40) });
    expect(loadConfig()).toEqual({ apiUrl: "https://ide.example", apiKey: "k".repeat(40), projectId: undefined });
  });
});
