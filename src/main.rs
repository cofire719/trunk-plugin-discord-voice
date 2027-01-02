//! discord-voice: a Trunk Recorder Pro plugin that plays radio calls into Discord voice channels.
//!
//! Each stream is a Discord bot of the user's own, sitting in one voice channel. Every call that
//! matches the stream's system and talkgroups is gathered whole, then played into the channel when
//! it ends, one call at a time, in the order the calls ended (calls on priority talkgroups go ahead of the rest).

mod logic;
mod stream;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use trunk_recorder_plugin::filter::Talkgroups;
use trunk_recorder_plugin::{
    AudioChunk, CallInfo, ConcludedCall, Endpoint, EndpointState, Host, Manifest, Metrics, NoConfig, Outcome, Plugin, Setup, State, TalkgroupFilter, Topic,
};

use stream::{Cmd, Event, Link, LinkState, StreamConfig as LinkConfig};

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
struct Config {
    /// Streams
    ///
    /// Each plays calls into one Discord voice channel, with a bot of its own. A Discord bot can sit in only one voice channel
    /// per server, so a second channel needs a second stream with a second bot.
    streams: Vec<StreamConfig>,
}

/// Stream
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase", default)]
#[schemars(extend("x-title" = "name", "x-summary" = ["{system|every system}"]))]
struct StreamConfig {
    /// On
    ///
    /// Off: the stream stays here, set up or half set up, but doesn't connect or play.
    enabled: bool,
    /// Name
    ///
    /// What the status and log call it. Empty: "Stream 1", "Stream 2" and so on.
    name: String,
    /// System
    ///
    /// "Every system" plays all of them.
    #[schemars(extend("x-system" = true))]
    system: String,
    #[serde(flatten)]
    talkgroups: Talkgroups,
    /// Bot token
    ///
    /// From the Bot page of your app at discord.com/developers/applications (Reset Token). Anyone with it can act as the bot, so keep
    /// it private. It's kept in the recorder's settings and never shown in its log.
    #[schemars(extend("x-secret" = true))]
    bot_token: String,
    /// Voice channel ID
    ///
    /// In Discord, turn on Developer Mode (Settings, Advanced), then press and hold the voice channel and choose Copy Channel ID.
    /// Pasting the channel's link works too.
    channel_id: String,
    /// Volume, percent
    ///
    /// 100 is the loudness that "Even out the loudness" (below) aims for, or as recorded if that is off. Loud moments are eased
    /// towards the limit rather than cut off. Up to 400.
    #[schemars(range(min = 10, max = 400))]
    volume: u32,
    /// Even out the loudness
    ///
    /// On: each call is brought to about the same loudness before the volume applies, so quiet calls aren't lost and loud ones don't
    /// jump out. Radio audio is often quiet as recorded. If you raised Volume to make up for that, lower it back towards 100.
    level_calls: bool,
    /// Max wait, seconds
    ///
    /// Calls play one at a time, after they end. One that has waited longer than this for its turn is dropped rather than played late.
    #[schemars(range(min = 1, max = 300))]
    max_wait_s: u32,
    /// Priority talkgroups
    ///
    /// Talkgroup numbers, separated by commas. When calls are waiting for their turn, a call on one of these plays ahead of the
    /// others. A call that is already playing is never cut off. Empty: no priority.
    priority_talkgroups: String,
    /// Only play when someone is listening
    ///
    /// On: calls are dropped while nobody else is in the voice channel, so the bot doesn't build up a backlog to play to an empty room.
    only_when_listening: bool,
    /// Show the talkgroup in the bot's status
    ///
    /// On: while a call plays, the bot's status in Discord says "Playing" and the talkgroup's name. While talkgroups are held and nothing
    /// is playing, it says "hold:" and their names.
    show_playing: bool,
    /// Let people in Discord hold a talkgroup
    ///
    /// On: the bot adds three commands to the server. /hold plays only the talkgroups you name, one or up to 10, for a while (it ends by itself), /release goes back to
    /// every call, and /held shows what is held, and how many calls it has skipped. The bot must have been invited with the "applications.commands" scope (see the README);
    /// if it wasn't, the log says so and calls play as usual.
    hold_commands: bool,
    /// Who can hold or mute
    ///
    /// Role IDs, separated by commas. People with one of these roles can use /hold, /release, /mute, /mutestream and /unmute, and so can anyone who
    /// can manage the server. Empty: only people who can manage the server.
    hold_roles: String,
    /// Hold length, minutes
    ///
    /// How long /hold lasts when nobody says. It ends by itself, or sooner with /release. Up to 240.
    #[schemars(range(min = 1, max = 240))]
    hold_minutes: u32,
    /// Let people in Discord mute talkgroups
    ///
    /// On: the bot adds four commands to the server. /mute skips the talkgroups you name, one or up to 10, for a while (it ends by itself),
    /// /mutestream skips every call for a while, /unmute plays them again (with nothing chosen, everything), and /muted shows what is muted, and
    /// how many calls it has skipped. Use it for a talkgroup that talks too much or has interference. A /hold comes before a talkgroup mute: a
    /// held talkgroup plays even if it is muted. Muting the whole stream comes before a hold. The bot must have been invited with the
    /// "applications.commands" scope (see the README); if it wasn't, the log says so and calls play as usual.
    mute_commands: bool,
    /// Mute length, minutes
    ///
    /// How long /mute and /mutestream last when nobody says. They end by themselves, or sooner with /unmute. Up to 1440 (a day).
    #[schemars(range(min = 1, max = 1440))]
    mute_minutes: u32,
}

impl Default for StreamConfig {
    fn default() -> Self {
        StreamConfig {
            enabled: true,
            name: String::new(),
            system: String::new(),
            talkgroups: Talkgroups::default(),
            bot_token: String::new(),
            channel_id: String::new(),
            volume: 100,
            level_calls: true,
            max_wait_s: 30,
            priority_talkgroups: String::new(),
            only_when_listening: true,
            show_playing: true,
            hold_commands: false,
            hold_roles: String::new(),
            hold_minutes: 30,
            mute_commands: false,
            mute_minutes: 60,
        }
    }
}

/// Which calls go to a stream.
struct Route {
    system: String,
    filter: TalkgroupFilter,
    /// Talkgroups whose calls play ahead of the others.
    priority: Vec<u32>,
}

/// A stream, checked and ready to connect.
struct Planned {
    name: String,
    system: String,
    filter: TalkgroupFilter,
    priority: Vec<u32>,
    link: LinkConfig,
}

struct Plan {
    streams: Vec<Planned>,
    /// Streams switched off.
    off: usize,
    /// Streams still missing their bot token or voice channel: left out, so the others can run.
    unfinished: Vec<String>,
}

/// Checks the settings: what to connect, or what to fix.
fn plan(c: &Config, systems: &[String]) -> Result<Plan, String> {
    let mut streams: Vec<Planned> = Vec::new();
    let mut off = 0;
    let mut unfinished: Vec<String> = Vec::new();
    for (i, s) in c.streams.iter().enumerate() {
        let name = if s.name.trim().is_empty() { format!("Stream {}", i + 1) } else { s.name.trim().to_string() };
        if !s.enabled {
            off += 1;
            continue;
        }
        // Added but not finished (no token or no channel yet): left out, rather than stopping the streams that work.
        if s.bot_token.trim().is_empty() || s.channel_id.trim().is_empty() {
            unfinished.push(name);
            continue;
        }
        // An empty system is Pro's "Every system".
        if !s.system.trim().is_empty() && !systems.iter().any(|n| n == s.system.trim()) {
            return Err(format!("{name}: the recorder has no system named '{}'.", s.system.trim()));
        }
        let token = logic::clean_token(&s.bot_token).map_err(|e| format!("{name}: {e}."))?;
        let channel = logic::parse_channel_id(&s.channel_id).map_err(|e| format!("{name}: {e}."))?;
        if streams.iter().any(|p| p.link.token == token) {
            return Err(format!(
                "{name}: another stream uses the same bot token. A bot can sit in only one voice channel per server, so each stream needs a bot of its own."
            ));
        }
        let filter = s.talkgroups.filter_for(&name)?;
        let priority = logic::parse_talkgroups(&s.priority_talkgroups).map_err(|e| format!("{name}: priority talkgroups: {e}."))?;
        let hold_roles = logic::parse_role_ids(&s.hold_roles).map_err(|e| format!("{name}: who can hold or mute: {e}."))?;
        streams.push(Planned {
            name,
            system: s.system.trim().to_string(),
            filter,
            priority,
            link: LinkConfig {
                token,
                channel,
                gain: logic::gain_from_percent(s.volume),
                max_wait: Duration::from_secs(u64::from(s.max_wait_s.clamp(1, 300))),
                skip_empty: s.only_when_listening,
                show_playing: s.show_playing,
                level: s.level_calls,
                commands: s.hold_commands,
                hold_roles,
                hold_minutes: s.hold_minutes.clamp(1, logic::MAX_HOLD_MINUTES),
                mute_commands: s.mute_commands,
                mute_minutes: s.mute_minutes.clamp(1, logic::MAX_MUTE_MINUTES),
            },
        });
    }
    if streams.is_empty() {
        return Err(match unfinished.first() {
            Some(name) => format!("{name}: add the bot's token and the voice channel to play into."),
            None => "Add a stream: a bot token and the voice channel to play into.".into(),
        });
    }
    Ok(Plan { streams, off, unfinished })
}

/// What each stream is doing, shown next to the plugin.
struct Board {
    streams: Vec<Entry>,
    shown: String,
    off: usize,
    /// Streams left out for want of a token or channel.
    unfinished: usize,
    /// Calls on their streams, from their start until they're reported to the recorder.
    pending: HashMap<u32, Pending>,
}

struct Entry {
    name: String,
    state: LinkState,
    heard: u64,
    played: u64,
    dropped: u64,
    /// When a call last started playing (seconds since 1970), and how long calls wait for their turn, in ms, smoothed.
    last_ok: Option<f64>,
    delay_ms: Option<f64>,
    last_error: Option<(f64, String)>,
}

/// A call on its streams, from its start until it's reported.
struct Pending {
    /// Its recording, once the recorder has concluded it.
    path: Option<String>,
    /// Streams that haven't finished with it.
    waiting: Vec<usize>,
    /// How it went on each stream that's finished with it: the outcome, and why.
    done: Vec<(Outcome, String)>,
    /// When it started, or a stream last finished with it.
    touched: Instant,
}

/// A call that never got a recording is forgotten this long after its streams are done with it.
const UNRECORDED_KEPT: Duration = Duration::from_secs(600);

/// One report for a call, from how it went on each stream: failed if it failed on any, played
/// if it was played on any other, skipped otherwise.
fn combine(done: &[(Outcome, String)]) -> (Outcome, String) {
    let outcome = if done.iter().any(|d| d.0 == Outcome::Failed) {
        Outcome::Failed
    } else if done.iter().any(|d| d.0 == Outcome::Ok) {
        Outcome::Ok
    } else {
        Outcome::Skipped
    };
    let why: Vec<&str> = done.iter().filter(|d| d.0 == outcome && !d.1.is_empty()).map(|d| d.1.as_str()).collect();
    (outcome, why.join("; "))
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Board {
    fn line(e: &Entry) -> String {
        let doing = match &e.state {
            LinkState::Connecting => "connecting to Discord".to_string(),
            LinkState::Joining => "joining the voice channel".to_string(),
            LinkState::Online => "in the voice channel".to_string(),
            LinkState::Down(why) | LinkState::Refused(why) => why.clone(),
        };
        let mut counts = Vec::new();
        for (n, what) in [(e.heard, "heard"), (e.played, "played"), (e.dropped, "dropped")] {
            if n > 0 {
                counts.push(format!("{n} {what}"));
            }
        }
        let counts = if counts.is_empty() { String::new() } else { format!(" · {}", counts.join(" · ")) };
        format!("{}: {doing}{counts}", e.name)
    }

    /// Shows the status, when it changed.
    fn publish(&mut self, host: &Host) {
        let state = if self.streams.iter().any(|e| matches!(e.state, LinkState::Refused(_))) {
            State::Error
        } else if self.streams.iter().any(|e| matches!(e.state, LinkState::Down(_))) {
            State::Warning
        } else {
            State::Ok
        };
        let mut text = self.streams.iter().map(Board::line).collect::<Vec<_>>().join("; ");
        if self.off > 0 {
            let off = if self.off == 1 { "1 stream off".to_string() } else { format!("{} streams off", self.off) };
            text = if text.is_empty() { "All streams are off".to_string() } else { format!("{text}; {off}") };
        }
        if self.unfinished > 0 {
            let n = if self.unfinished == 1 {
                "1 stream not set up (needs a bot token and a voice channel)".to_string()
            } else {
                format!("{} streams not set up (need a bot token and a voice channel)", self.unfinished)
            };
            text = if text.is_empty() { n } else { format!("{text}; {n}") };
        }
        if text != self.shown {
            self.shown = text.clone();
            host.status(state, text);
            host.metrics(&self.metrics());
        }
    }

    /// What the recorder's plugin card shows besides the status.
    fn metrics(&self) -> Metrics {
        let endpoints = self
            .streams
            .iter()
            .map(|e| Endpoint {
                name: format!("Discord: {}", e.name),
                state: match e.state {
                    LinkState::Online => EndpointState::Up,
                    LinkState::Down(_) | LinkState::Refused(_) => EndpointState::Down,
                    _ => EndpointState::Unknown,
                },
                ..Default::default()
            })
            .collect();
        let delays: Vec<f64> = self.streams.iter().filter_map(|e| e.delay_ms).collect();
        let last_error = self.streams.iter().filter_map(|e| e.last_error.clone()).max_by(|a, b| a.0.total_cmp(&b.0));
        let mut m = Metrics {
            endpoints,
            latency_ms: (!delays.is_empty()).then(|| delays.iter().sum::<f64>() / delays.len() as f64),
            last_ok: self.streams.iter().filter_map(|e| e.last_ok).max_by(f64::total_cmp),
            last_error: last_error.as_ref().map(|x| x.0),
            last_error_text: last_error.map(|x| x.1).unwrap_or_default(),
            ..Default::default()
        };
        let sum = |f: fn(&Entry) -> u64| self.streams.iter().map(f).sum::<u64>();
        m.extra.insert("calls heard".into(), sum(|e| e.heard).into());
        m.extra.insert("calls played".into(), sum(|e| e.played).into());
        m.extra.insert("calls dropped".into(), sum(|e| e.dropped).into());
        m
    }

    /// A stream is done with a call, one way or another.
    fn finish(&mut self, host: &Host, call: u32, stream: usize, outcome: Outcome, why: String) {
        if let Some(p) = self.pending.get_mut(&call) {
            p.waiting.retain(|&s| s != stream);
            p.done.push((outcome, why));
            p.touched = Instant::now();
        }
        self.settle(host, call);
    }

    /// Reports a call once its recording is known and every stream is done with it.
    fn settle(&mut self, host: &Host, call: u32) {
        let ready = self.pending.get(&call).is_some_and(|p| p.path.is_some() && p.waiting.is_empty());
        if ready {
            let p = self.pending.remove(&call).expect("checked");
            Board::report(host, &p);
        }
        // Calls that were never recorded have nothing to report against.
        self.pending.retain(|_, p| p.path.is_some() || !p.waiting.is_empty() || p.touched.elapsed() < UNRECORDED_KEPT);
    }

    /// The call's one result for the recorder: it has a recording.
    fn report(host: &Host, p: &Pending) {
        let (outcome, why) = combine(&p.done);
        host.call_result(p.path.as_deref().expect("recorded"), outcome, why, "");
    }
}

/// What a stream reports, put on the board: `i` is its place there.
fn reporter(i: usize, host: &Host, board: &Arc<Mutex<Board>>) -> stream::Report {
    let (h, b) = (host.clone(), board.clone());
    Arc::new(move |event: Event| {
        let mut b = b.lock().unwrap();
        let e = &mut b.streams[i];
        match event {
            Event::State(state) => {
                if e.state != state {
                    match &state {
                        LinkState::Online => h.info(format!("{}: in the voice channel, ready to play", e.name)),
                        LinkState::Down(why) | LinkState::Refused(why) => h.warn(format!("{}: {why}", e.name)),
                        _ => {}
                    }
                    e.state = state;
                }
            }
            Event::Info(text) => h.info(format!("{}: {text}", e.name)),
            Event::Played { call, waited } => {
                e.played += 1;
                e.last_ok = Some(unix_now());
                let ms = waited.as_secs_f64() * 1000.0;
                e.delay_ms = Some(e.delay_ms.map_or(ms, |d| d * 0.8 + ms * 0.2));
                b.finish(&h, call, i, Outcome::Ok, String::new());
            }
            Event::Dropped { call, why } => {
                e.dropped += 1;
                e.last_error = Some((unix_now(), why.clone()));
                h.warn(format!("{}: {why}", e.name));
                b.finish(&h, call, i, Outcome::Failed, why);
            }
            Event::Skipped { call, why } => b.finish(&h, call, i, Outcome::Skipped, why),
        }
        b.publish(&h);
    })
}

struct DiscordVoice {
    host: Host,
    board: Arc<Mutex<Board>>,
    routes: Vec<Route>,
    links: Vec<Link>,
    /// Calls being gathered, and the streams they go to.
    calls: HashMap<u32, Vec<usize>>,
    /// Calls that just ended, so audio arriving after the end isn't taken for a new call.
    ended: VecDeque<u32>,
}

impl DiscordVoice {
    fn streams_for(&self, short_name: &str, talkgroup: u32) -> Vec<usize> {
        self.routes
            .iter()
            .enumerate()
            .filter(|(_, r)| (r.system.is_empty() || r.system == short_name) && (r.filter.is_empty() || r.filter.passes(talkgroup)))
            .map(|(i, _)| i)
            .collect()
    }

    /// A call starts on these streams.
    fn begin(&mut self, call: u32, short_name: &str, talkgroup: u32, tag: &str, streams: Vec<usize>) {
        let label = if tag.trim().is_empty() { format!("{short_name} {talkgroup}") } else { tag.trim().to_string() };
        self.board.lock().unwrap().pending.insert(call, Pending { path: None, waiting: streams.clone(), done: Vec::new(), touched: Instant::now() });
        let mut stopped = Vec::new();
        for &s in &streams {
            let priority = self.routes[s].priority.contains(&talkgroup);
            if !self.links[s].send(Cmd::Start { call, label: label.clone(), priority, talkgroup }) {
                stopped.push(s);
            }
        }
        if !stopped.is_empty() {
            let mut b = self.board.lock().unwrap();
            for s in stopped {
                b.finish(&self.host, call, s, Outcome::Failed, "the stream had stopped".into());
            }
        }
        self.calls.insert(call, streams);
    }

    fn remember_ended(&mut self, call: u32) {
        self.ended.push_back(call);
        if self.ended.len() > 64 {
            self.ended.pop_front();
        }
    }
}

impl Plugin for DiscordVoice {
    type Config = Config;
    type SystemConfig = NoConfig;

    fn manifest() -> Manifest {
        Manifest {
            name: "Discord Voice".into(),
            subscribe: vec![Topic::CallStart, Topic::Audio, Topic::CallEnd, Topic::CallConcluded],
            ..trunk_recorder_plugin::manifest!()
        }
    }

    fn start(host: Host, setup: Setup<Config, NoConfig>) -> Result<Self, String> {
        let systems: Vec<String> = setup.systems.iter().map(|s| s.short_name.clone()).collect();
        let Plan { streams: planned, off, unfinished } = plan(&setup.config, &systems)?;
        let board = Arc::new(Mutex::new(Board {
            streams: planned
                .iter()
                .map(|p| Entry {
                    name: p.name.clone(),
                    state: LinkState::Connecting,
                    heard: 0,
                    played: 0,
                    dropped: 0,
                    last_ok: None,
                    delay_ms: None,
                    last_error: None,
                })
                .collect(),
            shown: String::new(),
            off,
            unfinished: unfinished.len(),
            pending: HashMap::new(),
        }));
        for name in &unfinished {
            host.warn(format!("{name}: left out until it has a bot token and a voice channel ID"));
        }
        board.lock().unwrap().publish(&host);
        let mut routes = Vec::new();
        let mut links = Vec::new();
        for (i, p) in planned.into_iter().enumerate() {
            let tgs = if p.filter.is_empty() { "every talkgroup".to_string() } else { p.filter.describe() };
            let system = if p.system.is_empty() { "every system" } else { p.system.as_str() };
            host.info(format!("{}: {system}, {tgs} → Discord voice channel {}", p.name, p.link.channel));
            routes.push(Route { system: p.system, filter: p.filter, priority: p.priority });
            links.push(Link::start(p.link, reporter(i, &host, &board)));
        }
        Ok(DiscordVoice { host, board, routes, links, calls: HashMap::new(), ended: VecDeque::new() })
    }

    fn call_start(&mut self, call: CallInfo) {
        if call.encrypted {
            // Never played; remembered so audio that follows isn't taken for a new call.
            self.remember_ended(call.id);
            return;
        }
        let streams = self.streams_for(&call.short_name, call.talkgroup);
        if streams.is_empty() {
            return;
        }
        {
            let mut b = self.board.lock().unwrap();
            for &s in &streams {
                b.streams[s].heard += 1;
            }
            b.publish(&self.host);
        }
        self.begin(call.id, &call.short_name, call.talkgroup, &call.talkgroup_tag, streams);
    }

    fn audio(&mut self, chunk: AudioChunk) {
        if !self.calls.contains_key(&chunk.call_id) {
            if self.ended.contains(&chunk.call_id) {
                return;
            }
            // A call whose start this plugin didn't see (the plugin restarted mid-call): route it by its system and talkgroup.
            let streams = self.streams_for(&chunk.short_name, chunk.talkgroup);
            if streams.is_empty() {
                return;
            }
            self.begin(chunk.call_id, &chunk.short_name, chunk.talkgroup, "", streams);
        }
        let samples = chunk.samples().to_vec();
        for &s in &self.calls[&chunk.call_id] {
            self.links[s].send(Cmd::Audio { call: chunk.call_id, rate: chunk.sample_rate, samples: samples.clone() });
        }
    }

    fn call_end(&mut self, call: CallInfo) {
        if let Some(streams) = self.calls.remove(&call.id) {
            for s in streams {
                self.links[s].send(Cmd::End { call: call.id });
            }
            self.remember_ended(call.id);
        }
    }

    /// Every recording gets one result: a call that went to streams once they're all done with it,
    /// and any other call here, as skipped.
    fn call_concluded(&mut self, call: ConcludedCall) {
        let mut b = self.board.lock().unwrap();
        let streamed = u32::try_from(call.call.call_num).ok().filter(|id| b.pending.get(id).is_some_and(|p| p.path.is_none()));
        if let Some(id) = streamed {
            b.pending.get_mut(&id).expect("checked").path = Some(call.path);
            b.settle(&self.host, id);
            return;
        }
        let c = &call.call;
        let why = if c.encrypted {
            "encrypted".to_string()
        } else if self.streams_for(&c.short_name, c.talkgroup).is_empty() {
            format!("no stream for {} talkgroup {}", c.short_name, c.talkgroup)
        } else {
            "no live audio of it reached the plugin".to_string()
        };
        self.host.call_result(&call.path, Outcome::Skipped, why, "");
    }

    fn shutdown(&mut self, grace: Duration) {
        for l in &self.links {
            l.stop();
        }
        let end = Instant::now() + grace.saturating_sub(Duration::from_secs(1));
        while Instant::now() < end && !self.links.iter().all(Link::finished) {
            std::thread::sleep(Duration::from_millis(50));
        }
        // Recorded calls still waiting for their turn won't be played now.
        let mut b = self.board.lock().unwrap();
        let left: Vec<u32> = b.pending.iter().filter(|(_, p)| p.path.is_some()).map(|(&call, _)| call).collect();
        for call in left {
            let mut p = b.pending.remove(&call).expect("listed");
            for _ in std::mem::take(&mut p.waiting) {
                p.done.push((Outcome::Failed, "the plugin stopped before it was played".into()));
            }
            Board::report(&self.host, &p);
        }
    }
}

fn main() {
    trunk_recorder_plugin::run::<DiscordVoice>();
}
