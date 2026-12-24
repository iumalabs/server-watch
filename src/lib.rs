// SPDX-License-Identifier: AGPL-3.0-only

//! The home server reports here every minute. This Worker tells the owner in Telegram when the
//! server runs on battery, shuts down, stops reporting, and comes back.

use std::time::Duration;

use futures_util::future::{Either, select};
use futures_util::lock::Mutex;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use worker::*;

pub mod watch;

use watch::{Report, Rules};

const MAX_BODY: usize = 1000;
const MAX_STATUS: usize = 100;
/// The oldest messages are dropped if Telegram cannot be reached for long.
const MAX_WAITING: usize = 20;
const TELEGRAM_TIMEOUT: Duration = Duration::from_secs(10);

#[event(fetch)]
async fn fetch(mut request: Request, env: Env, _context: Context) -> Result<Response> {
    if request.path() != "/report" {
        return Response::error("Not found", 404);
    }
    // A reader must not be able to send reports, so it has its own token.
    let secret = match request.method() {
        Method::Post => "REPORT_TOKEN",
        Method::Get => "READ_TOKEN",
        _ => return Response::error("Use GET or POST", 405),
    };
    let given = request.headers().get("authorization")?.unwrap_or_default();
    if !allowed(&given, &env.secret(secret)?.to_string()) {
        return Response::error("Wrong token", 401);
    }
    let watch = env.durable_object("WATCH")?.get_by_name("server")?;
    if request.method() == Method::Get {
        return watch.fetch_with_str("https://watch/").await;
    }
    let body = request.text().await?;
    let Some(report) = parse(&body) else {
        return Response::error("Not a report", 400);
    };
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_body(Some(serde_json::to_string(&report)?.into()));
    watch
        .fetch_with_request(Request::new_with_init("https://watch/", &init)?)
        .await
}

/// The time does not depend on how much of the token is right.
fn allowed(given: &str, token: &str) -> bool {
    let expected = format!("Bearer {token}");
    !token.is_empty() && bool::from(given.as_bytes().ct_eq(expected.as_bytes()))
}

fn parse(body: &str) -> Option<Report> {
    if body.len() > MAX_BODY {
        return None;
    }
    let report: Report = serde_json::from_str(body).ok()?;
    (report.status.len() <= MAX_STATUS).then_some(report)
}

/// Everything that is stored, under one key.
#[derive(Serialize, Deserialize)]
struct Memory {
    state: watch::State,
    /// Messages that Telegram has not accepted yet, oldest first.
    waiting: Vec<String>,
}

#[durable_object]
pub struct Watch {
    context: State,
    env: Env,
    /// While a message is being sent, another report can come in. It has to wait for its turn.
    turn: Mutex<()>,
}

impl DurableObject for Watch {
    fn new(context: State, env: Env) -> Self {
        Self {
            context,
            env,
            turn: Mutex::new(()),
        }
    }

    async fn fetch(&self, mut request: Request) -> Result<Response> {
        if request.method() == Method::Get {
            return match self.load().await? {
                Some(memory) => Response::from_json(&memory.state.summary(now())),
                None => Response::error("No report yet", 404),
            };
        }
        let report: Report = request.json().await?;
        let _turn = self.turn.lock().await;
        let now = now();
        let memory = match self.load().await? {
            Some(mut memory) => {
                let messages = memory.state.on_report(report, now, self.rules());
                memory.waiting.extend(messages);
                memory
            }
            None => {
                let (state, waiting) = watch::State::first(report, now);
                Memory { state, waiting }
            }
        };
        self.save_and_send(memory).await?;
        Response::empty().map(|response| response.with_status(204))
    }

    async fn alarm(&self) -> Result<Response> {
        let _turn = self.turn.lock().await;
        if let Some(mut memory) = self.load().await? {
            let message = memory.state.on_silence(now(), self.rules());
            memory.waiting.extend(message);
            self.save_and_send(memory).await?;
        }
        Response::empty()
    }
}

impl Watch {
    async fn load(&self) -> Result<Option<Memory>> {
        self.context.storage().get("memory").await
    }

    async fn save_and_send(&self, mut memory: Memory) -> Result<()> {
        let extra = memory.waiting.len().saturating_sub(MAX_WAITING);
        memory.waiting.drain(..extra);
        // Saved before sending: a message may come twice, but it is never lost.
        self.save(&memory).await?;
        if memory.waiting.is_empty() {
            return Ok(());
        }
        while let Some(message) = memory.waiting.first() {
            if !self.send(message).await {
                break;
            }
            memory.waiting.remove(0);
        }
        self.save(&memory).await
    }

    /// Store everything and set the alarm for whatever comes first: silence or the next try.
    async fn save(&self, memory: &Memory) -> Result<()> {
        let storage = self.context.storage();
        storage.put("memory", memory).await?;
        let silence = memory.state.deadline(self.rules());
        let retry = (!memory.waiting.is_empty()).then(|| now() + self.seconds("RETRY_SECONDS", 60));
        match silence.into_iter().chain(retry).min() {
            Some(time) => {
                let wait = u64::try_from(time - now()).unwrap_or(0);
                storage.set_alarm(Duration::from_millis(wait)).await
            }
            None => storage.delete_alarm().await,
        }
    }

    /// Whether Telegram has accepted the message.
    async fn send(&self, text: &str) -> bool {
        let abort = AbortController::default();
        let signal = abort.signal();
        let answer = std::pin::pin!(self.post(text, &signal));
        let timeout = std::pin::pin!(Delay::from(TELEGRAM_TIMEOUT));
        match select(answer, timeout).await {
            Either::Left((Ok(200), _)) => true,
            Either::Left((Ok(status), _)) => {
                console_error!("Telegram refused the message: {status}");
                false
            }
            // The error can contain the address, and the address contains the token.
            Either::Left((Err(_), _)) => {
                console_error!("Telegram cannot be reached");
                false
            }
            Either::Right(_) => {
                abort.abort();
                console_error!("Telegram does not answer");
                false
            }
        }
    }

    async fn post(&self, text: &str, signal: &AbortSignal) -> Result<u16> {
        let token = self.env.secret("TELEGRAM_TOKEN")?.to_string();
        let chat = self.env.secret("TELEGRAM_CHAT_ID")?.to_string();
        let api = self.env.var("TELEGRAM_API")?.to_string();
        let headers = Headers::new();
        headers.set("content-type", "application/json")?;
        let body = serde_json::json!({ "chat_id": chat, "text": text }).to_string();
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(body.into()));
        let request = Request::new_with_init(&format!("{api}/bot{token}/sendMessage"), &init)?;
        let response = Fetch::Request(request).send_with_signal(signal).await?;
        Ok(response.status_code())
    }

    fn rules(&self) -> Rules {
        let usual = Rules::default();
        Rules {
            silence: self.seconds("SILENCE_SECONDS", usual.silence / 1000),
            battery_delay: self.seconds("BATTERY_SECONDS", usual.battery_delay / 1000),
        }
    }

    /// A setting in seconds, as milliseconds.
    fn seconds(&self, name: &str, usual: i64) -> i64 {
        let value = self.env.var(name).ok();
        value
            .and_then(|value| value.to_string().parse().ok())
            .unwrap_or(usual)
            * 1000
    }
}

fn now() -> i64 {
    Date::now().as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_token_is_allowed() {
        assert!(allowed("Bearer secret", "secret"));
        for given in [
            "",
            "secret",
            "Bearer ",
            "Bearer secre",
            "Bearer secret2",
            "bearer secret",
        ] {
            assert!(!allowed(given, "secret"), "{given}");
        }
        // A missing secret must not open the door.
        assert!(!allowed("Bearer ", ""));
    }

    #[test]
    fn only_reports_are_accepted() {
        let report =
            parse(r#"{"status":"OL","charge":80,"runtime":null,"guests":{"running":3}}"#).unwrap();
        assert!(report.guests.is_some_and(|g| g.running == 3 && !g.waiting));
        assert_eq!(
            (report.charge, report.voltage, report.stopping),
            (Some(80.0), None, false)
        );
        for body in [
            "",
            "{",
            "1",
            "[]",
            "{}",
            r#"{"status":1}"#,
            r#"{"status":"OL","charge":"80"}"#,
        ] {
            assert_eq!(parse(body), None, "{body}");
        }
        assert_eq!(
            parse(&format!(r#"{{"status":"{}"}}"#, "x".repeat(101))),
            None
        );
        assert_eq!(
            parse(&format!(
                r#"{{"status":"OL","more":"{}"}}"#,
                "x".repeat(1000)
            )),
            None
        );
    }
}
