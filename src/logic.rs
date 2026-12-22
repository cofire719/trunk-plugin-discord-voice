//! The parts that need neither Discord nor the recorder: checking what the user typed,
//! and turning the audio of each call into one piece, ready to play.
//!
//! Nothing here uses another crate, so it can be tested on its own.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// The longest call kept, in seconds of audio. Anything past it is cut.
pub const MAX_CALL_SECS: usize = 120;
/// Calls shorter than this (seconds) are squelch bursts, not speech: they aren't played.
pub const MIN_CALL_SECS: f32 = 0.25;

/// A bot token, cleaned: pasted with "Bot " in front or spaces around it, it still works.
/// The error never repeats what was typed, since it may be a token.
pub fn clean_token(raw: &str) -> Result<String, String> {
    let mut t = raw.trim();
    if t.len() > 4 && t[..4].eq_ignore_ascii_case("bot ") {
        t = t[4..].trim();
    }
    if t.is_empty() {
        return Err("add the bot's token (Bot page of the Discord developer portal, Reset Token)".into());
    }
    if t.chars().any(char::is_whitespace) || t.len() < 50 || t.matches('.').count() != 2 {
        return Err("that doesn't look like a bot token: it's about 70 characters in three parts joined by dots, \
             with no spaces. Use Reset Token on the Bot page and paste the new one"
            .into());
    }
    Ok(t.to_string())
}

/// A voice channel's ID, from what people paste: the number, `<#number>`, or the channel's link.
pub fn parse_channel_id(raw: &str) -> Result<u64, String> {
    let last = raw.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let digits = last.trim_start_matches("<#").trim_end_matches('>').trim();
    let fail = || {
        format!(
            "'{}' isn't a channel ID. In Discord, turn on Developer Mode (Settings, Advanced), \
             then press and hold the voice channel and choose Copy Channel ID",
            raw.trim()
        )
    };
    if digits.len() < 15 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(fail());
    }
    digits.parse::<u64>().ok().filter(|&n| n != 0).ok_or_else(fail)
}

/// A volume in percent (what the settings show) as a gain: 100 is as recorded.
pub fn gain_from_percent(percent: u32) -> f32 {
    percent.clamp(10, 400) as f32 / 100.0
}

/// A call's audio, whole and ready to play.
#[derive(Debug, PartialEq)]
pub struct Finished {
    /// The recorder's number for the call.
    pub call: u32,
    pub label: String,
    /// Plays ahead of calls that aren't priority.
    pub priority: bool,
    pub rate: u32,
    pub samples: Vec<f32>,
}

impl Finished {
    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / f64::from(self.rate.max(1))
    }
}

struct Buf {
    id: u32,
    label: String,
    priority: bool,
    rate: u32,
    samples: Vec<f32>,
    last: Instant,
}

impl Buf {
    fn finish(self) -> Option<Finished> {
        if (self.samples.len() as f32) < self.rate as f32 * MIN_CALL_SECS {
            return None;
        }
        Some(Finished { call: self.id, label: self.label, priority: self.priority, rate: self.rate, samples: self.samples })
    }
}

/// Gathers each call's audio chunks until the call ends.
pub struct Collector {
    calls: HashMap<u32, Buf>,
    gain: f32,
}

impl Collector {
    pub fn new(gain: f32) -> Self {
        Collector { calls: HashMap::new(), gain }
    }

    pub fn start(&mut self, call: u32, label: String, priority: bool, now: Instant) {
        self.calls.entry(call).or_insert(Buf { id: call, label, priority, rate: 8000, samples: Vec::new(), last: now });
    }

    pub fn audio(&mut self, call: u32, rate: u32, samples: &[i16], now: Instant) {
        let gain = self.gain;
        let b = self.calls.entry(call).or_insert_with(|| Buf {
            id: call,
            label: format!("call {call}"),
            priority: false,
            rate: 8000,
            samples: Vec::new(),
            last: now,
        });
        if b.samples.is_empty() && rate > 0 {
            b.rate = rate;
        }
        b.last = now;
        let room = (MAX_CALL_SECS * b.rate as usize).saturating_sub(b.samples.len());
        b.samples.extend(samples.iter().take(room).map(|&s| (f32::from(s) / 32768.0 * gain).clamp(-1.0, 1.0)));
    }

    /// The call ended: its audio, if there was enough to play.
    pub fn end(&mut self, call: u32) -> Option<Finished> {
        self.calls.remove(&call).and_then(Buf::finish)
    }

    /// Calls that went quiet without an end are released, so they aren't kept forever: each with its
    /// audio, or nothing if there was too little to play.
    pub fn flush_idle(&mut self, now: Instant, idle: Duration) -> Vec<(u32, Option<Finished>)> {
        let stale: Vec<u32> = self.calls.iter().filter(|(_, b)| now.saturating_duration_since(b.last) > idle).map(|(&id, _)| id).collect();
        stale.into_iter().filter_map(|id| self.calls.remove(&id).map(|b| (id, b.finish()))).collect()
    }

    #[cfg(test)]
    pub fn open(&self) -> usize {
        self.calls.len()
    }
}

/// Talkgroup numbers typed in a setting: separated by commas, spaces or semicolons. Empty is none.
pub fn parse_talkgroups(raw: &str) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for word in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|w| !w.is_empty()) {
        match word.parse::<u32>() {
            Ok(n) if n > 0 => out.push(n),
            _ => return Err(format!("'{word}' isn't a talkgroup number. Type the numbers with commas between them, such as 4272, 4273")),
        }
    }
    Ok(out)
}

/// Calls waiting for their turn. A priority call goes ahead of every waiting call that isn't priority,
/// and behind the priority calls already waiting. A full queue loses its oldest call that isn't priority.
pub struct PlayQueue<T> {
    items: VecDeque<(bool, T)>,
    limit: usize,
}

impl<T> PlayQueue<T> {
    pub fn new(limit: usize) -> Self {
        PlayQueue { items: VecDeque::new(), limit: limit.max(1) }
    }

    /// Adds a call; if the queue was full, the call that had to go is returned.
    pub fn push(&mut self, item: T, priority: bool) -> Option<T> {
        let lost = if self.items.len() >= self.limit {
            let at = self.items.iter().position(|(p, _)| !p).unwrap_or(0);
            self.items.remove(at).map(|(_, t)| t)
        } else {
            None
        };
        if priority {
            let at = self.items.iter().position(|(p, _)| !p).unwrap_or(self.items.len());
            self.items.insert(at, (true, item));
        } else {
            self.items.push_back((false, item));
        }
        lost
    }

    pub fn pop(&mut self) -> Option<T> {
        self.items.pop_front().map(|(_, t)| t)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// Who is in the voice channel besides the bot, so calls aren't played to an empty room.
#[derive(Default)]
pub struct Listeners {
    known: bool,
    others: HashSet<u64>,
}

impl Listeners {
    /// The channel's members as Discord first reports them (the bot's own id, `me`, doesn't count).
    pub fn set(&mut self, members: impl IntoIterator<Item = u64>, me: u64) {
        self.known = true;
        self.others = members.into_iter().filter(|&m| m != me).collect();
    }

    /// Someone joined, moved or left.
    pub fn moved(&mut self, user: u64, me: u64, in_channel: bool) {
        if user == me {
            return;
        }
        if in_channel {
            self.others.insert(user);
        } else {
            self.others.remove(&user);
        }
    }

    /// True if someone is there, or if it isn't known yet: calls are played rather than lost.
    pub fn anyone(&self) -> bool {
        !self.known || !self.others.is_empty()
    }
}

/// Lets something happen at most once in a while.
pub struct Gate {
    last: Option<Instant>,
    every: Duration,
}

impl Gate {
    pub fn new(every: Duration) -> Self {
        Gate { last: None, every }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|t| now.saturating_duration_since(t) < self.every) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up token, joined here so no whole token appears in the source.
    fn fake_token() -> String {
        ["MTIzNDU2Nzg5MDEyMzQ1Njc4", "GabcDE", "abcdefghijklmnopqrstuvwxyz0123456789ABCD"].join(".")
    }

    #[test]
    fn token_is_cleaned() {
        let t = fake_token();
        assert_eq!(clean_token(&t).unwrap(), t);
        assert_eq!(clean_token(&format!("  Bot {t}\n")).unwrap(), t);
        assert_eq!(clean_token(&format!("bot {t}")).unwrap(), t);
    }

    #[test]
    fn bad_tokens_are_refused_without_repeating_them() {
        for bad in ["", "   ", "abc", "has space.in.it-and-is-long-enough-to-pass-the-length-check-yes", "nodots-nodots-nodots-nodots-nodots-nodots-nodots"] {
            let e = clean_token(bad).unwrap_err();
            if !bad.trim().is_empty() {
                assert!(!e.contains(bad), "{e}");
            }
        }
    }

    #[test]
    fn channel_ids() {
        assert_eq!(parse_channel_id("1584683831124959365").unwrap(), 1584683831124959365);
        assert_eq!(parse_channel_id(" 1584683831124959365 ").unwrap(), 1584683831124959365);
        assert_eq!(parse_channel_id("<#1584683831124959365>").unwrap(), 1584683831124959365);
        assert_eq!(parse_channel_id("https://discord.com/channels/1579708168320319641/1584683831124959365").unwrap(), 1584683831124959365);
        assert_eq!(parse_channel_id("https://discord.com/channels/1579708168320319641/1584683831124959365/").unwrap(), 1584683831124959365);
        for bad in ["", "abc", "12345", "1584683831124959365x", "000000000000000000", "99999999999999999999999"] {
            assert!(parse_channel_id(bad).is_err(), "{bad}");
        }
        assert!(parse_channel_id("fire-dispatch").unwrap_err().contains("Developer Mode"));
    }

    #[test]
    fn gain() {
        assert_eq!(gain_from_percent(100), 1.0);
        assert_eq!(gain_from_percent(150), 1.5);
        assert_eq!(gain_from_percent(0), 0.1);
        assert_eq!(gain_from_percent(9999), 4.0);
    }

    #[test]
    fn a_call_is_collected_and_ended() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.start(7, "county 4272".into(), false, t);
        c.audio(7, 8000, &[16384; 4000], t);
        c.audio(7, 8000, &[-16384; 4000], t);
        let f = c.end(7).expect("a second of speech plays");
        assert_eq!(f.call, 7);
        assert_eq!(f.label, "county 4272");
        assert_eq!(f.rate, 8000);
        assert_eq!(f.samples.len(), 8000);
        assert_eq!(f.samples[0], 0.5);
        assert_eq!(f.samples[7999], -0.5);
        assert!((f.seconds() - 1.0).abs() < 1e-9);
        assert_eq!(c.open(), 0);
        assert!(c.end(7).is_none());
    }

    #[test]
    fn a_squelch_burst_is_not_played() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.start(1, "x".into(), false, t);
        c.audio(1, 8000, &[100; 800], t);
        assert!(c.end(1).is_none());
        assert_eq!(c.open(), 0);
    }

    #[test]
    fn audio_without_a_start_still_plays() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.audio(9, 8000, &[1000; 8000], t);
        assert_eq!(c.end(9).unwrap().label, "call 9");
    }

    #[test]
    fn the_sample_rate_comes_from_the_audio() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.start(3, "x".into(), false, t);
        c.audio(3, 16000, &[5; 16000], t);
        let f = c.end(3).unwrap();
        assert_eq!(f.rate, 16000);
        assert!((f.seconds() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn gain_is_applied_and_clipped() {
        let t = Instant::now();
        let mut c = Collector::new(2.0);
        c.audio(1, 8000, &[8192; 4000], t);
        c.audio(1, 8000, &[30000; 4000], t);
        let f = c.end(1).unwrap();
        assert_eq!(f.samples[0], 0.5);
        assert_eq!(f.samples[7999], 1.0);
    }

    #[test]
    fn a_long_call_is_cut() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        for _ in 0..(MAX_CALL_SECS + 30) {
            c.audio(1, 8000, &[1000; 8000], t);
        }
        assert_eq!(c.end(1).unwrap().samples.len(), MAX_CALL_SECS * 8000);
    }

    #[test]
    fn calls_that_never_end_are_released() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.start(1, "quiet".into(), false, t);
        c.audio(1, 8000, &[1000; 8000], t);
        c.start(2, "recent".into(), false, t);
        c.audio(2, 8000, &[1000; 8000], t + Duration::from_secs(14));
        let out = c.flush_idle(t + Duration::from_secs(16), Duration::from_secs(15));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 1);
        assert_eq!(out[0].1.as_ref().unwrap().label, "quiet");
        assert_eq!(c.open(), 1);
        assert!(c.flush_idle(t + Duration::from_secs(16), Duration::from_secs(15)).is_empty());
    }

    #[test]
    fn a_short_call_that_never_ends_is_released_as_nothing_to_play() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.audio(5, 8000, &[100; 400], t);
        let out = c.flush_idle(t + Duration::from_secs(20), Duration::from_secs(15));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 5);
        assert!(out[0].1.is_none());
        assert_eq!(c.open(), 0);
    }

    #[test]
    fn priority_is_carried_to_the_finished_call() {
        let t = Instant::now();
        let mut c = Collector::new(1.0);
        c.start(1, "fire".into(), true, t);
        c.audio(1, 8000, &[1000; 8000], t);
        c.start(2, "routine".into(), false, t);
        c.audio(2, 8000, &[1000; 8000], t);
        assert!(c.end(1).unwrap().priority);
        assert!(!c.end(2).unwrap().priority);
    }

    #[test]
    fn talkgroup_lists() {
        assert_eq!(parse_talkgroups("").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_talkgroups("  ").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_talkgroups("4272, 4273;4327  4328").unwrap(), vec![4272, 4273, 4327, 4328]);
        assert_eq!(parse_talkgroups("4272,").unwrap(), vec![4272]);
        for bad in ["fire", "4272, x", "0", "-5", "42.5", "99999999999"] {
            assert!(parse_talkgroups(bad).is_err(), "{bad}");
        }
        assert!(parse_talkgroups("4272 fire").unwrap_err().contains("'fire'"));
    }

    fn drain(q: &mut PlayQueue<&'static str>) -> Vec<&'static str> {
        std::iter::from_fn(|| q.pop()).collect()
    }

    #[test]
    fn calls_play_in_order() {
        let mut q = PlayQueue::new(10);
        for n in ["a", "b", "c"] {
            assert!(q.push(n, false).is_none());
        }
        assert_eq!(drain(&mut q), ["a", "b", "c"]);
    }

    #[test]
    fn a_priority_call_goes_ahead_of_the_others_but_not_of_other_priority_calls() {
        let mut q = PlayQueue::new(10);
        q.push("routine1", false);
        q.push("routine2", false);
        q.push("fire1", true);
        q.push("routine3", false);
        q.push("fire2", true);
        assert_eq!(drain(&mut q), ["fire1", "fire2", "routine1", "routine2", "routine3"]);
    }

    #[test]
    fn a_full_queue_loses_its_oldest_call_that_isnt_priority() {
        let mut q = PlayQueue::new(3);
        q.push("fire", true);
        q.push("r1", false);
        q.push("r2", false);
        assert_eq!(q.push("r3", false), Some("r1"));
        assert_eq!(q.len(), 3);
        assert_eq!(drain(&mut q), ["fire", "r2", "r3"]);
    }

    #[test]
    fn a_queue_of_only_priority_calls_loses_its_oldest() {
        let mut q = PlayQueue::new(2);
        q.push("f1", true);
        q.push("f2", true);
        assert_eq!(q.push("f3", true), Some("f1"));
        assert_eq!(drain(&mut q), ["f2", "f3"]);
    }

    #[test]
    fn listeners_are_counted_without_the_bot() {
        let mut l = Listeners::default();
        assert!(l.anyone(), "unknown: play rather than lose calls");
        l.set([7, 99], 99);
        assert!(l.anyone());
        l.moved(7, 99, false);
        assert!(!l.anyone(), "only the bot is left");
        l.moved(99, 99, true);
        assert!(!l.anyone(), "the bot joining doesn't count");
        l.moved(8, 99, true);
        assert!(l.anyone());
        l.set([99], 99);
        assert!(!l.anyone());
    }

    #[test]
    fn the_gate_lets_one_through_per_interval() {
        let t = Instant::now();
        let mut g = Gate::new(Duration::from_secs(4));
        assert!(g.allow(t));
        assert!(!g.allow(t + Duration::from_secs(3)));
        assert!(g.allow(t + Duration::from_secs(4)));
        assert!(!g.allow(t + Duration::from_secs(5)));
    }
}
