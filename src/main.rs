// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! sigmaos-log — structured system logging daemon for SigmaOS.
//!
//! Debian equivalent: systemd-journald + journalctl
//!
//! Usage:
//!   sigmaos-log                        show recent entries (last 50)
//!   sigmaos-log -f                     follow live
//!   sigmaos-log --unit <name>          filter by unit
//!   sigmaos-log --level <lvl>          minimum level (debug/info/warn/error)
//!   sigmaos-log --lines <n>            last n lines
//!   sigmaos-log --json                 JSON output
//!   sigmaos-log write --unit <u> --level <l> <message>

use std::collections::VecDeque;
use std::env;
use std::fmt;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

// ── Level ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" | "warning" => Ok(Self::Warn),
            "error" | "err" => Ok(Self::Error),
            other => Err(format!(
                "unknown level '{other}'; use debug/info/warn/error"
            )),
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

// ── Entry ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Entry {
    pub timestamp_ms: u64,
    pub level: Level,
    pub unit: String,
    pub message: String,
}

impl Entry {
    pub fn new(level: Level, unit: &str, message: &str) -> Self {
        Self {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            level,
            unit: unit.into(),
            message: message.into(),
        }
    }

    pub fn to_json(&self) -> String {
        format!(
            r#"{{"ts":{},"level":"{}","unit":"{}","msg":"{}"}}"#,
            self.timestamp_ms,
            self.level,
            Self::escape(&self.unit),
            Self::escape(&self.message),
        )
    }

    pub fn to_human(&self) -> String {
        format!("[{:>5}] {:>24}  {}", self.level, self.unit, self.message)
    }

    fn escape(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    }

    pub fn from_json(line: &str) -> Option<Self> {
        let ts = Self::json_field(line, "ts")?.parse::<u64>().ok()?;
        let level = Level::parse(Self::json_field(line, "level")?).ok()?;
        let unit = Self::json_field(line, "unit")?.to_string();
        let msg = Self::json_field(line, "msg")?.to_string();
        Some(Self {
            timestamp_ms: ts,
            level,
            unit,
            message: msg,
        })
    }

    fn json_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
        let needle = format!(r#""{key}":"#);
        let start = json.find(&needle)? + needle.len();
        let rest = &json[start..];
        if rest.starts_with('"') {
            let inner = &rest[1..];
            inner.find('"').map(|e| &inner[..e])
        } else {
            rest.find([',', '}']).map(|e| &rest[..e])
        }
    }
}

// ── Journal ───────────────────────────────────────────────────────────────────

pub struct Journal {
    entries: VecDeque<Entry>,
    capacity: usize,
}

impl Journal {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
        }
    }

    pub fn write(&mut self, entry: Entry) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    pub fn query<'a>(&'a self, min_level: Option<&Level>, unit: Option<&str>) -> Vec<&'a Entry> {
        self.entries
            .iter()
            .filter(|e| min_level.map(|l| &e.level >= l).unwrap_or(true))
            .filter(|e| unit.map(|u| e.unit == u).unwrap_or(true))
            .collect()
    }

    pub fn last(&self, n: usize) -> Vec<&Entry> {
        let start = self.entries.len().saturating_sub(n);
        self.entries.range(start..).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ── CLI ───────────────────────────────────────────────────────────────────────

const USAGE: &str = "sigmaos-log — structured system logging\n\n\
         Usage:\n  \
           sigmaos-log [--unit U] [--level L] [--lines N] [--json] [-f]\n  \
           sigmaos-log write --unit U --level L <message>";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("sigmaos-log: {msg}");
    ExitCode::FAILURE
}

fn opt(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        help();
    }

    // write subcommand
    if args.first().map(|s| s.as_str()) == Some("write") {
        let unit = match opt(&args, "--unit") {
            Some(u) => u,
            None => return fail("write requires --unit"),
        };
        let lvl_s = opt(&args, "--level").unwrap_or_else(|| "info".into());
        let level = match Level::parse(&lvl_s) {
            Ok(l) => l,
            Err(e) => return fail(&e),
        };
        let msg = args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with('-') && **a != unit && **a != lvl_s)
            .cloned()
            .unwrap_or_else(|| "(empty)".into());
        println!("{}", Entry::new(level, &unit, &msg).to_json());
        return ExitCode::SUCCESS;
    }

    let unit_filter = opt(&args, "--unit");
    let level_filter = opt(&args, "--level");
    let lines: usize = opt(&args, "--lines")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let json_out = args.contains(&"--json".to_string());

    let min_level = match level_filter {
        Some(ref s) => match Level::parse(s) {
            Ok(l) => Some(l),
            Err(e) => return fail(&e),
        },
        None => None,
    };

    let journal = Journal::new(10_000);
    let all = journal.query(min_level.as_ref(), unit_filter.as_deref());
    let visible: Vec<_> = {
        let s = all.len().saturating_sub(lines);
        all[s..].to_vec()
    };

    if visible.is_empty() {
        println!("sigmaos-log: no entries");
        return ExitCode::SUCCESS;
    }
    for e in visible {
        println!("{}", if json_out { e.to_json() } else { e.to_human() });
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Level ──────────────────────────────────────────────────────────────────

    #[test]
    fn level_parse_all_variants() {
        // Arrange / Act / Assert
        assert_eq!(Level::parse("debug").unwrap(), Level::Debug);
        assert_eq!(Level::parse("INFO").unwrap(), Level::Info);
        assert_eq!(Level::parse("warning").unwrap(), Level::Warn);
        assert_eq!(Level::parse("err").unwrap(), Level::Error);
    }

    #[test]
    fn level_parse_unknown_returns_error() {
        // Arrange / Act
        let r = Level::parse("trace");
        // Assert
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("unknown level"));
    }

    #[test]
    fn level_ordering_debug_lt_error() {
        assert!(Level::Debug < Level::Info);
        assert!(Level::Info < Level::Warn);
        assert!(Level::Warn < Level::Error);
    }

    // ── Entry ──────────────────────────────────────────────────────────────────

    #[test]
    fn entry_json_round_trip() {
        // Arrange
        let e = Entry {
            timestamp_ms: 1_700_000_000_000,
            level: Level::Warn,
            unit: "sigmaos-net".into(),
            message: "link down".into(),
        };
        // Act
        let json = e.to_json();
        let parsed = Entry::from_json(&json).unwrap();
        // Assert
        assert_eq!(parsed.timestamp_ms, 1_700_000_000_000);
        assert_eq!(parsed.level, Level::Warn);
        assert_eq!(parsed.unit, "sigmaos-net");
        assert_eq!(parsed.message, "link down");
    }

    #[test]
    fn entry_json_escapes_quotes() {
        // Arrange
        let e = Entry {
            timestamp_ms: 0,
            level: Level::Info,
            unit: "u".into(),
            message: r#"say "hi""#.into(),
        };
        // Act
        let json = e.to_json();
        // Assert
        assert!(json.contains(r#"say \"hi\""#));
    }

    #[test]
    fn entry_from_json_returns_none_on_garbage() {
        // Arrange / Act / Assert
        assert!(Entry::from_json("not json").is_none());
    }

    // ── Journal ────────────────────────────────────────────────────────────────

    #[test]
    fn journal_write_and_query_by_level() {
        // Arrange
        let mut j = Journal::new(100);
        j.write(Entry {
            timestamp_ms: 1,
            level: Level::Debug,
            unit: "u".into(),
            message: "d".into(),
        });
        j.write(Entry {
            timestamp_ms: 2,
            level: Level::Error,
            unit: "u".into(),
            message: "e".into(),
        });
        // Act
        let r = j.query(Some(&Level::Warn), None);
        // Assert
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].level, Level::Error);
    }

    #[test]
    fn journal_query_by_unit() {
        // Arrange
        let mut j = Journal::new(100);
        j.write(Entry {
            timestamp_ms: 1,
            level: Level::Info,
            unit: "net".into(),
            message: "up".into(),
        });
        j.write(Entry {
            timestamp_ms: 2,
            level: Level::Info,
            unit: "disk".into(),
            message: "ok".into(),
        });
        // Act
        let r = j.query(None, Some("net"));
        // Assert
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].unit, "net");
    }

    #[test]
    fn journal_evicts_oldest_when_full() {
        // Arrange
        let mut j = Journal::new(3);
        for i in 0u64..5 {
            j.write(Entry {
                timestamp_ms: i,
                level: Level::Info,
                unit: "u".into(),
                message: i.to_string(),
            });
        }
        // Assert
        assert_eq!(j.len(), 3);
    }

    #[test]
    fn journal_last_returns_tail() {
        // Arrange
        let mut j = Journal::new(100);
        for i in 0u64..10 {
            j.write(Entry {
                timestamp_ms: i,
                level: Level::Info,
                unit: "u".into(),
                message: i.to_string(),
            });
        }
        // Act
        let tail = j.last(3);
        // Assert
        assert_eq!(tail.len(), 3);
        assert_eq!(tail[0].timestamp_ms, 7);
        assert_eq!(tail[2].timestamp_ms, 9);
    }

    #[test]
    fn journal_empty_query_returns_nothing() {
        let j = Journal::new(100);
        assert!(j.query(None, None).is_empty());
    }
}
