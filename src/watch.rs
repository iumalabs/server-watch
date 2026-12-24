// SPDX-License-Identifier: AGPL-3.0-only

//! What is told about the server and when. No network and no storage here.
//!
//! All times are milliseconds since 1970.

use serde::{Deserialize, Serialize};

const MINUTE: i64 = 60_000;

#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Without a report for this long, the server counts as gone.
    pub silence: i64,
    /// Shorter times on battery are not worth a message.
    pub battery_delay: i64,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            silence: 5 * MINUTE,
            battery_delay: 2 * MINUTE,
        }
    }
}

/// What the server sends every minute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// `ups.status` of NUT, for example "OL CHRG" or "OB DISCHRG". Empty if the UPS says nothing.
    pub status: String,
    /// Percent.
    #[serde(default)]
    pub charge: Option<f64>,
    /// Seconds that the battery would last.
    #[serde(default)]
    pub runtime: Option<f64>,
    /// Voltage of the mains.
    #[serde(default)]
    pub voltage: Option<f64>,
    /// The last report before the system goes down.
    #[serde(default)]
    pub stopping: bool,
    /// Virtual machines and containers.
    #[serde(default)]
    pub guests: Option<Guests>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guests {
    pub running: u32,
    /// The server is on, but does not start them until the UPS has mains power and enough charge.
    #[serde(default)]
    pub waiting: bool,
}

/// The answer to a reader, for example a panel applet.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub state: Condition,
    /// Seconds since the last report. Not a time, because the clock of the reader can be wrong.
    pub age: i64,
    pub report: Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Running,
    /// The server said that it goes down.
    Stopped,
    /// Off, or without internet.
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Mains,
    Battery,
    /// The UPS does not say it.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct OnBattery {
    since: i64,
    told: bool,
}

/// What is remembered between two reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    report: Report,
    reported_at: i64,
    battery: Option<OnBattery>,
    /// Set while the server is known to be off or silent.
    down_since: Option<i64>,
}

impl Report {
    fn source(&self) -> Source {
        let has = |flag| self.status.split_whitespace().any(|f| f == flag);
        if has("OB") {
            Source::Battery
        } else if has("OL") {
            Source::Mains
        } else {
            Source::Unknown
        }
    }

    /// "On battery: charge 32%, about 13 min left, mains 165 V."
    fn power(&self) -> String {
        let source = self.source();
        let mut details = Vec::new();
        if let Some(charge) = self.charge {
            details.push(format!("charge {charge:.0}%"));
        }
        if let (Source::Battery, Some(seconds)) = (source, self.runtime) {
            let left = duration((seconds * 1000.0) as i64);
            details.push(format!("about {left} left"));
        }
        if let Some(voltage) = self.voltage {
            details.push(format!("mains {voltage:.0} V"));
        }
        let source = match source {
            Source::Mains => "On mains power",
            Source::Battery => "On battery",
            Source::Unknown => "No data from the UPS",
        };
        if details.is_empty() {
            format!("{source}.")
        } else {
            format!("{source}: {}.", details.join(", "))
        }
    }
}

impl State {
    /// The first report ever.
    pub fn first(report: Report, now: i64) -> (Self, Vec<String>) {
        let message = format!("👀 Watching the server. {}", report.power());
        let state = Self {
            battery: (report.source() == Source::Battery).then_some(OnBattery {
                since: now,
                told: true,
            }),
            down_since: report.stopping.then_some(now),
            reported_at: now,
            report,
        };
        (state, vec![message])
    }

    pub fn on_report(&mut self, report: Report, now: i64, rules: Rules) -> Vec<String> {
        let mut messages = Vec::new();
        self.report = report;
        self.reported_at = now;
        let source = self.report.source();
        let power = self.report.power();

        if self.report.stopping {
            if self.down_since.is_none() {
                self.down_since = Some(now);
                messages.push(format!("🛑 The server is shutting down. {power}"));
            }
            return messages;
        }

        if let Some(since) = self.down_since.take() {
            let away = duration(now - since);
            let guests = match self.report.guests {
                Some(Guests { waiting: true, .. }) => {
                    " VMs and containers wait for mains power and charge."
                }
                _ => "",
            };
            messages.push(format!(
                "✅ The server is back after {away}. {power}{guests}"
            ));
            // The time on battery before the outage says nothing about now.
            self.battery = (source == Source::Battery).then_some(OnBattery {
                since: now,
                told: true,
            });
            return messages;
        }

        match source {
            Source::Battery => {
                let battery = self.battery.get_or_insert(OnBattery {
                    since: now,
                    told: false,
                });
                if !battery.told && now - battery.since >= rules.battery_delay {
                    battery.told = true;
                    let time = duration(now - battery.since);
                    messages.push(format!(
                        "🔋 The server has run on battery for {time}. {power}"
                    ));
                }
            }
            Source::Mains => {
                if let Some(OnBattery { since, told: true }) = self.battery.take() {
                    let time = duration(now - since);
                    messages.push(format!("🔌 Mains power is back after {time}. {power}"));
                }
            }
            // Keep what is known.
            Source::Unknown => {}
        }
        messages
    }

    /// Called when a report is late.
    pub fn on_silence(&mut self, now: i64, rules: Rules) -> Option<String> {
        if self.deadline(rules).is_none_or(|deadline| now < deadline) {
            return None;
        }
        self.down_since = Some(self.reported_at);
        let time = duration(now - self.reported_at);
        let cause = match self.report.source() {
            Source::Battery => "It was on battery, so it is probably off.",
            _ => "It is off, or the internet connection at home is down.",
        };
        let power = self.report.power();
        Some(format!(
            "❌ No answer from the server for {time}. {cause} Last report: {power}"
        ))
    }

    pub fn summary(&self, now: i64) -> Summary {
        Summary {
            state: match self.down_since {
                None => Condition::Running,
                Some(_) if self.report.stopping => Condition::Stopped,
                Some(_) => Condition::Silent,
            },
            age: (now - self.reported_at).max(0) / 1000,
            report: self.report.clone(),
        }
    }

    /// When to look for silence. `None` if it is already known that the server is down.
    pub fn deadline(&self, rules: Rules) -> Option<i64> {
        self.down_since
            .is_none()
            .then_some(self.reported_at + rules.silence)
    }
}

fn duration(ms: i64) -> String {
    let minutes = ms.max(0) / MINUTE;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mains() -> Report {
        Report {
            status: "OL CHRG".into(),
            charge: Some(80.0),
            runtime: Some(3000.0),
            voltage: Some(185.0),
            stopping: false,
            guests: None,
        }
    }

    fn battery() -> Report {
        Report {
            status: "OB DISCHRG".into(),
            charge: Some(32.0),
            runtime: Some(780.0),
            voltage: Some(165.0),
            stopping: false,
            guests: None,
        }
    }

    fn stopping(report: Report) -> Report {
        Report {
            stopping: true,
            ..report
        }
    }

    /// One report per minute. Returns the state and the messages with their minute.
    fn play(reports: impl IntoIterator<Item = Report>) -> (State, Vec<String>) {
        let mut reports = reports.into_iter();
        let (mut state, first) = State::first(reports.next().unwrap(), 0);
        let mut messages: Vec<_> = first.iter().map(|m| format!("0: {m}")).collect();
        for (report, minute) in reports.zip(1..) {
            for message in state.on_report(report, minute * MINUTE, Rules::default()) {
                messages.push(format!("{minute}: {message}"));
            }
        }
        (state, messages)
    }

    #[test]
    fn the_start_is_told_once() {
        assert_eq!(
            play([mains(), mains(), mains()]).1,
            ["0: 👀 Watching the server. On mains power: charge 80%, mains 185 V."]
        );
    }

    #[test]
    fn a_short_power_cut_is_not_told() {
        assert_eq!(play([mains(), battery(), battery(), mains()]).1.len(), 1);
    }

    #[test]
    fn a_longer_power_cut_and_its_end_are_told_once() {
        let mut reports = vec![mains()];
        reports.extend(std::iter::repeat_n(battery(), 4));
        reports.extend([mains(), mains()]);
        assert_eq!(
            play(reports).1[1..],
            [
                "3: 🔋 The server has run on battery for 2 min. On battery: charge 32%, about 13 min left, mains 165 V.",
                "5: 🔌 Mains power is back after 4 min. On mains power: charge 80%, mains 185 V.",
            ]
        );
    }

    #[test]
    fn missing_ups_data_is_not_mains_power() {
        let unknown = Report {
            status: String::new(),
            charge: None,
            runtime: None,
            voltage: None,
            stopping: false,
            guests: None,
        };
        let (_, messages) = play([
            mains(),
            battery(),
            battery(),
            battery(),
            unknown,
            battery(),
            mains(),
        ]);
        assert_eq!(messages.len(), 3);
        assert!(messages[1].starts_with("3: 🔋"));
        assert!(messages[2].starts_with("6: 🔌 Mains power is back after 5 min"));
    }

    #[test]
    fn a_shutdown_and_the_return_are_told_but_no_silence() {
        let (mut state, messages) =
            play([mains(), battery(), stopping(battery()), stopping(battery())]);
        assert_eq!(
            messages[1..],
            [
                "2: 🛑 The server is shutting down. On battery: charge 32%, about 13 min left, mains 165 V."
            ]
        );
        let rules = Rules::default();
        assert_eq!(state.deadline(rules), None);
        assert_eq!(state.on_silence(90 * MINUTE, rules), None);
        assert_eq!(
            state.on_report(mains(), 122 * MINUTE, rules),
            ["✅ The server is back after 2 h 0 min. On mains power: charge 80%, mains 185 V."]
        );
        assert!(state.on_report(mains(), 123 * MINUTE, rules).is_empty());
    }

    #[test]
    fn a_return_on_battery_is_one_message_and_the_end_of_battery_another() {
        let (mut state, _) = play([mains(), stopping(battery())]);
        let rules = Rules::default();
        let back = state.on_report(battery(), 10 * MINUTE, rules);
        assert!(back[0].contains("is back after 9 min. On battery"));
        assert!(state.on_report(battery(), 20 * MINUTE, rules).is_empty());
        assert!(state.on_report(mains(), 21 * MINUTE, rules)[0].contains("back after 11 min"));
    }

    #[test]
    fn silence_is_told_once_with_the_likely_cause() {
        let rules = Rules::default();
        let (mut state, _) = play([mains()]);
        assert_eq!(state.deadline(rules), Some(5 * MINUTE));
        assert_eq!(state.on_silence(5 * MINUTE - 1, rules), None);
        assert_eq!(
            state.on_silence(5 * MINUTE, rules).unwrap(),
            "❌ No answer from the server for 5 min. It is off, or the internet connection at home is down. \
             Last report: On mains power: charge 80%, mains 185 V."
        );
        assert_eq!(state.on_silence(10 * MINUTE, rules), None);
        assert!(state.on_report(mains(), 30 * MINUTE, rules)[0].contains("back after 30 min"));

        let (mut state, _) = play([mains(), battery()]);
        let message = state.on_silence(10 * MINUTE, rules).unwrap();
        assert!(message.contains("probably off"));
    }

    #[test]
    fn a_return_says_that_the_guests_wait() {
        let (mut state, _) = play([mains(), stopping(battery())]);
        let report = Report {
            guests: Some(Guests {
                running: 0,
                waiting: true,
            }),
            ..battery()
        };
        let back = state.on_report(report, 10 * MINUTE, Rules::default());
        assert!(
            back[0].ends_with("mains 165 V. VMs and containers wait for mains power and charge.")
        );
    }

    #[test]
    fn a_reader_can_tell_running_stopped_and_silent() {
        let rules = Rules::default();
        let (mut state, _) = play([mains(), mains()]);
        let summary = state.summary(MINUTE + 30_000);
        assert_eq!((summary.state, summary.age), (Condition::Running, 30));
        state.on_silence(6 * MINUTE, rules);
        assert_eq!(state.summary(7 * MINUTE).state, Condition::Silent);
        state.on_report(mains(), 8 * MINUTE, rules);
        assert_eq!(state.summary(8 * MINUTE).state, Condition::Running);
        state.on_report(stopping(mains()), 9 * MINUTE, rules);
        assert_eq!(state.summary(99 * MINUTE).state, Condition::Stopped);
    }

    #[test]
    fn durations() {
        for (ms, text) in [
            (-5, "less than a minute"),
            (59_999, "less than a minute"),
            (MINUTE, "1 min"),
            (61 * MINUTE, "1 h 1 min"),
            (1500 * MINUTE, "1 d 1 h"),
        ] {
            assert_eq!(duration(ms), text);
        }
    }
}
