// Exercise Pi's real MCP client without a model account or provider request.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [runtime, configPath] = process.argv.slice(2);
const load = (packageName, file = "index.js") => import(pathToFileURL(
  join(runtime, "node_modules/@earendil-works", packageName, "dist", file)).href);
const { McpClient, StdioTransport, validateMcpServerConfig } = await load("pi-mcp");
const { loadSkills } = await load("pi-coding-agent", "core/skills.js");
const { skills, diagnostics } = loadSkills({ cwd: process.cwd(), agentDir: process.env.PI_CODING_AGENT_DIR,
  skillPaths: [], includeDefaults: true });
assert.equal(diagnostics.length, 0);
assert.equal(skills.filter((skill) => skill.name === "blob").length, 1);

const config = JSON.parse(readFileSync(configPath, "utf8")).mcpServers.blob;
assert.equal(validateMcpServerConfig("blob", config).kind, "stdio");
assert.equal(config.exposure, "direct");
const client = new McpClient({ name: "blob-pi-acceptance", version: "1", requestTimeoutMs: 15000 });
async function tool(name, args, error) {
  const result = await client.callTool(name, args);
  const data = result.structuredContent;
  assert.deepEqual(JSON.parse(result.content[0].text), data);
  if (error) {
    assert.equal(result.isError, true);
    assert.equal(data.error.code, error);
  } else {
    assert.ok(!result.isError);
  }
  return data;
}
try {
  await client.connect(new StdioTransport({ ...config, cwd: process.cwd() }));
  assert.deepEqual((await client.listTools()).map((t) => t.name).sort(),
    ["blob_checkpoint", "blob_get", "blob_list", "blob_put", "blob_resume"]);
  const resumed = await tool("blob_resume", { task: "cursor-to-pi" });
  const artifact = resumed.checkpoint.artifacts[0];
  assert.equal((await tool("blob_get", { uri: artifact.uri })).content, "Hello from Cursor");
  assert.ok((await tool("blob_list", { namespace: "getting-started" })).objects.length > 0);
  const saved = await tool("blob_put", {
    namespace: "getting-started", name: "pi.txt", content: "Hello from Pi", if_version: 0,
  });
  await tool("blob_put", {
    namespace: "getting-started", name: "pi.txt", content: "Stale write", if_version: 0,
  }, "conflict");
  await tool("blob_put", { namespace: "private", name: "blocked", content: "test" }, "forbidden");
  await tool("blob_checkpoint", {
    task: "pi-to-cursor", status: "in_progress", summary: "Pi read the Cursor handoff",
    next_action: "Read the reply in Cursor", auto_context: false, if_version: 0,
    artifacts: [{ uri: saved.uri, description: "Pi reply" }],
  });
  console.log("PASS: Pi discovers the skill and completes all five MCP tools, handoffs, conflict and scope checks");
} finally {
  await client.close();
}
