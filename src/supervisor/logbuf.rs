//! The supervisor's buffer of the application's log entries (doc/phase5.md §6.4, §7.2, §7.3).
//!
//! The adapter thread pushes one `Log.entryAdded` at a time; CLI handler threads read through
//! [`LogBuffer::query`] and [`LogBuffer::entries_after`]. The buffer is a plain value kept in
//! `Inner` (see `state.rs`), so every method here is cheap and does no I/O and no regex work.
use serde_json::{Value, json};
use std::collections::VecDeque;

/// The buffer keeps at most this many entries ...
pub const MAX_ENTRIES: usize = 10_000;
/// ... and at most this many bytes of message text; the oldest entries go first.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The four log levels, ordered `debug < info < warn < error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "debug" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// One stored entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub seq: u64,
    pub frame: u64,
    pub time_ms: u64,
    pub level: Level,
    pub message: String,
    /// Entries the adapter dropped just before this one (when it said so).
    pub dropped: Option<u64>,
}

impl Entry {
    /// The JSON shape of `inspect log` and `wait log`: `seq, frame, time_ms, level, message`
    /// and `dropped` when present.
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "seq": self.seq,
            "frame": self.frame,
            "time_ms": self.time_ms,
            "level": self.level.as_str(),
            "message": self.message,
        });
        if let (Some(d), Some(o)) = (self.dropped, v.as_object_mut()) {
            o.insert("dropped".into(), json!(d));
        }
        v
    }
}

/// The validated `params` of a `Log.entryAdded` notification.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub frame: u64,
    pub level: Level,
    pub message: String,
    pub dropped: Option<u64>,
}

/// Validate the `params` of a `Log.entryAdded` (doc/phase5.md §6.4): an object with an integer
/// `frame` >= 0, a `level` of the four, a string `message` and, if present, an integer
/// `dropped` >= 1. The error says what is wrong.
pub fn parse_incoming(params: Option<&Value>) -> Result<Incoming, String> {
    let Some(obj) = params.and_then(Value::as_object) else {
        return Err("params is not an object".into());
    };
    let frame = obj
        .get("frame")
        .and_then(Value::as_u64)
        .ok_or("frame is not an integer >= 0")?;
    let level = obj
        .get("level")
        .and_then(Value::as_str)
        .and_then(Level::parse)
        .ok_or("level is not one of debug, info, warn, error")?;
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .ok_or("message is not a string")?
        .to_string();
    let dropped = match obj.get("dropped") {
        None => None,
        Some(v) => match v.as_u64() {
            Some(d) if d >= 1 => Some(d),
            _ => return Err("dropped is not an integer >= 1".into()),
        },
    };
    Ok(Incoming {
        frame,
        level,
        message,
        dropped,
    })
}

/// The log subscription of the current adapter connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Subscription {
    /// No connection, or the adapter does not list `Log.subscribe`.
    None,
    /// `Log.subscribe` was sent; the response is pending.
    Requested,
    Active,
    /// The adapter answered with this JSON-RPC error object.
    Failed(Value),
}

/// The result of [`LogBuffer::query`].
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub entries: Vec<Entry>,
    pub last_seq: u64,
    pub missed: u64,
    pub truncated: bool,
}

#[derive(Debug)]
pub struct LogBuffer {
    entries: VecDeque<Entry>,
    bytes: usize,
    next_seq: u64,
    /// A subscription was sent at some point in this session.
    activated: bool,
    subscription: Subscription,
}

impl Default for LogBuffer {
    fn default() -> Self {
        LogBuffer {
            entries: VecDeque::new(),
            bytes: 0,
            next_seq: 1,
            activated: false,
            subscription: Subscription::None,
        }
    }
}

impl LogBuffer {
    /// Store an entry: assign the next `seq`, then evict from the front until both limits hold
    /// (an entry that alone exceeds the byte limit is evicted at once). O(1) amortized.
    pub fn push(&mut self, incoming: Incoming, time_ms: u64) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.bytes += incoming.message.len();
        self.entries.push_back(Entry {
            seq,
            frame: incoming.frame,
            time_ms,
            level: incoming.level,
            message: incoming.message,
            dropped: incoming.dropped,
        });
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= old.message.len();
        }
    }

    /// The `seq` of the newest entry ever stored (0 when there was none).
    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }

    /// Number of entries after `since` that were evicted: the `seq`s in `(since, first retained)`.
    pub fn missed(&self, since: u64) -> u64 {
        let first = self.entries.front().map_or(self.next_seq, |e| e.seq);
        first.saturating_sub(since.saturating_add(1))
    }

    /// Entries with `seq > since` and `level >= min_level`, the last `tail` of them in ascending
    /// order; `truncated` when more matched.
    pub fn query(&self, since: u64, min_level: Level, tail: usize) -> Query {
        let mut newest_first: Vec<Entry> = self
            .entries
            .iter()
            .rev()
            .take_while(|e| e.seq > since)
            .filter(|e| e.level >= min_level)
            .take(tail.saturating_add(1))
            .cloned()
            .collect();
        let truncated = newest_first.len() > tail;
        newest_first.truncate(tail);
        newest_first.reverse();
        Query {
            entries: newest_first,
            last_seq: self.last_seq(),
            missed: self.missed(since),
            truncated,
        }
    }

    /// Copies of the entries with `seq > since` and `level >= min_level`, oldest first. The
    /// caller matches them with its own tools after it released the lock.
    pub fn entries_after(&self, since: u64, min_level: Level) -> Vec<Entry> {
        let start = self.entries.partition_point(|e| e.seq <= since);
        self.entries
            .iter()
            .skip(start)
            .filter(|e| e.level >= min_level)
            .cloned()
            .collect()
    }

    pub fn activated(&self) -> bool {
        self.activated
    }

    pub fn subscription(&self) -> &Subscription {
        &self.subscription
    }

    /// `Log.subscribe` was queued on a new connection.
    pub fn set_requested(&mut self) {
        self.activated = true;
        self.subscription = Subscription::Requested;
    }

    pub fn set_active(&mut self) {
        self.subscription = Subscription::Active;
    }

    pub fn set_failed(&mut self, error: Value) {
        self.subscription = Subscription::Failed(error);
    }

    /// The connection ended: the entries stay, the subscription does not.
    pub fn reset_subscription(&mut self) {
        self.subscription = Subscription::None;
    }
}

/// The oldest entry of `entries` (ascending, as [`LogBuffer::entries_after`] returns them) whose
/// message `matches`.
pub fn find_match(entries: &[Entry], matches: impl Fn(&str) -> bool) -> Option<&Entry> {
    entries.iter().find(|e| matches(&e.message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inc(level: Level, message: &str) -> Incoming {
        Incoming {
            frame: 1,
            level,
            message: message.into(),
            dropped: None,
        }
    }

    fn filled(n: u64) -> LogBuffer {
        let mut b = LogBuffer::default();
        for i in 1..=n {
            b.push(inc(Level::Info, &format!("m{i}")), 100 + i);
        }
        b
    }

    fn seqs(q: &Query) -> Vec<u64> {
        q.entries.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn levels_are_ordered_and_parsed() {
        assert!(
            Level::Debug < Level::Info && Level::Info < Level::Warn && Level::Warn < Level::Error
        );
        for l in [Level::Debug, Level::Info, Level::Warn, Level::Error] {
            assert_eq!(Level::parse(l.as_str()), Some(l));
        }
        assert_eq!(Level::parse("INFO"), None);
        assert_eq!(Level::parse("trace"), None);
    }

    #[test]
    fn seq_starts_at_one_and_continues() {
        let mut b = LogBuffer::default();
        assert_eq!(b.last_seq(), 0);
        b.push(inc(Level::Info, "a"), 5);
        b.push(inc(Level::Info, "b"), 6);
        let q = b.query(0, Level::Debug, 50);
        assert_eq!(seqs(&q), [1, 2]);
        assert_eq!(q.entries[1].time_ms, 6);
        assert_eq!(q.last_seq, 2);
        // The subscription state does not touch the numbering.
        b.set_requested();
        b.reset_subscription();
        b.push(inc(Level::Info, "c"), 7);
        assert_eq!(b.last_seq(), 3);
    }

    #[test]
    fn eviction_by_count_drops_the_oldest() {
        let b = filled(MAX_ENTRIES as u64 + 5);
        assert_eq!(b.entries.len(), MAX_ENTRIES);
        let q = b.query(0, Level::Debug, MAX_ENTRIES);
        assert_eq!(q.entries[0].seq, 6);
        assert_eq!(q.last_seq, MAX_ENTRIES as u64 + 5);
        assert_eq!(q.missed, 5);
        assert!(!q.truncated);
    }

    #[test]
    fn eviction_by_bytes_drops_the_oldest() {
        let mut b = LogBuffer::default();
        let chunk = "x".repeat(MAX_BYTES / 4);
        for _ in 0..5 {
            b.push(inc(Level::Info, &chunk), 1);
        }
        assert_eq!(b.entries.len(), 4);
        assert_eq!(b.bytes, MAX_BYTES);
        b.push(inc(Level::Info, "y"), 1);
        // The byte limit now evicts the oldest chunk again.
        assert_eq!(b.entries.front().map(|e| e.seq), Some(3));
        assert!(b.bytes <= MAX_BYTES);
    }

    #[test]
    fn an_entry_larger_than_the_byte_limit_is_evicted_but_counted() {
        let mut b = filled(2);
        b.push(inc(Level::Info, &"z".repeat(MAX_BYTES + 1)), 1);
        assert!(b.entries.is_empty());
        assert_eq!(b.bytes, 0);
        let q = b.query(0, Level::Debug, 50);
        assert!(q.entries.is_empty());
        assert_eq!((q.last_seq, q.missed), (3, 3));
        assert_eq!(b.query(3, Level::Debug, 50).missed, 0);
    }

    #[test]
    fn missed_counts_only_what_was_evicted_after_since() {
        let b = filled(MAX_ENTRIES as u64 + 10);
        assert_eq!(b.missed(0), 10);
        assert_eq!(b.missed(4), 6);
        assert_eq!(b.missed(10), 0);
        assert_eq!(b.missed(11), 0);
        assert_eq!(b.missed(u64::MAX), 0);
        assert_eq!(filled(3).missed(0), 0);
    }

    #[test]
    fn tail_keeps_the_newest_in_ascending_order() {
        let b = filled(10);
        let q = b.query(0, Level::Debug, 3);
        assert_eq!(seqs(&q), [8, 9, 10]);
        assert!(q.truncated);
        let q = b.query(0, Level::Debug, 10);
        assert_eq!(q.entries.len(), 10);
        assert!(!q.truncated);
        let q = b.query(7, Level::Debug, 3);
        assert_eq!(seqs(&q), [8, 9, 10]);
        assert!(!q.truncated);
        let q = b.query(7, Level::Debug, 2);
        assert_eq!(seqs(&q), [9, 10]);
        assert!(q.truncated);
        let q = b.query(10, Level::Debug, 5);
        assert!(q.entries.is_empty() && !q.truncated);
        assert_eq!(q.last_seq, 10);
    }

    #[test]
    fn the_level_filter_applies_before_the_tail() {
        let mut b = LogBuffer::default();
        for (l, m) in [
            (Level::Error, "e1"),
            (Level::Debug, "d1"),
            (Level::Warn, "w1"),
            (Level::Info, "i1"),
            (Level::Warn, "w2"),
            (Level::Debug, "d2"),
        ] {
            b.push(inc(l, m), 1);
        }
        let q = b.query(0, Level::Warn, 50);
        let m: Vec<&str> = q.entries.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(m, ["e1", "w1", "w2"]);
        let q = b.query(0, Level::Warn, 2);
        let m: Vec<&str> = q.entries.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(m, ["w1", "w2"]);
        assert!(q.truncated);
        assert_eq!(b.query(0, Level::Error, 50).entries.len(), 1);
    }

    #[test]
    fn entries_after_and_find_return_the_oldest_match() {
        let b = filled(6);
        let after = b.entries_after(2, Level::Debug);
        assert_eq!(
            after.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [3, 4, 5, 6]
        );
        assert_eq!(
            find_match(&after, |m| m.ends_with('5')).map(|e| e.seq),
            Some(5)
        );
        assert_eq!(
            find_match(&after, |m| m.starts_with('m')).map(|e| e.seq),
            Some(3)
        );
        assert!(find_match(&after, |m| m == "m2").is_none());
        assert!(b.entries_after(6, Level::Debug).is_empty());
        assert!(b.entries_after(0, Level::Error).is_empty());
    }

    #[test]
    fn the_subscription_state_survives_only_as_activated() {
        let mut b = LogBuffer::default();
        assert!(!b.activated());
        assert_eq!(b.subscription(), &Subscription::None);
        b.set_requested();
        assert!(b.activated());
        assert_eq!(b.subscription(), &Subscription::Requested);
        b.set_active();
        assert_eq!(b.subscription(), &Subscription::Active);
        b.set_failed(json!({"code": -32601}));
        assert_eq!(
            b.subscription(),
            &Subscription::Failed(json!({"code": -32601}))
        );
        b.reset_subscription();
        assert_eq!(b.subscription(), &Subscription::None);
        assert!(b.activated());
    }

    #[test]
    fn incoming_params_are_validated() {
        let ok = json!({"frame": 3, "level": "warn", "message": "hi", "dropped": 2});
        assert_eq!(
            parse_incoming(Some(&ok)),
            Ok(Incoming {
                frame: 3,
                level: Level::Warn,
                message: "hi".into(),
                dropped: Some(2)
            })
        );
        let minimal = json!({"frame": 0, "level": "debug", "message": ""});
        assert!(parse_incoming(Some(&minimal)).is_ok());
        for bad in [
            json!(null),
            json!([]),
            json!({"level": "info", "message": "m"}),
            json!({"frame": -1, "level": "info", "message": "m"}),
            json!({"frame": 1.5, "level": "info", "message": "m"}),
            json!({"frame": "1", "level": "info", "message": "m"}),
            json!({"frame": 1, "level": "trace", "message": "m"}),
            json!({"frame": 1, "level": 3, "message": "m"}),
            json!({"frame": 1, "level": "info"}),
            json!({"frame": 1, "level": "info", "message": 5}),
            json!({"frame": 1, "level": "info", "message": "m", "dropped": 0}),
            json!({"frame": 1, "level": "info", "message": "m", "dropped": "1"}),
            json!({"frame": 1, "level": "info", "message": "m", "dropped": null}),
        ] {
            assert!(parse_incoming(Some(&bad)).is_err(), "{bad}");
        }
        assert!(parse_incoming(None).is_err());
    }

    #[test]
    fn an_entry_is_rendered_with_dropped_only_when_present() {
        let mut b = LogBuffer::default();
        b.push(inc(Level::Info, "a"), 9);
        b.push(
            Incoming {
                dropped: Some(4),
                ..inc(Level::Error, "b")
            },
            10,
        );
        let q = b.query(0, Level::Debug, 5);
        assert_eq!(
            q.entries[0].to_json(),
            json!({"seq": 1, "frame": 1, "time_ms": 9, "level": "info", "message": "a"})
        );
        assert_eq!(q.entries[1].to_json()["dropped"], 4);
        let rendered = q.entries[0].to_json();
        let keys: Vec<&String> = rendered.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["seq", "frame", "time_ms", "level", "message"]);
    }
}
