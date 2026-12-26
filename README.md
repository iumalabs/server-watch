# server-watch

A Cloudflare Worker in Rust that tells you in Telegram when your home server runs on UPS battery, shuts down, stops answering, or is back. It runs at Cloudflare, so it still works while everything at home is off.

The server sends a small report every minute. A Durable Object keeps the last state and sets an alarm. If no report comes for 5 minutes, the alarm sends the message. No port at home has to be opened.

| Message | When |
| --- | --- |
| 👀 Watching the server | First report |
| 🔋 The server has run on battery | After 2 minutes on battery. Shorter power cuts are not worth a message |
| 🔌 Mains power is back | After the message above |
| 🛑 The server is shutting down | The server says so in its last report |
| ❌ No answer from the server | No report for 5 minutes |
| ✅ The server is back | First report after the two above |

From outside, a server that is off looks the same as a lost internet connection. The message says so, and says "probably off" only if the last report was on battery. If Telegram does not accept a message, it is sent again every minute.

## Report

`POST /report` with the header `Authorization: Bearer <REPORT_TOKEN>`:

```json
{ "status": "OB DISCHRG", "charge": 32, "runtime": 780, "voltage": 165, "stopping": false, "guests": { "running": 0, "waiting": true } }
```

| Field | Meaning |
| --- | --- |
| `status` | `ups.status` of [NUT](https://networkupstools.org): `OL` is mains, `OB` is battery. An empty text if the UPS says nothing |
| `charge` | Percent. Optional, like all fields below |
| `runtime` | Seconds that the battery would last |
| `voltage` | Voltage of the mains |
| `stopping` | `true` in the last report before the system goes down |
| `guests` | Virtual machines and containers: how many are `running`, and whether they are `waiting` for mains power and charge while the server is already on |

The answer is `204`. Send one report per minute.

## Read the state

`GET /report` with the header `Authorization: Bearer <READ_TOKEN>`. This token cannot send reports.

```json
{ "state": "running", "age": 21, "report": { "status": "OL", "charge": 80 } }
```

`state` is `running`, `stopped` (the server said that it goes down) or `silent` (no report for 5 minutes). `age` is the number of seconds since the last report, and `report` is that report. The answer is `404` before the first report.

## Deploy

You need a Cloudflare account, Node.js 22.18 or later, [Rust](https://rustup.rs), and the development package of OpenSSL (`libssl-dev`) to build `worker-build`.

```bash
rustup target add wasm32-unknown-unknown
cargo install worker-build --version 0.9.0 --locked
npm ci
npx cf auth login
```

1. In Telegram, create a bot with `@BotFather` and send it any message, because a bot cannot write first. Get your chat ID, for example from `@userinfobot`.
2. Make two different random tokens, for reports and for reading: `openssl rand -hex 32`.
3. Write the four secrets to a file on a memory disk, deploy, and remove the file:

   ```bash
   umask 077
   nano /dev/shm/server-watch.env
   npx cf deploy --secrets-file /dev/shm/server-watch.env
   rm /dev/shm/server-watch.env
   ```

   ```text
   REPORT_TOKEN=...
   READ_TOKEN=...
   TELEGRAM_TOKEN=...
   TELEGRAM_CHAT_ID=...
   ```

The secrets stay when a new version is deployed.

### Automatic deployment

Merging the release pull request deploys the new version. In the settings of the repository, create the environment `production` for the branch `main`, with the secrets `CLOUDFLARE_API_TOKEN` (permission to edit Workers) and `CLOUDFLARE_ACCOUNT_ID`. Both are secrets because the logs of a public repository are public.

### Own domain

The Worker answers at its `workers.dev` address. To use a domain of your own, add it to the Worker outside this repository: in the dashboard, or with Terraform as `cloudflare_workers_custom_domain`. A deployment keeps it.

When everything uses the new address, turn the `workers.dev` address off: set `WORKERS_DEV=false` for `cf deploy`, or as a variable of the environment `production` for the automatic deployment. It is read when the Worker is built.

## Develop

| Command | What it does |
| --- | --- |
| `cargo test` | Tests of the rules in `src/watch.rs`, without Cloudflare |
| `npm run e2e` | Runs the Worker with `cf dev` against a small Telegram server, with seconds instead of minutes. Deletes the local state of `cf dev` |
| `npx cf deploy --dry-run` | Build without a deployment |

`src/watch.rs` decides what is told and when. `src/lib.rs` connects it to HTTP, the Durable Object and Telegram. The configuration of the Worker is in `cloudflare.config.ts`.

## License

[AGPL-3.0](LICENSE)
