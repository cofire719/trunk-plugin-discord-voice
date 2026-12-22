//! One Discord bot, kept in one voice channel, playing the calls it's given.
//!
//! Each stream runs on a thread of its own with a small async runtime, so the recorder's
//! plugin loop never waits on Discord. Calls arrive as commands, are gathered whole by
//! the collector, queued, and played one at a time.

use std::collections::VecDeque;
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serenity::async_trait;
use serenity::client::{Client, Context, EventHandler};
use serenity::model::channel::{Channel, ChannelType};
use serenity::model::gateway::Ready;
use serenity::model::id::{ChannelId, GuildId};
use serenity::prelude::GatewayIntents;
use songbird::input::RawAdapter;
use songbird::{SerenityInit, Songbird};
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;

use crate::logic::{Collector, Finished};

/// Calls waiting to play: the oldest are dropped past this many.
const QUEUE_LIMIT: usize = 64;
/// A pause between calls, so one doesn't run into the next.
const GAP: Duration = Duration::from_millis(400);
/// A call with no end is released after this much quiet.
const IDLE_CALL: Duration = Duration::from_secs(15);
/// How long to wait before connecting again after Discord drops the bot.
const RECONNECT: Duration = Duration::from_secs(30);

/// What a stream needs, checked.
#[derive(Clone)]
pub struct StreamConfig {
    pub token: String,
    pub channel: u64,
    pub gain: f32,
    pub max_wait: Duration,
}

/// What the plugin tells a stream.
pub enum Cmd {
    Start { call: u32, label: String },
    Audio { call: u32, rate: u32, samples: Vec<i16> },
    End { call: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    /// Logging in to Discord.
    Connecting,
    /// Logged in, joining the voice channel.
    Joining,
    /// In the voice channel.
    Online,
    /// Not connected, and trying again.
    Down(String),
    /// Won't work until the settings change.
    Refused(String),
}

/// What a stream reports.
pub enum Event {
    State(LinkState),
    Info(String),
    /// A call started playing, after waiting this long for its turn.
    Played {
        call: u32,
        waited: Duration,
    },
    /// A call that won't be played, and why.
    Dropped {
        call: u32,
        why: String,
    },
    /// A call with nothing to play.
    Skipped {
        call: u32,
        why: String,
    },
}

pub type Report = Arc<dyn Fn(Event) + Send + Sync>;

/// A stream, running.
pub struct Link {
    tx: mpsc::UnboundedSender<Cmd>,
    stop: watch::Sender<bool>,
    done: Arc<AtomicBool>,
}

impl Link {
    pub fn start(cfg: StreamConfig, report: Report) -> Link {
        let (tx, rx) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let rep = report.clone();
        let spawned = std::thread::Builder::new().name("discord-voice".into()).spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt.block_on(run(cfg, rx, report, stopped)),
                Err(e) => report(Event::State(LinkState::Refused(format!("couldn't start: {e}")))),
            }));
            if outcome.is_err() {
                rep(Event::State(LinkState::Down("stopped unexpectedly; restart the plugin".into())));
            }
            flag.store(true, Ordering::SeqCst);
        });
        if spawned.is_err() {
            done.store(true, Ordering::SeqCst);
        }
        Link { tx, stop, done }
    }

    /// Hands the stream a command; false if the stream has stopped.
    pub fn send(&self, cmd: Cmd) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub fn finished(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

/// Calls ready to play, oldest first.
#[derive(Default)]
struct Shared {
    queue: Mutex<VecDeque<(Instant, Finished)>>,
    wake: Notify,
}

impl Shared {
    /// Queues a call. If the queue was full, the oldest call had to go: it is returned.
    fn push(&self, f: Finished) -> Option<Finished> {
        let mut q = self.queue.lock().unwrap();
        let lost = if q.len() >= QUEUE_LIMIT { q.pop_front().map(|(_, old)| old) } else { None };
        q.push_back((Instant::now(), f));
        drop(q);
        self.wake.notify_one();
        lost
    }

    async fn next(&self) -> (Instant, Finished) {
        loop {
            if let Some(item) = self.queue.lock().unwrap().pop_front() {
                return item;
            }
            self.wake.notified().await;
        }
    }
}

/// Queues a whole call, and reports the one that was pushed out if the queue was full.
fn enqueue(shared: &Shared, report: &Report, f: Finished) {
    if let Some(old) = shared.push(f) {
        report(Event::Dropped { call: old.call, why: format!("{} was dropped: too many calls were waiting", old.label) });
    }
}

/// Gathers each call's chunks, and queues the calls that are whole.
async fn collect(mut rx: mpsc::UnboundedReceiver<Cmd>, shared: Arc<Shared>, gain: f32, report: Report) {
    let mut col = Collector::new(gain);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                None => break,
                Some(Cmd::Start { call, label }) => col.start(call, label, Instant::now()),
                Some(Cmd::Audio { call, rate, samples }) => col.audio(call, rate, &samples, Instant::now()),
                Some(Cmd::End { call }) => match col.end(call) {
                    Some(f) => enqueue(&shared, &report, f),
                    None => report(Event::Skipped { call, why: "too short to play".into() }),
                },
            },
            _ = tick.tick() => {
                for (call, f) in col.flush_idle(Instant::now(), IDLE_CALL) {
                    match f {
                        Some(f) => enqueue(&shared, &report, f),
                        None => report(Event::Skipped { call, why: "too short to play".into() }),
                    }
                }
            }
        }
    }
}

/// Keeps the bot connected until told to stop.
async fn run(cfg: StreamConfig, rx: mpsc::UnboundedReceiver<Cmd>, report: Report, mut stop: watch::Receiver<bool>) {
    let shared = Arc::new(Shared::default());
    let collector = tokio::spawn(collect(rx, shared.clone(), cfg.gain, report.clone()));
    let slot: Arc<Mutex<Option<JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let cfg = Arc::new(cfg);

    while !*stop.borrow() {
        report(Event::State(LinkState::Connecting));
        let handler = Handler { cfg: cfg.clone(), shared: shared.clone(), report: report.clone(), slot: slot.clone() };
        let mut fatal = false;
        match Client::builder(&cfg.token, GatewayIntents::GUILD_VOICE_STATES).event_handler(handler).register_songbird().await {
            Ok(mut client) => {
                let shards = client.shard_manager.clone();
                tokio::select! {
                    result = client.start() => {
                        if let Err(e) = result {
                            let why = e.to_string();
                            if why.to_lowercase().contains("authentication") || why.to_lowercase().contains("token") {
                                fatal = true;
                                report(Event::State(LinkState::Refused(
                                    "Discord didn't accept the bot token. On the Bot page, Reset Token, and paste the new one".into(),
                                )));
                            } else {
                                report(Event::State(LinkState::Down(format!("lost the connection to Discord: {why}"))));
                            }
                        }
                    }
                    _ = stop.changed() => {
                        shards.shutdown_all().await;
                    }
                }
            }
            Err(e) => {
                fatal = true;
                report(Event::State(LinkState::Refused(format!("couldn't set up the bot: {e}"))));
            }
        }
        if let Some(h) = slot.lock().unwrap().take() {
            h.abort();
        }
        if *stop.borrow() {
            break;
        }
        if fatal {
            // Nothing will change until the settings do (that restarts the plugin).
            let _ = stop.changed().await;
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(RECONNECT) => {}
            _ = stop.changed() => {}
        }
    }
    collector.abort();
}

struct Handler {
    cfg: Arc<StreamConfig>,
    shared: Arc<Shared>,
    report: Report,
    slot: Arc<Mutex<Option<JoinHandle<()>>>>,
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        (self.report)(Event::Info(format!("logged in to Discord as {}", ready.user.name)));
        // Discord says "ready" again after a dropped connection: one player is enough.
        if self.slot.lock().unwrap().as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        (self.report)(Event::State(LinkState::Joining));
        let channel = ChannelId::new(self.cfg.channel);
        let guild = match ctx.http.get_channel(channel).await {
            Ok(Channel::Guild(c)) if matches!(c.kind, ChannelType::Voice | ChannelType::Stage) => c.guild_id,
            Ok(_) => {
                (self.report)(Event::State(LinkState::Refused("that channel isn't a voice channel in a server".into())));
                return;
            }
            Err(_) => {
                (self.report)(Event::State(LinkState::Refused(
                    "Discord can't find that channel for this bot. Check the channel ID, and that the bot was invited to the server".into(),
                )));
                return;
            }
        };
        let Some(manager) = songbird::get(&ctx).await else {
            (self.report)(Event::State(LinkState::Refused("the voice part of the bot didn't start".into())));
            return;
        };
        let handle = tokio::spawn(play(manager, guild, channel, self.cfg.clone(), self.shared.clone(), self.report.clone()));
        *self.slot.lock().unwrap() = Some(handle);
    }
}

/// In the voice channel, or why not.
async fn ensure_joined(manager: &Arc<Songbird>, guild: GuildId, channel: ChannelId) -> Result<(), String> {
    if let Some(call) = manager.get(guild) {
        if call.lock().await.current_connection().is_some() {
            return Ok(());
        }
    }
    manager.join(guild, channel).await.map(|_| ()).map_err(|e| e.to_string())
}

const JOIN_HELP: &str = "the bot needs View Channel, Connect and Speak on that voice channel";

/// Joins the channel, then plays each call that comes, one after another.
async fn play(manager: Arc<Songbird>, guild: GuildId, channel: ChannelId, cfg: Arc<StreamConfig>, shared: Arc<Shared>, report: Report) {
    let mut online = false;
    loop {
        if !online {
            match ensure_joined(&manager, guild, channel).await {
                Ok(()) => {
                    online = true;
                    report(Event::State(LinkState::Online));
                }
                Err(e) => {
                    report(Event::State(LinkState::Down(format!("can't join the voice channel ({e}); {JOIN_HELP}"))));
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            }
        }
        let (queued_at, call) = shared.next().await;
        if queued_at.elapsed() > cfg.max_wait {
            let why = format!("{} waited longer than {} s for its turn, so it wasn't played", call.label, cfg.max_wait.as_secs());
            report(Event::Dropped { call: call.call, why });
            continue;
        }
        // Kicked, moved or disconnected since the last call: join again first.
        if let Err(e) = ensure_joined(&manager, guild, channel).await {
            online = false;
            report(Event::State(LinkState::Down(format!("can't join the voice channel ({e}); {JOIN_HELP}"))));
            report(Event::Dropped { call: call.call, why: format!("{} wasn't played: not in the voice channel", call.label) });
            continue;
        }
        let Some(handler) = manager.get(guild) else {
            online = false;
            report(Event::Dropped { call: call.call, why: format!("{} wasn't played: not in the voice channel", call.label) });
            continue;
        };
        let seconds = call.seconds();
        let bytes: Vec<u8> = call.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        handler.lock().await.play_input(RawAdapter::new(Cursor::new(bytes), call.rate, 1).into());
        report(Event::Played { call: call.call, waited: queued_at.elapsed() });
        tokio::time::sleep(Duration::from_secs_f64(seconds) + GAP).await;
    }
}
