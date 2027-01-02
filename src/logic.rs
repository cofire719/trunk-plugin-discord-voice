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
    /// The talkgroup it's on (0 if the plugin only ever saw its audio).
    pub talkgroup: u32,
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
    talkgroup: u32,
    rate: u32,
    samples: Vec<f32>,
    last: Instant,
}

impl Buf {
    /// The call's audio as it will play: levelled if asked, at the chosen volume, and never past full scale.
    fn finish(mut self, gain: f32, level: bool) -> Option<Finished> {
        if (self.samples.len() as f32) < self.rate as f32 * MIN_CALL_SECS {
            return None;
        }
        let boost = if level { leveling_gain(&self.samples) } else { 1.0 };
        for s in &mut self.samples {
            *s = soft_limit(*s * boost * gain);
        }
        Some(Finished { call: self.id, label: self.label, priority: self.priority, talkgroup: self.talkgroup, rate: self.rate, samples: self.samples })
    }
}

/// Gathers each call's audio chunks until the call ends.
pub struct Collector {
    calls: HashMap<u32, Buf>,
    gain: f32,
    /// Bring each call to a steady loudness before the volume is applied.
    level: bool,
}

impl Collector {
    pub fn new(gain: f32, level: bool) -> Self {
        Collector { calls: HashMap::new(), gain, level }
    }

    pub fn start(&mut self, call: u32, label: String, priority: bool, talkgroup: u32, now: Instant) {
        self.calls.entry(call).or_insert(Buf { id: call, label, priority, talkgroup, rate: 8000, samples: Vec::new(), last: now });
    }

    pub fn audio(&mut self, call: u32, rate: u32, samples: &[i16], now: Instant) {
        let b = self.calls.entry(call).or_insert_with(|| Buf {
            id: call,
            label: format!("call {call}"),
            priority: false,
            talkgroup: 0,
            rate: 8000,
            samples: Vec::new(),
            last: now,
        });
        if b.samples.is_empty() && rate > 0 {
            b.rate = rate;
        }
        b.last = now;
        let room = (MAX_CALL_SECS * b.rate as usize).saturating_sub(b.samples.len());
        b.samples.extend(samples.iter().take(room).map(|&s| f32::from(s) / 32768.0));
    }

    /// The call ended: its audio, if there was enough to play.
    pub fn end(&mut self, call: u32) -> Option<Finished> {
        let (gain, level) = (self.gain, self.level);
        self.calls.remove(&call).and_then(|b| b.finish(gain, level))
    }

    /// Calls that went quiet without an end are released, so they aren't kept forever: each with its
    /// audio, or nothing if there was too little to play.
    pub fn flush_idle(&mut self, now: Instant, idle: Duration) -> Vec<(u32, Option<Finished>)> {
        let stale: Vec<u32> = self.calls.iter().filter(|(_, b)| now.saturating_duration_since(b.last) > idle).map(|(&id, _)| id).collect();
        let (gain, level) = (self.gain, self.level);
        stale.into_iter().filter_map(|id| self.calls.remove(&id).map(|b| (id, b.finish(gain, level)))).collect()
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

/// Where levelling aims: the loudness (0 to 1, of full scale) that the call's louder moments reach.
pub const LEVEL_TARGET: f32 = 0.4;
/// The most a quiet call is raised (12 times, about 21 dB), so a burst of hiss isn't blown up into noise.
pub const LEVEL_MAX_BOOST: f32 = 12.0;
/// The most a loud call is turned down (to 0.3 of itself).
pub const LEVEL_MIN_GAIN: f32 = 0.3;
/// A call quieter than this (of full scale) is left as it is: there is no speech to level.
const LEVEL_FLOOR: f32 = 0.002;

/// How much to multiply a call by so its louder moments reach [`LEVEL_TARGET`]. Radio audio comes out of the
/// recorder quiet, and calls differ a lot in level, so without this the volume has to be set very high.
/// The level is the 99.5th percentile of the sample sizes, so one click doesn't set it.
pub fn leveling_gain(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 1.0;
    }
    let mut mags: Vec<f32> = samples.iter().map(|s| s.abs()).collect();
    let at = ((mags.len() as f32 * 0.995) as usize).min(mags.len() - 1);
    let (_, level, _) = mags.select_nth_unstable_by(at, f32::total_cmp);
    if *level < LEVEL_FLOOR {
        return 1.0;
    }
    (LEVEL_TARGET / *level).clamp(LEVEL_MIN_GAIN, LEVEL_MAX_BOOST)
}

/// Keeps a sample inside full scale without the harsh sound of cutting it off: up to 0.8 it is left alone,
/// past that it is eased towards 1.
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let room = 1.0 - KNEE;
    (KNEE + room * ((a - KNEE) / room).tanh()).copysign(x)
}

/// The longest a hold can last, in minutes.
pub const MAX_HOLD_MINUTES: u32 = 240;

/// The longest a mute can last, in minutes (a day).
pub const MAX_MUTE_MINUTES: u32 = 1440;

/// How long a mute lasts: what was asked for, or the stream's setting, kept between 1 minute and the longest.
pub fn mute_length(asked: Option<i64>, default_minutes: u32) -> Duration {
    let minutes = asked.unwrap_or_else(|| i64::from(default_minutes)).clamp(1, i64::from(MAX_MUTE_MINUTES));
    Duration::from_secs(minutes as u64 * 60)
}

/// How long a hold lasts: what was asked for, or the stream's setting, kept between 1 minute and the longest.
pub fn hold_length(asked: Option<i64>, default_minutes: u32) -> Duration {
    let minutes = asked.unwrap_or_else(|| i64::from(default_minutes)).clamp(1, i64::from(MAX_HOLD_MINUTES));
    Duration::from_secs(minutes as u64 * 60)
}

/// Role IDs typed in a setting: the numbers, or `<@&number>` as Discord writes a role mention,
/// separated by commas, spaces or semicolons. Empty is none.
pub fn parse_role_ids(raw: &str) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for word in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|w| !w.is_empty()) {
        let digits = word.trim_start_matches("<@&").trim_end_matches('>');
        match digits.parse::<u64>() {
            Ok(n) if digits.len() >= 15 && n != 0 => out.push(n),
            _ => {
                return Err(format!(
                    "'{word}' isn't a role ID. In Discord, turn on Developer Mode (Settings, Advanced), then open Server Settings, \
                     Roles, and press and hold (or right-click) the role and choose Copy Role ID"
                ))
            }
        }
    }
    Ok(out)
}

/// Whether a member may start or end a hold: anyone who manages the server, or who has one of the listed roles.
pub fn may_hold(manages_server: bool, roles: &[u64], allowed: &[u64]) -> bool {
    manages_server || roles.iter().any(|r| allowed.contains(r))
}

/// The most talkgroups one hold can name.
pub const MAX_HELD: usize = 10;

/// How a talkgroup reads in a message: its name, with its number if the name doesn't have it.
fn shown(talkgroup: u32, label: &str, bold: bool) -> String {
    let n = talkgroup.to_string();
    let name = if bold { format!("**{label}**") } else { label.to_string() };
    if label.contains(&n) {
        name
    } else {
        format!("{name} ({n})")
    }
}

/// "No calls", "1 call" or "12 calls".
pub fn calls_phrase(n: u32) -> String {
    match n {
        0 => "No calls".to_string(),
        1 => "1 call".to_string(),
        n => format!("{n} calls"),
    }
}

/// Talkgroups held: only their calls play, until the time is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    /// Tells one hold from the next, so a timer set for an earlier hold can't end a later one.
    pub id: u64,
    /// The talkgroups held, each with the name it goes by.
    pub talkgroups: Vec<(u32, String)>,
    /// Who asked for it.
    pub by: String,
    pub until: Instant,
    /// Calls on other talkgroups that were skipped while it lasted.
    pub skipped: u32,
}

impl Hold {
    pub fn holds(&self, talkgroup: u32) -> bool {
        self.talkgroups.iter().any(|(n, _)| *n == talkgroup)
    }

    /// The talkgroups for a log line: "Fire Dispatch (8240), Fire Tac (8241)".
    pub fn names(&self) -> String {
        self.talkgroups.iter().map(|(n, l)| shown(*n, l, false)).collect::<Vec<_>>().join(", ")
    }

    /// The same with each name in bold, for Discord.
    pub fn names_bold(&self) -> String {
        self.talkgroups.iter().map(|(n, l)| shown(*n, l, true)).collect::<Vec<_>>().join(", ")
    }

    /// Why a call on another talkgroup is skipped.
    pub fn reason(&self) -> String {
        let numbers = self.talkgroups.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>().join(", ");
        if self.talkgroups.len() == 1 {
            format!("on hold: only talkgroup {numbers} is playing")
        } else {
            format!("on hold: only talkgroups {numbers} are playing")
        }
    }

    /// "No calls", "1 call" or "12 calls": how many were skipped.
    pub fn skipped_phrase(&self) -> String {
        calls_phrase(self.skipped)
    }

    /// What the bot's status says while the hold lasts (Discord allows 128 characters).
    pub fn status(&self) -> String {
        let names = self.talkgroups.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join(", ");
        let text = format!("hold: {names}");
        if text.chars().count() > 100 {
            let mut cut: String = text.chars().take(99).collect();
            cut.push('\u{2026}');
            return cut;
        }
        text
    }
}

/// What a hold means for a call.
#[derive(Debug, PartialEq)]
pub enum HoldCheck {
    /// Nothing is held.
    Free,
    /// This call is on a held talkgroup.
    Held,
    /// Other talkgroups are held: this call is skipped.
    Blocked,
}

/// The hold on a stream, if there is one.
#[derive(Default)]
pub struct HoldState {
    next: u64,
    current: Option<Hold>,
}

impl HoldState {
    /// Holds talkgroups, in place of any hold there was: the new hold, and the one it replaced if that was still in force.
    pub fn start(&mut self, talkgroups: Vec<(u32, String)>, by: String, now: Instant, len: Duration) -> (Hold, Option<Hold>) {
        self.next += 1;
        let hold = Hold { id: self.next, talkgroups, by, until: now + len, skipped: 0 };
        let replaced = self.current.replace(hold.clone()).filter(|h| now < h.until);
        (hold, replaced)
    }

    /// The hold, while its time isn't up.
    pub fn active(&self, now: Instant) -> Option<&Hold> {
        self.current.as_ref().filter(|h| now < h.until)
    }

    /// Ends the hold by hand: the hold that was in force, if there was one, with its count of skipped calls.
    pub fn release(&mut self, now: Instant) -> Option<Hold> {
        let hold = self.current.take();
        hold.filter(|h| now < h.until)
    }

    /// The timer of hold `id` went off: ends it if it is still the one in force, so it can be announced once.
    pub fn expire(&mut self, id: u64, now: Instant) -> Option<Hold> {
        if self.current.as_ref().is_some_and(|h| h.id == id && now >= h.until) {
            return self.current.take();
        }
        None
    }

    pub fn check(&self, talkgroup: u32, now: Instant) -> HoldCheck {
        match self.active(now) {
            None => HoldCheck::Free,
            Some(h) if h.holds(talkgroup) => HoldCheck::Held,
            Some(_) => HoldCheck::Blocked,
        }
    }

    /// A call was skipped because of the hold: counts it, and says why.
    pub fn skip(&mut self, now: Instant) -> Option<String> {
        let hold = self.current.as_mut().filter(|h| now < h.until)?;
        hold.skipped += 1;
        Some(hold.reason())
    }
}

/// The most talkgroups that can be muted at once.
pub const MAX_MUTED: usize = 25;

/// A talkgroup muted: its calls are skipped until the time is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Mute {
    pub talkgroup: u32,
    pub label: String,
    /// Who asked for it.
    pub by: String,
    pub until: Instant,
    /// Calls that were skipped while it lasted.
    pub skipped: u32,
}

impl Mute {
    /// "Fire Tac (8241)", with the name in bold if asked.
    pub fn name(&self, bold: bool) -> String {
        shown(self.talkgroup, &self.label, bold)
    }
}

/// The names of muted talkgroups, with commas between.
pub fn mute_names(list: &[Mute], bold: bool) -> String {
    list.iter().map(|m| m.name(bold)).collect::<Vec<_>>().join(", ")
}

/// How many calls the mutes skipped: "No calls", "5 calls", and with more than one talkgroup, the split ("5 calls (8241 3, 8242 2)").
pub fn mute_summary(list: &[Mute]) -> String {
    let total: u32 = list.iter().map(|m| m.skipped).sum();
    if list.len() < 2 || total == 0 {
        return calls_phrase(total);
    }
    let parts = list.iter().map(|m| format!("{} {}", m.talkgroup, m.skipped)).collect::<Vec<_>>().join(", ");
    format!("{} ({parts})", calls_phrase(total))
}

/// The whole stream muted: every call is skipped until the time is up.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamMute {
    /// Who asked for it.
    pub by: String,
    pub until: Instant,
    /// Calls that were skipped while it lasted.
    pub skipped: u32,
}

/// The word that stands for the whole stream under /unmute.
pub const STREAM_WORD: &str = "stream";

/// Takes the word for the whole stream out of what was typed under /unmute ("stream", or "the whole stream"). Returns whether it was there,
/// and the rest (the talkgroups, with commas between).
pub fn split_stream_word(typed: &str) -> (bool, String) {
    let mut stream = false;
    let rest: Vec<&str> = typed
        .split([',', ';'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .filter(|w| {
            let said = w.eq_ignore_ascii_case(STREAM_WORD) || w.eq_ignore_ascii_case("the whole stream") || w.eq_ignore_ascii_case("whole stream");
            stream |= said;
            !said
        })
        .collect();
    (stream, rest.join(","))
}

/// The talkgroups muted on a stream, and whether the whole stream is.
#[derive(Default)]
pub struct MuteState {
    items: Vec<Mute>,
    stream: Option<StreamMute>,
}

impl MuteState {
    /// Mutes talkgroups, each until `now + len`. One that is already muted starts over and keeps its count. Nothing changes if that
    /// would make more than `MAX_MUTED` muted at once.
    pub fn start(&mut self, talkgroups: Vec<(u32, String)>, by: &str, now: Instant, len: Duration) -> Result<Vec<Mute>, String> {
        let fresh = talkgroups.iter().filter(|(n, _)| !self.is_muted(*n, now)).count();
        let now_muted = self.active(now).len();
        if now_muted + fresh > MAX_MUTED {
            return Err(format!("At most {MAX_MUTED} talkgroups can be muted at once, and {now_muted} already are. Use /unmute first"));
        }
        let mut out = Vec::new();
        for (n, label) in talkgroups {
            let until = now + len;
            match self.items.iter_mut().find(|m| m.talkgroup == n) {
                Some(m) => {
                    if now >= m.until {
                        m.skipped = 0;
                    }
                    m.label = label;
                    m.by = by.to_string();
                    m.until = until;
                    out.push(m.clone());
                }
                None => {
                    let m = Mute { talkgroup: n, label, by: by.to_string(), until, skipped: 0 };
                    self.items.push(m.clone());
                    out.push(m);
                }
            }
        }
        Ok(out)
    }

    pub fn is_muted(&self, talkgroup: u32, now: Instant) -> bool {
        self.items.iter().any(|m| m.talkgroup == talkgroup && now < m.until)
    }

    /// The talkgroups muted now, in the order they were muted.
    pub fn active(&self, now: Instant) -> Vec<Mute> {
        self.items.iter().filter(|m| now < m.until).cloned().collect()
    }

    /// A call was skipped because its talkgroup is muted: counts it, and says why. None if it isn't muted.
    pub fn skip(&mut self, talkgroup: u32, now: Instant) -> Option<String> {
        let m = self.items.iter_mut().find(|m| m.talkgroup == talkgroup && now < m.until)?;
        m.skipped += 1;
        Some(format!("muted: talkgroup {talkgroup}"))
    }

    /// Ends the mute on these talkgroups by hand: the ones that were muted.
    pub fn remove(&mut self, talkgroups: &[u32], now: Instant) -> Vec<Mute> {
        let (gone, kept): (Vec<Mute>, Vec<Mute>) = std::mem::take(&mut self.items).into_iter().partition(|m| talkgroups.contains(&m.talkgroup));
        self.items = kept;
        gone.into_iter().filter(|m| now < m.until).collect()
    }

    /// Ends every mute by hand: the ones that were in force.
    pub fn clear(&mut self, now: Instant) -> Vec<Mute> {
        std::mem::take(&mut self.items).into_iter().filter(|m| now < m.until).collect()
    }

    /// Takes away the mutes whose time is up, and returns them. A timer may call this when a mute ran out.
    pub fn expire_due(&mut self, now: Instant) -> Vec<Mute> {
        let (gone, kept): (Vec<Mute>, Vec<Mute>) = std::mem::take(&mut self.items).into_iter().partition(|m| now >= m.until);
        self.items = kept;
        gone
    }

    /// Mutes the whole stream until `now + len`. If it already is, the time starts over and the count is kept (or starts at zero, if it
    /// had run out).
    pub fn start_stream(&mut self, by: &str, now: Instant, len: Duration) -> StreamMute {
        let skipped = self.stream.as_ref().filter(|m| now < m.until).map_or(0, |m| m.skipped);
        let m = StreamMute { by: by.to_string(), until: now + len, skipped };
        self.stream = Some(m.clone());
        m
    }

    /// The whole-stream mute, if it is in force.
    pub fn stream_active(&self, now: Instant) -> Option<StreamMute> {
        self.stream.clone().filter(|m| now < m.until)
    }

    /// A call was skipped because the whole stream is muted: counts it, and says why. None if it isn't muted.
    pub fn skip_stream(&mut self, now: Instant) -> Option<String> {
        let m = self.stream.as_mut().filter(|m| now < m.until)?;
        m.skipped += 1;
        Some("muted: the whole stream".to_string())
    }

    /// Ends the whole-stream mute by hand, if it was in force.
    pub fn clear_stream(&mut self, now: Instant) -> Option<StreamMute> {
        self.stream.take().filter(|m| now < m.until)
    }

    /// Takes away the whole-stream mute if its time is up, and returns it. A timer may call this when it ran out.
    pub fn expire_stream(&mut self, now: Instant) -> Option<StreamMute> {
        if self.stream.as_ref().is_some_and(|m| now >= m.until) {
            self.stream.take()
        } else {
            None
        }
    }
}

/// What a hold and the mutes mean for a call.
#[derive(Debug, PartialEq)]
pub enum Screen {
    /// Plays as usual.
    Play,
    /// On a held talkgroup: plays ahead of the rest, even if the talkgroup is muted (but not if the whole stream is).
    Held,
    /// Skipped, and why.
    Skip(String),
}

/// Decides a call by its talkgroup. Muting the whole stream comes first: nothing plays, held or not. Then a hold: it lets its
/// talkgroups through, muted or not, and skips the others. With no hold, a muted talkgroup is skipped. The skipped call is counted
/// where it was decided.
pub fn screen(hold: &mut HoldState, mutes: &mut MuteState, talkgroup: u32, now: Instant) -> Screen {
    if let Some(why) = mutes.skip_stream(now) {
        return Screen::Skip(why);
    }
    match hold.check(talkgroup, now) {
        HoldCheck::Held => Screen::Held,
        HoldCheck::Blocked => hold.skip(now).map_or(Screen::Play, Screen::Skip),
        HoldCheck::Free => mutes.skip(talkgroup, now).map_or(Screen::Play, Screen::Skip),
    }
}

/// The talkgroups heard lately, newest first, for the command's suggestions.
pub struct Recent {
    items: Vec<(u32, String)>,
    limit: usize,
}

impl Recent {
    pub fn new(limit: usize) -> Self {
        Recent { items: Vec::new(), limit: limit.max(1) }
    }

    pub fn note(&mut self, talkgroup: u32, label: &str) {
        self.items.retain(|(n, _)| *n != talkgroup);
        self.items.insert(0, (talkgroup, label.to_string()));
        self.items.truncate(self.limit);
    }

    pub fn label_of(&self, talkgroup: u32) -> Option<&str> {
        self.items.iter().find(|(n, _)| *n == talkgroup).map(|(_, l)| l.as_str())
    }

    /// Talkgroups whose number starts with what was typed, or whose name has it in it; with nothing typed, the latest.
    pub fn find(&self, typed: &str, max: usize) -> Vec<(u32, String)> {
        let q = typed.trim().to_lowercase();
        self.items.iter().filter(|(n, l)| q.is_empty() || n.to_string().starts_with(&q) || l.to_lowercase().contains(&q)).take(max).cloned().collect()
    }
}

/// How a suggestion reads in Discord's list (it allows 100 characters).
pub fn choice_name(talkgroup: u32, label: &str) -> String {
    let n = talkgroup.to_string();
    let text = if label.contains(&n) { label.to_string() } else { format!("{n} · {label}") };
    text.chars().take(100).collect()
}

/// The talkgroup meant by what was typed or picked: its number, or the start of a suggestion like "8240 · Fire dispatch",
/// or a name that only one recently heard talkgroup has.
pub fn parse_hold_target(raw: &str, recent: &Recent) -> Result<u32, String> {
    let t = raw.trim();
    if let Ok(n) = t.parse::<u32>() {
        if n > 0 {
            return Ok(n);
        }
    }
    let lead: String = t.chars().take_while(char::is_ascii_digit).collect();
    let after = &t[lead.len()..];
    if !lead.is_empty() && after.starts_with(|c: char| c.is_whitespace() || c == '·') {
        if let Ok(n) = lead.parse::<u32>() {
            if n > 0 {
                return Ok(n);
            }
        }
    }
    let hits = recent.find(t, 2);
    match hits.as_slice() {
        [(n, _)] if !t.is_empty() => Ok(*n),
        [_, _] => Err(format!("More than one talkgroup matches '{t}'. Type the talkgroup's number instead")),
        _ => Err(format!("'{t}' isn't a talkgroup this bot has heard lately. Type its number, such as 8240")),
    }
}

/// The talkgroups meant by what was typed: one or more, separated by commas, each as `parse_hold_target` reads it.
pub fn parse_hold_targets(raw: &str, recent: &Recent) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for part in raw.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let n = parse_hold_target(part, recent)?;
        if !out.contains(&n) {
            out.push(n);
        }
    }
    if out.is_empty() {
        return Err("Type at least one talkgroup, such as 8240".to_string());
    }
    if out.len() > MAX_HELD {
        return Err(format!("You can name up to {MAX_HELD} talkgroups at a time, and that is {}", out.len()));
    }
    Ok(out)
}

/// The suggestions under /hold: (what the list shows, what is filled in). Talkgroups already named before the last comma are kept,
/// and the suggestions are for the one being typed after it.
pub fn suggest_choices(raw: &str, recent: &Recent, max: usize) -> Vec<(String, String)> {
    let (done, typed) = match raw.rfind([',', ';']) {
        Some(i) => (&raw[..i], &raw[i + 1..]),
        None => ("", raw),
    };
    let mut chosen: Vec<u32> = Vec::new();
    for part in done.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        if let Ok(n) = parse_hold_target(part, recent) {
            if !chosen.contains(&n) {
                chosen.push(n);
            }
        }
    }
    if chosen.len() >= MAX_HELD {
        return Vec::new();
    }
    let said: Vec<String> = chosen.iter().map(u32::to_string).collect();
    recent
        .find(typed, max + chosen.len())
        .into_iter()
        .filter(|(n, _)| !chosen.contains(n))
        .filter_map(|(n, label)| {
            if chosen.is_empty() {
                return Some((choice_name(n, &label), n.to_string()));
            }
            let value = format!("{},{n}", said.join(","));
            let name: String = format!("{}, {}", said.join(", "), choice_name(n, &label)).chars().take(100).collect();
            (value.len() <= 100).then_some((name, value))
        })
        .take(max)
        .collect()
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
        let mut c = Collector::new(1.0, false);
        c.start(7, "county 4272".into(), false, 4272, t);
        c.audio(7, 8000, &[16384; 4000], t);
        c.audio(7, 8000, &[-16384; 4000], t);
        let f = c.end(7).expect("a second of speech plays");
        assert_eq!(f.call, 7);
        assert_eq!(f.label, "county 4272");
        assert_eq!(f.talkgroup, 4272);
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
        let mut c = Collector::new(1.0, false);
        c.start(1, "x".into(), false, 0, t);
        c.audio(1, 8000, &[100; 800], t);
        assert!(c.end(1).is_none());
        assert_eq!(c.open(), 0);
    }

    #[test]
    fn audio_without_a_start_still_plays() {
        let t = Instant::now();
        let mut c = Collector::new(1.0, false);
        c.audio(9, 8000, &[1000; 8000], t);
        assert_eq!(c.end(9).unwrap().label, "call 9");
    }

    #[test]
    fn the_sample_rate_comes_from_the_audio() {
        let t = Instant::now();
        let mut c = Collector::new(1.0, false);
        c.start(3, "x".into(), false, 0, t);
        c.audio(3, 16000, &[5; 16000], t);
        let f = c.end(3).unwrap();
        assert_eq!(f.rate, 16000);
        assert!((f.seconds() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn gain_is_applied_and_clipped() {
        let t = Instant::now();
        let mut c = Collector::new(2.0, false);
        c.audio(1, 8000, &[8192; 4000], t);
        c.audio(1, 8000, &[30000; 4000], t);
        let f = c.end(1).unwrap();
        assert_eq!(f.samples[0], 0.5);
        // Twice 0.92 would be past full scale: it is eased in, not cut off.
        assert!(f.samples[7999] > 0.9 && f.samples[7999] < 1.0, "{}", f.samples[7999]);
    }

    #[test]
    fn a_long_call_is_cut() {
        let t = Instant::now();
        let mut c = Collector::new(1.0, false);
        for _ in 0..(MAX_CALL_SECS + 30) {
            c.audio(1, 8000, &[1000; 8000], t);
        }
        assert_eq!(c.end(1).unwrap().samples.len(), MAX_CALL_SECS * 8000);
    }

    #[test]
    fn calls_that_never_end_are_released() {
        let t = Instant::now();
        let mut c = Collector::new(1.0, false);
        c.start(1, "quiet".into(), false, 0, t);
        c.audio(1, 8000, &[1000; 8000], t);
        c.start(2, "recent".into(), false, 0, t);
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
        let mut c = Collector::new(1.0, false);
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
        let mut c = Collector::new(1.0, false);
        c.start(1, "fire".into(), true, 1, t);
        c.audio(1, 8000, &[1000; 8000], t);
        c.start(2, "routine".into(), false, 2, t);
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

    #[test]
    fn a_quiet_call_is_raised_and_a_loud_one_turned_down() {
        // Peaks at 0.05: raised to about the target.
        let quiet: Vec<f32> = (0..8000).map(|i| if i % 2 == 0 { 0.05 } else { -0.05 }).collect();
        let g = leveling_gain(&quiet);
        assert!((g * 0.05 - LEVEL_TARGET).abs() < 1e-4, "{g}");
        // Peaks at 0.9: turned down.
        let loud: Vec<f32> = (0..8000).map(|i| if i % 2 == 0 { 0.9 } else { -0.9 }).collect();
        assert!(leveling_gain(&loud) < 0.5);
        // Nearly silent: the boost is capped, so hiss isn't turned into noise.
        let hiss: Vec<f32> = vec![0.005; 8000];
        assert_eq!(leveling_gain(&hiss), LEVEL_MAX_BOOST);
        // Below the floor, or empty: left alone.
        assert_eq!(leveling_gain(&vec![0.0005; 8000]), 1.0);
        assert_eq!(leveling_gain(&[]), 1.0);
        // Never turned down past the minimum.
        assert_eq!(leveling_gain(&vec![1.0; 8000]), LEVEL_TARGET.max(LEVEL_MIN_GAIN));
    }

    #[test]
    fn one_click_does_not_set_the_level() {
        let mut s = vec![0.05f32; 8000];
        s[100] = 0.95;
        // A single loud sample is well past the 99.5th percentile, so the call is still raised.
        assert!(leveling_gain(&s) > 5.0);
    }

    #[test]
    fn a_collector_with_levelling_raises_a_quiet_call() {
        let t = Instant::now();
        let mut c = Collector::new(1.0, true);
        c.audio(1, 8000, &[1638; 8000], t); // about 0.05 of full scale
        let f = c.end(1).unwrap();
        assert!((f.samples[0] - LEVEL_TARGET).abs() < 0.01, "{}", f.samples[0]);
        // Volume applies on top of the levelling.
        let mut c = Collector::new(0.5, true);
        c.audio(1, 8000, &[1638; 8000], t);
        assert!((c.end(1).unwrap().samples[0] - LEVEL_TARGET / 2.0).abs() < 0.01);
    }

    #[test]
    fn the_soft_limit_eases_instead_of_cutting() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.8), -0.8);
        for x in [0.85f32, 1.0, 3.0, 50.0] {
            let y = soft_limit(x);
            assert!(y > 0.8 && y <= 1.0, "{x} -> {y}");
            assert_eq!(soft_limit(-x), -y);
        }
        // Louder in means louder out, all the way up to the limit.
        assert!(soft_limit(0.9) < soft_limit(1.2));
    }

    #[test]
    fn hold_lengths() {
        assert_eq!(hold_length(None, 30), Duration::from_secs(1800));
        assert_eq!(hold_length(Some(5), 30), Duration::from_secs(300));
        assert_eq!(hold_length(Some(0), 30), Duration::from_secs(60));
        assert_eq!(hold_length(Some(-4), 30), Duration::from_secs(60));
        assert_eq!(hold_length(Some(100_000), 30), Duration::from_secs(u64::from(MAX_HOLD_MINUTES) * 60));
        assert_eq!(hold_length(None, 100_000), Duration::from_secs(u64::from(MAX_HOLD_MINUTES) * 60));
    }

    #[test]
    fn role_ids() {
        assert_eq!(parse_role_ids("").unwrap(), Vec::<u64>::new());
        assert_eq!(parse_role_ids("123456789012345678, 223456789012345678").unwrap(), vec![123456789012345678, 223456789012345678]);
        assert_eq!(parse_role_ids("<@&123456789012345678>;223456789012345678").unwrap(), vec![123456789012345678, 223456789012345678]);
        assert!(parse_role_ids("dispatchers").unwrap_err().contains("isn't a role ID"));
        assert!(parse_role_ids("12345").is_err());
        assert!(parse_role_ids("0000000000000000").is_err());
    }

    #[test]
    fn who_may_hold() {
        let allowed = [111_111_111_111_111_111u64];
        assert!(may_hold(true, &[], &[]), "a server manager always may");
        assert!(!may_hold(false, &[5], &[]), "with no roles listed, only managers");
        assert!(!may_hold(false, &[], &allowed));
        assert!(!may_hold(false, &[222_222_222_222_222_222], &allowed));
        assert!(may_hold(false, &[222_222_222_222_222_222, 111_111_111_111_111_111], &allowed));
    }

    fn tg(n: u32, label: &str) -> (u32, String) {
        (n, label.to_string())
    }

    #[test]
    fn a_hold_blocks_other_talkgroups_until_its_time_is_up() {
        let t = Instant::now();
        let mut h = HoldState::default();
        assert_eq!(h.check(8240, t), HoldCheck::Free);
        let (hold, replaced) = h.start(vec![tg(8240, "Fire dispatch")], "Sam".into(), t, Duration::from_secs(600));
        assert!(replaced.is_none());
        assert_eq!(h.check(8240, t), HoldCheck::Held);
        assert_eq!(h.check(4272, t), HoldCheck::Blocked);
        assert_eq!(h.active(t).unwrap().by, "Sam");
        // Time is up: calls play again, even before the timer has announced it.
        let later = t + Duration::from_secs(601);
        assert_eq!(h.check(4272, later), HoldCheck::Free);
        assert!(h.active(later).is_none());
        // The timer then ends it, once.
        assert_eq!(h.expire(hold.id, later).map(|x| x.talkgroups[0].0), Some(8240));
        assert!(h.expire(hold.id, later).is_none());
    }

    #[test]
    fn several_talkgroups_can_be_held_at_once() {
        let t = Instant::now();
        let mut h = HoldState::default();
        let (hold, _) = h.start(vec![tg(8240, "Fire Dispatch"), tg(8241, "Fire Tac")], "Sam".into(), t, Duration::from_secs(600));
        assert!(hold.holds(8240) && hold.holds(8241) && !hold.holds(4272));
        assert_eq!(h.check(8240, t), HoldCheck::Held);
        assert_eq!(h.check(8241, t), HoldCheck::Held);
        assert_eq!(h.check(4272, t), HoldCheck::Blocked);
        assert_eq!(hold.reason(), "on hold: only talkgroups 8240, 8241 are playing");
        assert_eq!(hold.names(), "Fire Dispatch (8240), Fire Tac (8241)");
        assert_eq!(hold.names_bold(), "**Fire Dispatch** (8240), **Fire Tac** (8241)");
        // A name that already has its number isn't given the number again.
        let (one, _) = h.start(vec![tg(4272, "pubdtrs 4272")], "Sam".into(), t, Duration::from_secs(60));
        assert_eq!(one.names(), "pubdtrs 4272");
        assert_eq!(one.reason(), "on hold: only talkgroup 4272 is playing");
    }

    #[test]
    fn skipped_calls_are_counted_until_the_hold_ends() {
        let t = Instant::now();
        let mut h = HoldState::default();
        assert!(h.skip(t).is_none(), "nothing is held, so nothing is skipped");
        let (hold, _) = h.start(vec![tg(8240, "Fire Dispatch")], "Sam".into(), t, Duration::from_secs(600));
        assert_eq!(hold.skipped_phrase(), "No calls");
        assert_eq!(h.skip(t).as_deref(), Some("on hold: only talkgroup 8240 is playing"));
        assert_eq!(h.active(t).unwrap().skipped_phrase(), "1 call");
        for _ in 0..11 {
            h.skip(t);
        }
        // Released: the count goes with it.
        let ended = h.release(t).unwrap();
        assert_eq!(ended.skipped, 12);
        assert_eq!(ended.skipped_phrase(), "12 calls");
        // After the time is up nothing more is counted.
        let (again, _) = h.start(vec![tg(1, "a")], "Sam".into(), t, Duration::from_secs(60));
        assert!(h.skip(t + Duration::from_secs(61)).is_none());
        assert_eq!(h.expire(again.id, t + Duration::from_secs(61)).unwrap().skipped, 0);
    }

    #[test]
    fn a_new_hold_replaces_the_old_one_and_reports_it() {
        let t = Instant::now();
        let mut h = HoldState::default();
        let (first, _) = h.start(vec![tg(1, "a")], "x".into(), t, Duration::from_secs(600));
        h.skip(t);
        h.skip(t);
        let (second, replaced) = h.start(vec![tg(2, "b")], "y".into(), t, Duration::from_secs(600));
        assert_ne!(first.id, second.id);
        let replaced = replaced.expect("the first hold was still in force");
        assert_eq!((replaced.id, replaced.skipped), (first.id, 2));
        assert_eq!(h.check(1, t), HoldCheck::Blocked);
        assert_eq!(h.check(2, t), HoldCheck::Held);
        // One whose time was up isn't reported as replaced.
        let (_, replaced) = h.start(vec![tg(3, "c")], "z".into(), t + Duration::from_secs(700), Duration::from_secs(60));
        assert!(replaced.is_none());
    }

    #[test]
    fn an_old_timer_cannot_end_a_newer_hold() {
        let t = Instant::now();
        let mut h = HoldState::default();
        let (first, _) = h.start(vec![tg(1, "a")], "x".into(), t, Duration::from_secs(60));
        let (second, _) = h.start(vec![tg(2, "b")], "y".into(), t, Duration::from_secs(3600));
        assert_ne!(first.id, second.id);
        // The first hold's timer goes off: the second hold stays.
        assert!(h.expire(first.id, t + Duration::from_secs(61)).is_none());
        assert_eq!(h.check(2, t + Duration::from_secs(61)), HoldCheck::Held);
        // Not due yet: the timer of the second hold changes nothing.
        assert!(h.expire(second.id, t + Duration::from_secs(10)).is_none());
    }

    #[test]
    fn a_hold_can_be_released_by_hand() {
        let t = Instant::now();
        let mut h = HoldState::default();
        assert!(h.release(t).is_none());
        let (hold, _) = h.start(vec![tg(8240, "Fire dispatch")], "Sam".into(), t, Duration::from_secs(600));
        assert_eq!(h.release(t).map(|x| x.talkgroups[0].0), Some(8240));
        assert_eq!(h.check(4272, t), HoldCheck::Free);
        // Its timer goes off later and finds nothing to announce.
        assert!(h.expire(hold.id, t + Duration::from_secs(601)).is_none());
        // A hold whose time was already up isn't "released": there was nothing in force.
        let (old, _) = h.start(vec![tg(1, "a")], "x".into(), t, Duration::from_secs(60));
        assert!(h.release(t + Duration::from_secs(61)).is_none());
        assert!(h.expire(old.id, t + Duration::from_secs(61)).is_none());
    }

    #[test]
    fn the_status_names_what_is_held() {
        let t = Instant::now();
        let mut h = HoldState::default();
        let (hold, _) = h.start(vec![tg(8240, "Fire Dispatch"), tg(8241, "Fire Tac")], "Sam".into(), t, Duration::from_secs(60));
        assert_eq!(hold.status(), "hold: Fire Dispatch, Fire Tac");
        let many: Vec<(u32, String)> = (1..=10).map(|n| (n, "a very long talkgroup name".to_string())).collect();
        let (long, _) = h.start(many, "Sam".into(), t, Duration::from_secs(60));
        let text = long.status();
        assert_eq!(text.chars().count(), 100);
        assert!(text.ends_with('\u{2026}'));
    }

    #[test]
    fn recent_talkgroups_are_suggested() {
        let mut r = Recent::new(3);
        r.note(4272, "Pueblo PD Dispatch");
        r.note(8240, "Fire Dispatch");
        r.note(4273, "Pueblo PD Tac");
        // Newest first.
        assert_eq!(r.find("", 10).iter().map(|x| x.0).collect::<Vec<_>>(), vec![4273, 8240, 4272]);
        // By the start of the number, or part of the name, in any case.
        assert_eq!(r.find("82", 10).iter().map(|x| x.0).collect::<Vec<_>>(), vec![8240]);
        assert_eq!(r.find("PUEBLO", 10).iter().map(|x| x.0).collect::<Vec<_>>(), vec![4273, 4272]);
        assert_eq!(r.find("pd", 1).len(), 1);
        // Heard again: moved to the front, not listed twice.
        r.note(4272, "Pueblo PD Dispatch");
        assert_eq!(r.find("", 10).iter().map(|x| x.0).collect::<Vec<_>>(), vec![4272, 4273, 8240]);
        // The oldest is forgotten past the limit.
        r.note(9999, "New");
        assert_eq!(r.find("", 10).len(), 3);
        assert!(r.label_of(8240).is_none());
        assert_eq!(r.label_of(9999), Some("New"));
    }

    #[test]
    fn suggestions_fit_discords_list() {
        assert_eq!(choice_name(8240, "Fire Dispatch"), "8240 · Fire Dispatch");
        assert_eq!(choice_name(8240, "pubdtrs 8240"), "pubdtrs 8240");
        assert_eq!(choice_name(1, &"x".repeat(300)).chars().count(), 100);
    }

    #[test]
    fn what_was_typed_names_a_talkgroup() {
        let mut r = Recent::new(10);
        r.note(8240, "Fire Dispatch");
        r.note(4272, "Pueblo PD Dispatch");
        r.note(4273, "Pueblo PD Tac");
        assert_eq!(parse_hold_target("8240", &r), Ok(8240));
        assert_eq!(parse_hold_target("  9001 ", &r), Ok(9001), "a number needn't have been heard");
        assert_eq!(parse_hold_target("8240 · Fire Dispatch", &r), Ok(8240));
        assert_eq!(parse_hold_target("4272 Pueblo PD Dispatch", &r), Ok(4272));
        assert_eq!(parse_hold_target("fire dispatch", &r), Ok(8240));
        assert!(parse_hold_target("pueblo", &r).unwrap_err().contains("More than one"));
        assert!(parse_hold_target("nothing like it", &r).unwrap_err().contains("heard lately"));
        assert!(parse_hold_target("", &r).is_err());
        assert!(parse_hold_target("0", &r).is_err());
        assert!(parse_hold_target("-5", &r).is_err());
    }

    #[test]
    fn several_talkgroups_can_be_typed() {
        let mut r = Recent::new(10);
        r.note(8240, "Fire Dispatch");
        r.note(8241, "Fire Tac");
        r.note(4272, "Pueblo PD Dispatch");
        assert_eq!(parse_hold_targets("8240", &r), Ok(vec![8240]));
        assert_eq!(parse_hold_targets("8240, 8241", &r), Ok(vec![8240, 8241]));
        assert_eq!(parse_hold_targets("8240,8241;4272", &r), Ok(vec![8240, 8241, 4272]));
        assert_eq!(parse_hold_targets("8240 · Fire Dispatch, fire tac", &r), Ok(vec![8240, 8241]));
        assert_eq!(parse_hold_targets("8240, 8240", &r), Ok(vec![8240]), "the same one twice counts once");
        assert_eq!(parse_hold_targets(" 8240 ,, 8241 ", &r), Ok(vec![8240, 8241]));
        assert!(parse_hold_targets("", &r).is_err());
        assert!(parse_hold_targets(" , ", &r).is_err());
        assert!(parse_hold_targets("8240, nothing like it", &r).unwrap_err().contains("heard lately"));
        let eleven = (1..=11).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        assert!(parse_hold_targets(&eleven, &r).unwrap_err().contains("up to 10"));
        let ten = (1..=10).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        assert_eq!(parse_hold_targets(&ten, &r).unwrap().len(), 10);
    }

    #[test]
    fn suggestions_continue_after_a_comma() {
        let mut r = Recent::new(10);
        r.note(4272, "Pueblo PD Dispatch");
        r.note(8241, "Fire Tac");
        r.note(8240, "Fire Dispatch");
        // Nothing named yet: what fills in is the number alone.
        let first = suggest_choices("82", &r, 25);
        assert_eq!(first, vec![("8240 · Fire Dispatch".to_string(), "8240".to_string()), ("8241 · Fire Tac".to_string(), "8241".to_string())]);
        // After a comma: the ones named stay, and aren't offered again.
        let next = suggest_choices("8240, ", &r, 25);
        let values: Vec<&str> = next.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(values, vec!["8240,8241", "8240,4272"]);
        assert!(next[0].0.starts_with("8240, 8241"));
        // What was picked before is read back from its name too.
        let again = suggest_choices("8240 · Fire Dispatch, fire", &r, 25);
        assert_eq!(again.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(), vec!["8240,8241"]);
        // Every value can be typed back in and means the same talkgroups.
        for (_, v) in &next {
            assert!(parse_hold_targets(v, &r).is_ok());
        }
        // Nothing is offered past the limit, and lists fit Discord.
        let ten = (1..=10).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        assert!(suggest_choices(&format!("{ten}, "), &r, 25).is_empty());
        assert!(suggest_choices("8240, ", &r, 25).iter().all(|(n, v)| n.chars().count() <= 100 && v.len() <= 100));
    }
    #[test]
    fn mute_lengths() {
        assert_eq!(mute_length(None, 60), Duration::from_secs(3600));
        assert_eq!(mute_length(Some(5), 60), Duration::from_secs(300));
        assert_eq!(mute_length(Some(0), 60), Duration::from_secs(60));
        assert_eq!(mute_length(Some(100_000), 60), Duration::from_secs(u64::from(MAX_MUTE_MINUTES) * 60));
        assert_eq!(mute_length(None, 100_000), Duration::from_secs(u64::from(MAX_MUTE_MINUTES) * 60));
    }

    #[test]
    fn a_muted_talkgroup_is_skipped_until_its_time_is_up() {
        let t = Instant::now();
        let mut m = MuteState::default();
        assert!(m.skip(4308, t).is_none());
        let started = m.start(vec![tg(4308, "Noisy"), tg(4309, "Other")], "Sam", t, Duration::from_secs(600)).unwrap();
        assert_eq!(started.len(), 2);
        assert!(m.is_muted(4308, t) && m.is_muted(4309, t) && !m.is_muted(4272, t));
        assert_eq!(m.skip(4308, t).as_deref(), Some("muted: talkgroup 4308"));
        assert!(m.skip(4272, t).is_none(), "others play");
        m.skip(4308, t);
        // Time is up: the call plays again even before anything has removed the mute.
        let later = t + Duration::from_secs(601);
        assert!(!m.is_muted(4308, later));
        assert!(m.skip(4308, later).is_none());
        assert!(m.active(later).is_empty());
        // The timer then takes them away, with their counts.
        let gone = m.expire_due(later);
        assert_eq!(gone.iter().map(|x| (x.talkgroup, x.skipped)).collect::<Vec<_>>(), vec![(4308, 2), (4309, 0)]);
        assert!(m.expire_due(later).is_empty());
    }

    #[test]
    fn muting_again_starts_over_and_keeps_the_count() {
        let t = Instant::now();
        let mut m = MuteState::default();
        m.start(vec![tg(1, "a")], "Sam", t, Duration::from_secs(60)).unwrap();
        m.skip(1, t);
        m.skip(1, t);
        let t2 = t + Duration::from_secs(30);
        let again = m.start(vec![tg(1, "a2")], "Kim", t2, Duration::from_secs(600)).unwrap();
        assert_eq!((again[0].skipped, again[0].by.as_str(), again[0].label.as_str()), (2, "Kim", "a2"));
        // The first timer goes off: it is not yet due, so the mute stays.
        assert!(m.expire_due(t + Duration::from_secs(61)).is_empty());
        assert!(m.is_muted(1, t + Duration::from_secs(61)));
        // One that had run out and was muted again starts at zero.
        let t3 = t2 + Duration::from_secs(700);
        let fresh = m.start(vec![tg(1, "a")], "Sam", t3, Duration::from_secs(60)).unwrap();
        assert_eq!(fresh[0].skipped, 0);
    }

    #[test]
    fn unmuting_takes_away_what_was_asked() {
        let t = Instant::now();
        let mut m = MuteState::default();
        m.start(vec![tg(1, "a"), tg(2, "b"), tg(3, "c")], "Sam", t, Duration::from_secs(60)).unwrap();
        m.skip(2, t);
        let gone = m.remove(&[2, 99], t);
        assert_eq!(gone.iter().map(|x| (x.talkgroup, x.skipped)).collect::<Vec<_>>(), vec![(2, 1)]);
        assert!(!m.is_muted(2, t) && m.is_muted(1, t));
        assert_eq!(m.clear(t).len(), 2);
        assert!(m.active(t).is_empty());
        assert!(m.clear(t).is_empty());
        // Ones whose time was already up aren't reported as unmuted.
        m.start(vec![tg(5, "e")], "Sam", t, Duration::from_secs(60)).unwrap();
        assert!(m.remove(&[5], t + Duration::from_secs(61)).is_empty());
    }

    #[test]
    fn only_so_many_can_be_muted() {
        let t = Instant::now();
        let mut m = MuteState::default();
        let all: Vec<(u32, String)> = (1..=MAX_MUTED as u32).map(|n| tg(n, "x")).collect();
        m.start(all, "Sam", t, Duration::from_secs(60)).unwrap();
        let err = m.start(vec![tg(1000, "y")], "Sam", t, Duration::from_secs(60)).unwrap_err();
        assert!(err.contains("25") && err.contains("/unmute"), "{err}");
        assert!(!m.is_muted(1000, t), "nothing changed");
        // One already muted can be muted again at the limit, and room opens as mutes run out.
        assert!(m.start(vec![tg(1, "x")], "Kim", t, Duration::from_secs(120)).is_ok());
        let later = t + Duration::from_secs(61);
        assert_eq!(m.active(later).len(), 1, "only the one that was muted again is still in force");
        assert!(m.start(vec![tg(1000, "y")], "Sam", later, Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn a_hold_comes_before_a_mute() {
        let t = Instant::now();
        let mut hold = HoldState::default();
        let mut mutes = MuteState::default();
        mutes.start(vec![tg(4308, "Noisy"), tg(4272, "Main")], "Sam", t, Duration::from_secs(600)).unwrap();
        // No hold: muted talkgroups are skipped, and counted as mutes.
        assert_eq!(screen(&mut hold, &mut mutes, 4308, t), Screen::Skip("muted: talkgroup 4308".into()));
        assert_eq!(screen(&mut hold, &mut mutes, 9999, t), Screen::Play);
        // A hold on a muted talkgroup lets it through; the mute stays for afterwards.
        hold.start(vec![tg(4308, "Noisy")], "Sam".into(), t, Duration::from_secs(60));
        assert_eq!(screen(&mut hold, &mut mutes, 4308, t), Screen::Held);
        // Other talkgroups are skipped by the hold, and counted there, whether muted or not.
        assert!(matches!(screen(&mut hold, &mut mutes, 4272, t), Screen::Skip(why) if why.starts_with("on hold")));
        assert!(matches!(screen(&mut hold, &mut mutes, 9999, t), Screen::Skip(why) if why.starts_with("on hold")));
        assert_eq!(hold.active(t).unwrap().skipped, 2);
        assert_eq!(mutes.active(t).iter().map(|m| m.skipped).sum::<u32>(), 1, "only the first call was a mute's");
        // The hold ends: the mute applies again.
        let later = t + Duration::from_secs(61);
        assert_eq!(screen(&mut hold, &mut mutes, 4308, later), Screen::Skip("muted: talkgroup 4308".into()));
    }

    #[test]
    fn mutes_read_well_in_messages() {
        let t = Instant::now();
        let mut m = MuteState::default();
        m.start(vec![tg(4308, "Noisy Tac"), tg(4309, "pubdtrs 4309")], "Sam", t, Duration::from_secs(60)).unwrap();
        let list = m.active(t);
        assert_eq!(mute_names(&list, false), "Noisy Tac (4308), pubdtrs 4309");
        assert_eq!(mute_names(&list, true), "**Noisy Tac** (4308), **pubdtrs 4309**");
        assert_eq!(mute_summary(&list), "No calls");
        m.skip(4308, t);
        assert_eq!(mute_summary(&m.active(t)), "1 call (4308 1, 4309 0)");
        m.skip(4308, t);
        m.skip(4309, t);
        assert_eq!(mute_summary(&m.active(t)), "3 calls (4308 2, 4309 1)");
        assert_eq!(mute_summary(&m.active(t)[..1]), "2 calls");
    }

    #[test]
    fn unmuting_can_pick_from_what_is_muted() {
        // The list under /unmute is built from the muted talkgroups, and reads the same as the one under /hold.
        let t = Instant::now();
        let mut m = MuteState::default();
        m.start(vec![tg(4308, "Noisy Tac"), tg(4309, "Bad Repeater"), tg(4310, "Other")], "Sam", t, Duration::from_secs(60)).unwrap();
        let mut r = Recent::new(MAX_MUTED);
        for x in m.active(t).iter().rev() {
            r.note(x.talkgroup, &x.label);
        }
        let all = suggest_choices("", &r, 25);
        assert_eq!(all.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(), vec!["4308", "4309", "4310"]);
        let next = suggest_choices("4308, bad", &r, 25);
        assert_eq!(next.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(), vec!["4308,4309"]);
        assert_eq!(parse_hold_targets("4308, bad repeater", &r), Ok(vec![4308, 4309]));
    }

    #[test]
    fn the_whole_stream_is_skipped_until_its_time_is_up() {
        let t = Instant::now();
        let mut hold = HoldState::default();
        let mut mutes = MuteState::default();
        assert_eq!(screen(&mut hold, &mut mutes, 4308, t), Screen::Play);
        let m = mutes.start_stream("Sam", t, Duration::from_secs(600));
        assert_eq!((m.by.as_str(), m.skipped), ("Sam", 0));
        assert_eq!(screen(&mut hold, &mut mutes, 4308, t), Screen::Skip("muted: the whole stream".into()));
        assert_eq!(screen(&mut hold, &mut mutes, 9999, t), Screen::Skip("muted: the whole stream".into()));
        assert_eq!(mutes.stream_active(t).map(|m| m.skipped), Some(2));
        // Time is up: calls play again even before anything has removed it.
        let later = t + Duration::from_secs(601);
        assert_eq!(mutes.stream_active(later), None);
        assert_eq!(screen(&mut hold, &mut mutes, 4308, later), Screen::Play);
        assert_eq!(mutes.expire_stream(t + Duration::from_secs(10)), None, "not yet due");
        assert_eq!(mutes.expire_stream(later).map(|m| m.skipped), Some(2));
        assert_eq!(mutes.expire_stream(later), None, "only once");
    }

    #[test]
    fn muting_the_stream_again_starts_over_and_keeps_the_count() {
        let t = Instant::now();
        let mut mutes = MuteState::default();
        mutes.start_stream("Sam", t, Duration::from_secs(60));
        mutes.skip_stream(t);
        let again = mutes.start_stream("Kim", t + Duration::from_secs(30), Duration::from_secs(60));
        assert_eq!((again.by.as_str(), again.skipped), ("Kim", 1));
        assert_eq!(again.until, t + Duration::from_secs(90));
        // The first timer goes off while the second mute is in force: nothing is taken away.
        assert_eq!(mutes.expire_stream(t + Duration::from_secs(61)), None);
        assert!(mutes.stream_active(t + Duration::from_secs(61)).is_some());
        // One that had run out and was muted again starts at zero.
        let fresh = mutes.start_stream("Kim", t + Duration::from_secs(200), Duration::from_secs(60));
        assert_eq!(fresh.skipped, 0);
    }

    #[test]
    fn unmuting_the_stream_reports_only_what_was_in_force() {
        let t = Instant::now();
        let mut mutes = MuteState::default();
        assert_eq!(mutes.clear_stream(t), None);
        mutes.start_stream("Sam", t, Duration::from_secs(60));
        mutes.skip_stream(t);
        assert_eq!(mutes.clear_stream(t + Duration::from_secs(5)).map(|m| m.skipped), Some(1));
        assert_eq!(mutes.stream_active(t), None);
        // Ones whose time was already up aren't reported as unmuted.
        mutes.start_stream("Sam", t, Duration::from_secs(60));
        assert_eq!(mutes.clear_stream(t + Duration::from_secs(61)), None);
        // The talkgroup mutes are separate: clearing one leaves the other.
        mutes.start(vec![tg(4308, "Noisy")], "Sam", t, Duration::from_secs(60)).unwrap();
        mutes.start_stream("Sam", t, Duration::from_secs(60));
        mutes.clear_stream(t);
        assert!(mutes.is_muted(4308, t));
        mutes.start_stream("Sam", t, Duration::from_secs(60));
        mutes.clear(t);
        assert!(mutes.stream_active(t).is_some(), "clear() is for talkgroups; the stream has its own");
    }

    #[test]
    fn a_stream_mute_comes_before_a_hold() {
        let t = Instant::now();
        let mut hold = HoldState::default();
        let mut mutes = MuteState::default();
        hold.start(vec![tg(4272, "Main")], "Sam".into(), t, Duration::from_secs(600));
        assert_eq!(screen(&mut hold, &mut mutes, 4272, t), Screen::Held);
        mutes.start_stream("Sam", t, Duration::from_secs(300));
        // Even the held talkgroup is skipped, and counted on the stream mute, not on the hold.
        assert_eq!(screen(&mut hold, &mut mutes, 4272, t), Screen::Skip("muted: the whole stream".into()));
        assert_eq!(screen(&mut hold, &mut mutes, 9999, t), Screen::Skip("muted: the whole stream".into()));
        assert_eq!(mutes.stream_active(t).map(|m| m.skipped), Some(2));
        assert_eq!(hold.active(t).map(|h| h.skipped), Some(0));
        // The stream mute ends while the hold still lasts: the hold applies again.
        let later = t + Duration::from_secs(301);
        assert_eq!(screen(&mut hold, &mut mutes, 4272, later), Screen::Held);
        assert!(matches!(screen(&mut hold, &mut mutes, 9999, later), Screen::Skip(why) if why.starts_with("on hold")));
    }

    #[test]
    fn the_word_for_the_whole_stream_is_found_under_unmute() {
        assert_eq!(split_stream_word("stream"), (true, String::new()));
        assert_eq!(split_stream_word("  The Whole Stream "), (true, String::new()));
        assert_eq!(split_stream_word("4308, stream"), (true, "4308".to_string()));
        assert_eq!(split_stream_word("stream,4308,4309"), (true, "4308,4309".to_string()));
        assert_eq!(split_stream_word("4308, Bad Repeater"), (false, "4308,Bad Repeater".to_string()));
        assert_eq!(split_stream_word(""), (false, String::new()));
    }
}
