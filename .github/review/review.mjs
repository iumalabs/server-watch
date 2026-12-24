// Reviews a pull request with a coding agent.
//
//   node review.mjs install       installs the agent
//   node review.mjs run  <file>   runs the agent, writes its findings to <file>
//   node review.mjs post <file>   posts the findings as a GitHub review
//
// "run" and "post" are separate so that the agent never sees a GitHub token.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const file = (name) => fileURLToPath(new URL(name, import.meta.url));
const MAX_DIFF = 300_000;
const TIMEOUT_MS = 15 * 60_000;

// To add an agent: read the prompt from stdin, allow only reading, return an object that matches schema.json.
export const AGENTS = {
  claude: {
    package: "@anthropic-ai/claude-code@2.1.357",
    command: "claude",
    args: ({ schema, model }) => [
      "--print",
      "--restricted", // only this directory, no settings files
      "--strict-mcp-config",
      "--no-session-persistence",
      "--tools", "Read,Grep,Glob",
      "--model", model || "claude-opus-5-6",
      "--effort", "medium",
      "--output-format", "json",
      "--json-schema", schema,
    ],
    result: (stdout) => {
      const reply = JSON.parse(stdout);
      if (reply.is_error || !reply.structured_output) {
        throw new Error(`claude gave no findings: ${reply.subtype} ${reply.result ?? ""}`);
      }
      console.log(`turns: ${reply.num_turns}, at API prices: $${reply.total_cost_usd?.toFixed(2)}`);
      return reply.structured_output;
    },
  },
  codex: {
    package: "@openai/codex@0.179.0",
    command: "codex",
    args: ({ schemaFile, outputFile, model }) => [
      "exec",
      "--sandbox", "read-only",
      "--ephemeral",
      "--ignore-user-config",
      "--output-schema", schemaFile,
      "--output-last-message", outputFile,
      ...(model ? ["--model", model] : []),
      "-",
    ],
    result: (_stdout, outputFile) => JSON.parse(readFileSync(outputFile, "utf8")),
  },
};

export function pickAgent(name) {
  if (!Object.hasOwn(AGENTS, name)) {
    throw new Error(`unknown agent "${name}", use one of: ${Object.keys(AGENTS).join(", ")}`);
  }
  return AGENTS[name];
}

// Lines of the new version that the diff shows, by file. GitHub accepts comments only on these.
export function commentableLines(diff) {
  const files = new Map();
  let lines;
  let next = 0;
  let oldLeft = 0;
  let newLeft = 0;
  for (const text of diff.split("\n")) {
    if (oldLeft > 0 || newLeft > 0) {
      if (text.startsWith("-")) oldLeft--;
      else if (!text.startsWith("\\")) {
        lines?.add(next++);
        newLeft--;
        if (!text.startsWith("+")) oldLeft--;
      }
      continue;
    }
    if (text.startsWith("+++ ")) {
      const path = text.slice(4).replace(/\t$/, "");
      lines = path === "/dev/null" ? undefined : new Set();
      if (lines) files.set(path.replace(/^b\//, ""), lines);
      continue;
    }
    const hunk = /^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
    if (hunk) {
      oldLeft = Number(hunk[1] ?? 1);
      next = Number(hunk[2]);
      newLeft = Number(hunk[3] ?? 1);
    }
  }
  return files;
}

export function buildReview({ findings, unchecked }, diff, agent, commit) {
  const shown = commentableLines(diff);
  const comments = [];
  const others = [];
  for (const { path, line, title, body } of findings) {
    if (shown.get(path)?.has(line)) comments.push({ path, line, side: "RIGHT", body: `**${title}**\n\n${body}` });
    else others.push(`**${title}** (\`${path}:${line}\`)\n\n${body}`);
  }
  const count = findings.length;
  const summary = count === 0 ? "No problems found." : `Found ${count} problem${count === 1 ? "" : "s"}.`;
  const body = [`${summary} Reviewed by ${agent}.`, ...others];
  if (unchecked) body.push(`Not checked: ${unchecked}`);
  return { commit_id: commit, event: "COMMENT", body: body.join("\n\n"), comments };
}

function env(name) {
  if (!process.env[name]) throw new Error(`${name} is not set`);
  return process.env[name];
}

function readDiff() {
  return execFileSync(
    "git",
    ["-c", "core.quotePath=false", "diff", "--no-color", "--no-ext-diff", "--src-prefix=a/", "--dst-prefix=b/",
      `${env("BASE_SHA")}...${env("HEAD_SHA")}`, "--", ".", ":(exclude)*.lock"],
    { encoding: "utf8", maxBuffer: 1 << 28 },
  );
}

function run(output) {
  const agent = pickAgent(env("REVIEW_AGENT"));
  const diff = readDiff();
  if (diff.length > MAX_DIFF) throw new Error(`the diff has ${diff.length} characters, the limit is ${MAX_DIFF}`);
  const input = [
    readFileSync(file("prompt.md"), "utf8"),
    `# Title\n\n${process.env.PR_TITLE ?? ""}`,
    `# Description\n\n${process.env.PR_BODY ?? ""}`,
    `# Diff\n\n${diff}`,
  ].join("\n\n");
  const schemaFile = file("schema.json");
  const outputFile = join(mkdtempSync(join(tmpdir(), "review-")), "reply.json");
  const args = agent.args({
    schema: readFileSync(schemaFile, "utf8"),
    schemaFile,
    outputFile,
    model: process.env.REVIEW_MODEL,
  });
  let stdout;
  try {
    stdout = execFileSync(agent.command, args, {
      input,
      encoding: "utf8",
      maxBuffer: 1 << 28,
      timeout: TIMEOUT_MS,
      stdio: ["pipe", "pipe", "inherit"],
    });
  } catch (error) {
    // The reason, such as a reached limit, is in the output and not in the exit code.
    throw new Error(`${agent.command} failed: ${error.message.split("\n")[0]}\n${error.stdout ?? ""}`);
  }
  const reply = agent.result(stdout, outputFile);
  writeFileSync(output, JSON.stringify(reply, null, 2));
  console.log(`findings: ${reply.findings.length}`);
}

async function post(input) {
  const review = buildReview(
    JSON.parse(readFileSync(input, "utf8")), readDiff(), env("REVIEW_AGENT"), env("HEAD_SHA"),
  );
  const url = `https://api.github.com/repos/${env("GITHUB_REPOSITORY")}/pulls/${env("PR_NUMBER")}/reviews`;
  const response = await fetch(url, {
    method: "POST",
    headers: { authorization: `Bearer ${env("GH_TOKEN")}`, accept: "application/vnd.github+json" },
    body: JSON.stringify(review),
  });
  if (!response.ok) throw new Error(`GitHub answered ${response.status}: ${await response.text()}`);
  console.log((await response.json()).html_url);
}

function install() {
  execFileSync("npm", ["install", "--global", "--no-fund", "--no-audit", "--prefix", env("AGENT_DIR"),
    pickAgent(env("REVIEW_AGENT")).package], { stdio: "inherit" });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [command, path] = process.argv.slice(2);
  const commands = { install, run, post };
  if (!Object.hasOwn(commands, command ?? "") || (command !== "install" && !path)) {
    console.error("usage: review.mjs install | run <file> | post <file>");
    process.exit(2);
  }
  try {
    await commands[command](path);
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
