// Runs the built Worker with `cf dev --mode test` against a small Telegram server.
// Mode "test" in cloudflare.config.ts sets the tokens and uses seconds instead of minutes.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { rm } from "node:fs/promises";
import { createServer } from "node:http";
import { after, before, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

const URL = "http://127.0.0.1:18080/report";
const mains = { status: "OL", charge: 100, runtime: 3000, voltage: 220 };
const battery = { status: "OB DISCHRG", charge: 32, runtime: 780, voltage: 165 };

const messages = [];
const telegram = { status: 200, delay: 0 };
let server, worker;
let log = "";

function post(body, token = "report", url = URL) {
  return fetch(url, {
    method: "POST",
    headers: { authorization: `Bearer ${token}` },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
}

function read(token = "read") {
  return fetch(URL, { headers: { authorization: `Bearer ${token}` } });
}

/** Wait for the next message. */
async function message(start, within = 8000) {
  const end = Date.now() + within;
  while (messages.length === 0) {
    assert.ok(Date.now() < end, `no message "${start}"\n${log.slice(-3000)}`);
    await sleep(50);
  }
  const text = messages.shift();
  assert.ok(text.startsWith(start), `expected "${start}", got "${text}"`);
  return text;
}

before(async () => {
  server = createServer(async (request, response) => {
    let body = "";
    for await (const part of request) body += part;
    await sleep(telegram.delay);
    const { chat_id, text } = JSON.parse(body);
    if (request.url === "/botbot/sendMessage" && chat_id === "42" && telegram.status === 200) messages.push(text);
    response.writeHead(telegram.status).end("{}");
  });
  await new Promise((done) => server.listen(18081, "127.0.0.1", done));

  // What `cf dev` remembers from the last run.
  await rm(".cloudflare/state", { recursive: true, force: true });
  const args = ["cf", "dev", "--mode", "test", "--port", "18080", "--ip", "127.0.0.1"];
  worker = spawn("npx", args, { detached: true, stdio: ["ignore", "pipe", "pipe"] });
  for (const stream of [worker.stdout, worker.stderr]) stream.on("data", (data) => (log += data));
  for (let i = 0; ; i++) {
    if (await fetch(URL).then((r) => r.status === 401, () => false)) break;
    assert.ok(i < 400 && worker.exitCode === null, `the Worker did not start\n${log}`);
    await sleep(250);
  }
});

after(async () => {
  try {
    process.kill(-worker.pid);
  } catch {}
  server?.close();
});

test("refuses everything but reports with the right token", async () => {
  assert.equal((await post(mains, "wrong")).status, 401);
  assert.equal((await post("{")).status, 400);
  assert.equal((await post(mains, "report", URL.replace("report", ""))).status, 404);
  assert.equal((await read()).status, 404, "nothing to read yet");
  assert.deepEqual(messages, []);
});

test("tells the start, notices silence by itself, and tells the return", async () => {
  assert.equal((await post({ ...mains, guests: { running: 0, waiting: true } })).status, 204);
  assert.equal((await read("report")).status, 401);
  assert.equal((await post(mains, "read")).status, 401);
  const seen = await (await read()).json();
  assert.equal(seen.state, "running");
  assert.ok(seen.age <= 2);
  assert.deepEqual(seen.report.guests, { running: 0, waiting: true });
  assert.equal(seen.report.voltage, 220);
  await message("👀 Watching the server. On mains power: charge 100%, mains 220 V.");
  await message("❌ No answer from the server");
  assert.equal((await (await read()).json()).state, "silent");
  await sleep(4000);
  assert.deepEqual(messages, [], "silence is told once");
  await post(mains);
  await message("✅ The server is back");
});

test("tells a power cut and its end", async () => {
  await post(battery);
  await sleep(1200);
  await post(battery);
  await message("🔋 The server has run on battery");
  await post(mains);
  await message("🔌 Mains power is back");
});

test("keeps a message until Telegram accepts it", async () => {
  telegram.status = 500;
  await post({ ...mains, stopping: true });
  await sleep(1500);
  assert.deepEqual(messages, []);
  telegram.status = 200;
  await message("🛑 The server is shutting down");
  await sleep(1500);
  assert.deepEqual(messages, [], "sent once");
});

test("loses and repeats nothing when a report comes while a message is being sent", async () => {
  telegram.delay = 500;
  const first = post(mains);
  await sleep(150);
  await Promise.all([first, post({ ...mains, stopping: true })]);
  telegram.delay = 0;
  await message("✅");
  await message("🛑");
  await sleep(1500);
  assert.deepEqual(messages, []);
});
