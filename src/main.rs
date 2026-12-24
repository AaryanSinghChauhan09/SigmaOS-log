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
        if let Some(inner) = rest.strip_prefix('"') {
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

    /// Load entries from a JSONL journal file (one `Entry::to_json` per
    /// line). Missing file yields an empty journal; malformed lines are
    /// skipped. Oldest entries beyond `capacity` are dropped.
    pub fn load_jsonl(path: &std::path::Path, capacity: usize) -> std::io::Result<Self> {
        let mut j = Self::new(capacity);
        let Ok(text) = std::fs::read_to_string(path) else {
            return Ok(j);
        };
        for line in text.lines() {
            if let Some(e) = Entry::from_json(line) {
                j.write(e);
            }
        }
        Ok(j)
    }

    /// Append one entry as a JSON line to `path`, creating parents.
    pub fn append_jsonl(path: &std::path::Path, entry: &Entry) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(f, "{}", entry.to_json())
    }
}

// ── CLI ───────────────────────────────────────────────────────────────────────

const DEFAULT_JOURNAL: &str = "/var/log/sigmaos/journal.jsonl";

const USAGE: &str = "sigmaos-log — structured system logging\n\n\
         Usage:\n  \
           sigmaos-log [--unit U] [--level L] [--lines N] [--json] [-f]\n  \
           sigmaos-log [--journal-file PATH] ...\n  \
           sigmaos-log write --unit U --level L [--journal-file PATH] <message>";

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

    let journal_path = opt(&args, "--journal-file").unwrap_or_else(|| DEFAULT_JOURNAL.into());

    // write subcommand
    if args.first().map(|s| s.as_str()) == Some("write") {
        let unit = match opt(&args, "--unit") {
            Some(u) => u,
            None => usage(),
        };
        let lvl_s = opt(&args, "--level").unwrap_or_else(|| "info".into());
        let level = match Level::parse(&lvl_s) {
            Ok(l) => l,
            Err(e) => return fail(&e),
        };
        // Positional args = non-flag tokens that aren't flag values.
        let value_flags = ["--unit", "--level", "--journal-file"];
        let mut pos: Vec<&str> = Vec::new();
        let mut i = 1;
        while i < args.len() {
            if value_flags.contains(&args[i].as_str()) {
                i += 2;
            } else if args[i].starts_with('-') {
                i += 1;
            } else {
                pos.push(args[i].as_str());
                i += 1;
            }
        }
        let msg = if pos.is_empty() {
            "(empty)".to_string()
        } else {
            pos.join(" ")
        };
        let entry = Entry::new(level, &unit, &msg);
        if let Err(e) = Journal::append_jsonl(std::path::Path::new(&journal_path), &entry) {
            return fail(&format!("cannot append to '{journal_path}': {e}"));
        }
        println!("{}", entry.to_json());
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

    let journal = match Journal::load_jsonl(std::path::Path::new(&journal_path), 10_000) {
        Ok(j) => j,
        Err(e) => return fail(&format!("cannot read '{journal_path}': {e}")),
    };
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

    // ── JSONL persistence ──────────────────────────────────────────────────────

    #[test]
    fn jsonl_round_trip_aaa() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("sigmaos-log-test-{}", std::process::id()));
        let path = dir.join("journal.jsonl");
        let e1 = Entry {
            timestamp_ms: 11,
            level: Level::Info,
            unit: "net".into(),
            message: "link up".into(),
        };
        let e2 = Entry {
            timestamp_ms: 22,
            level: Level::Error,
            unit: "disk".into(),
            message: "io fail".into(),
        };

        // Act
        Journal::append_jsonl(&path, &e1).unwrap();
        Journal::append_jsonl(&path, &e2).unwrap();
        std::fs::write(path.with_file_name("bad.jsonl"), "garbage\n{\"ts\":1\n").unwrap();
        let j = Journal::load_jsonl(&path, 100).unwrap();
        let bad = Journal::load_jsonl(&path.with_file_name("bad.jsonl"), 100).unwrap();

        // Assert
        assert_eq!(j.len(), 2);
        assert_eq!(j.last(1)[0].message, "io fail");
        assert!(bad.is_empty()); // malformed lines skipped
        let missing = Journal::load_jsonl(&dir.join("nope.jsonl"), 10).unwrap();
        assert!(missing.is_empty());

        // Cleanup
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jsonl_capacity_evicts_oldest_aaa() {
        // Arrange
        let path = std::env::temp_dir().join(format!("sigmaos-log-cap-{}", std::process::id()));
        for i in 0..5u64 {
            Journal::append_jsonl(
                &path,
                &Entry {
                    timestamp_ms: i,
                    level: Level::Info,
                    unit: "u".into(),
                    message: i.to_string(),
                },
            )
            .unwrap();
        }

        // Act
        let j = Journal::load_jsonl(&path, 3).unwrap();

        // Assert
        assert_eq!(j.len(), 3);
        assert_eq!(j.last(1)[0].timestamp_ms, 4);

        // Cleanup
        let _ = std::fs::remove_file(&path);
    }
}
