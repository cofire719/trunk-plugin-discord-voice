//! One Discord bot, kept in one voice channel, playing the calls it's given.
//!
//! Each stream runs on a thread of its own with a small async runtime, so the recorder's
//! plugin loop never waits on Discord. Calls arrive as commands, are gathered whole by
//! the collector, queued, and played one at a time.

use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serenity::all::Interaction;
use serenity::async_trait;
use serenity::builder::{CreateAutocompleteResponse, CreateCommand, CreateCommandOption, CreateInteractionResponse, CreateInteractionResponseMessage};
use serenity::client::{Client, Context, EventHandler};
use serenity::gateway::ActivityData;
use serenity::model::application::{CommandInteraction, CommandOptionType, ResolvedValue};
use serenity::model::channel::{Channel, ChannelType};
use serenity::model::gateway::Ready;
use serenity::model::guild::Guild;
use serenity::model::id::{ChannelId, GuildId};
use serenity::model::voice::VoiceState;
use serenity::prelude::GatewayIntents;
use songbird::input::RawAdapter;
use songbird::{SerenityInit, Songbird};
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;

use crate::logic::{
    calls_phrase, hold_length, may_hold, mute_length, mute_names, mute_summary, parse_hold_targets, screen, split_stream_word, suggest_choices, Collector,
    Finished, Gate, Hold, HoldState, Listeners, Mute, MuteState, PlayQueue, Recent, Screen, StreamMute, MAX_HOLD_MINUTES, MAX_MUTED, MAX_MUTE_MINUTES,
    STREAM_WORD,
};

/// Calls waiting to play: the oldest are dropped past this many.
const QUEUE_LIMIT: usize = 64;
/// Talkgroups remembered for the command's suggestions.
const RECENT_LIMIT: usize = 200;
/// Discord lists at most this many suggestions.
const SUGGESTIONS: usize = 25;
/// A pause between calls, so one doesn't run into the next.
const GAP: Duration = Duration::from_millis(400);
/// A call with no end is released after this much quiet.
const IDLE_CALL: Duration = Duration::from_secs(15);
/// How long to wait before connecting again after Discord drops the bot.
const RECONNECT: Duration = Duration::from_secs(30);
/// Discord limits how often a bot's status may change: at most one change per this long.
const STATUS_EVERY: Duration = Duration::from_secs(4);
/// With nothing to play for this long, the bot's status is cleared.
const STATUS_IDLE: Duration = Duration::from_secs(20);

/// What a stream needs, checked.
#[derive(Clone)]
pub struct StreamConfig {
    pub token: String,
    pub channel: u64,
    pub gain: f32,
    pub max_wait: Duration,
    /// Calls aren't played while nobody else is in the voice channel.
    pub skip_empty: bool,
    /// The bot's status says which talkgroup is playing.
    pub show_playing: bool,
    /// Each call is brought to a steady loudness before the volume applies.
    pub level: bool,
    /// The bot adds /hold, /release and /held to the server.
    pub commands: bool,
    /// Roles (besides server managers) that may use /hold, /release, /mute and /unmute.
    pub hold_roles: Vec<u64>,
    /// How long /hold lasts when it isn't told.
    pub hold_minutes: u32,
    /// The bot adds /mute, /unmute and /muted to the server.
    pub mute_commands: bool,
    /// How long /mute lasts when it isn't told.
    pub mute_minutes: u32,
}

/// What the plugin tells a stream.
pub enum Cmd {
    Start { call: u32, label: String, priority: bool, talkgroup: u32 },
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

/// Calls ready to play: priority calls first, then the rest oldest first.
struct Shared {
    queue: Mutex<PlayQueue<(Instant, Finished)>>,
    wake: Notify,
    /// Who is in the voice channel.
    listeners: Mutex<Listeners>,
    /// The bot's own Discord user id (0 until Discord says).
    me: AtomicU64,
    /// The server the voice channel is in, once known.
    guild: Mutex<Option<GuildId>>,
    /// The talkgroups held, if some are.
    hold: Mutex<HoldState>,
    /// The talkgroups muted.
    mutes: Mutex<MuteState>,
    /// The talkgroups heard lately, for the command's suggestions.
    recent: Mutex<Recent>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            queue: Mutex::new(PlayQueue::new(QUEUE_LIMIT)),
            wake: Notify::new(),
            listeners: Mutex::new(Listeners::default()),
            me: AtomicU64::new(0),
            guild: Mutex::new(None),
            hold: Mutex::new(HoldState::default()),
            mutes: Mutex::new(MuteState::default()),
            recent: Mutex::new(Recent::new(RECENT_LIMIT)),
        }
    }

    /// Queues a call. If the queue was full, a call had to go: it is returned.
    fn push(&self, f: Finished) -> Option<Finished> {
        let priority = f.priority;
        let lost = self.queue.lock().unwrap().push((Instant::now(), f), priority).map(|(_, old)| old);
        self.wake.notify_one();
        lost
    }

    async fn next(&self) -> (Instant, Finished) {
        loop {
            if let Some(item) = self.queue.lock().unwrap().pop() {
                return item;
            }
            self.wake.notified().await;
        }
    }

    /// What the hold and the mutes mean for a call on this talkgroup (the hold's lock is taken before the mutes', always).
    fn screen(&self, talkgroup: u32) -> Screen {
        let mut hold = self.hold.lock().unwrap();
        let mut mutes = self.mutes.lock().unwrap();
        screen(&mut hold, &mut mutes, talkgroup, Instant::now())
    }

    /// Someone is listening, or it isn't known yet.
    fn anyone(&self) -> bool {
        self.listeners.lock().unwrap().anyone()
    }
}

const NOBODY: &str = "nobody was in the voice channel";

/// Queues a whole call, and reports the one that was pushed out if the queue was full.
fn enqueue(shared: &Shared, report: &Report, skip_empty: bool, mut f: Finished) {
    // A held talkgroup plays ahead of the rest; any other is skipped while the hold lasts. With no hold, a muted talkgroup is skipped.
    match shared.screen(f.talkgroup) {
        Screen::Skip(why) => {
            report(Event::Skipped { call: f.call, why });
            return;
        }
        Screen::Held => f.priority = true,
        Screen::Play => {}
    }
    if skip_empty && !shared.anyone() {
        report(Event::Skipped { call: f.call, why: NOBODY.into() });
        return;
    }
    if let Some(old) = shared.push(f) {
        report(Event::Dropped { call: old.call, why: format!("{} was dropped: too many calls were waiting", old.label) });
    }
}

/// Gathers each call's chunks, and queues the calls that are whole.
async fn collect(mut rx: mpsc::UnboundedReceiver<Cmd>, shared: Arc<Shared>, gain: f32, level: bool, skip_empty: bool, report: Report) {
    let mut col = Collector::new(gain, level);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                None => break,
                Some(Cmd::Start { call, label, priority, talkgroup }) => {
                    shared.recent.lock().unwrap().note(talkgroup, &label);
                    col.start(call, label, priority, talkgroup, Instant::now());
                }
                Some(Cmd::Audio { call, rate, samples }) => col.audio(call, rate, &samples, Instant::now()),
                Some(Cmd::End { call }) => match col.end(call) {
                    Some(f) => enqueue(&shared, &report, skip_empty, f),
                    None => report(Event::Skipped { call, why: "too short to play".into() }),
                },
            },
            _ = tick.tick() => {
                for (call, f) in col.flush_idle(Instant::now(), IDLE_CALL) {
                    match f {
                        Some(f) => enqueue(&shared, &report, skip_empty, f),
                        None => report(Event::Skipped { call, why: "too short to play".into() }),
                    }
                }
            }
        }
    }
}

/// Keeps the bot connected until told to stop.
async fn run(cfg: StreamConfig, rx: mpsc::UnboundedReceiver<Cmd>, report: Report, mut stop: watch::Receiver<bool>) {
    let shared = Arc::new(Shared::new());
    let collector = tokio::spawn(collect(rx, shared.clone(), cfg.gain, cfg.level, cfg.skip_empty, report.clone()));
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
        self.shared.me.store(ready.user.id.get(), Ordering::SeqCst);
        // Discord says "ready" again after a dropped connection: one player is enough.
        if self.slot.lock().unwrap().as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        (self.report)(Event::State(LinkState::Joining));
        let channel = ChannelId::new(self.cfg.channel);
        let guild = match ctx.http.get_channel(channel).await {
            Ok(Channel::Guild(c)) if matches!(c.kind, ChannelType::Voice | ChannelType::Stage) => {
                *self.shared.guild.lock().unwrap() = Some(c.guild_id);
                c.guild_id
            }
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
        self.setup_commands(&ctx, guild).await;
        let Some(manager) = songbird::get(&ctx).await else {
            (self.report)(Event::State(LinkState::Refused("the voice part of the bot didn't start".into())));
            return;
        };
        let handle = tokio::spawn(play(ctx, manager, guild, channel, self.cfg.clone(), self.shared.clone(), self.report.clone()));
        *self.slot.lock().unwrap() = Some(handle);
    }

    /// Discord lists who is in each voice channel when the bot connects.
    async fn guild_create(&self, ctx: Context, guild: Guild, _is_new: Option<bool>) {
        if !self.cfg.skip_empty {
            return;
        }
        let channel = ChannelId::new(self.cfg.channel);
        let known = *self.shared.guild.lock().unwrap();
        let ours = match known {
            Some(g) => g,
            None => match ctx.http.get_channel(channel).await {
                Ok(Channel::Guild(c)) => {
                    *self.shared.guild.lock().unwrap() = Some(c.guild_id);
                    c.guild_id
                }
                _ => return,
            },
        };
        if guild.id != ours {
            return;
        }
        let mut me = self.shared.me.load(Ordering::SeqCst);
        if me == 0 {
            match ctx.http.get_current_user().await {
                Ok(u) => me = u.id.get(),
                // Without the bot's own id the bot would count as a listener: leave it unknown, and play the calls.
                Err(_) => return,
            }
            self.shared.me.store(me, Ordering::SeqCst);
        }
        let members = guild.voice_states.values().filter(|v| v.channel_id == Some(channel)).map(|v| v.user_id.get());
        self.shared.listeners.lock().unwrap().set(members, me);
    }

    /// Someone used one of the slash commands, or is typing a talkgroup for /hold.
    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        if !self.cfg.commands && !self.cfg.mute_commands {
            return;
        }
        match interaction {
            Interaction::Autocomplete(cmd) => self.suggest(&ctx, &cmd).await,
            Interaction::Command(cmd) => self.command(&ctx, &cmd).await,
            _ => {}
        }
    }

    /// Someone joined, moved or left a voice channel.
    async fn voice_state_update(&self, _ctx: Context, _old: Option<VoiceState>, new: VoiceState) {
        let me = self.shared.me.load(Ordering::SeqCst);
        let here = new.channel_id == Some(ChannelId::new(self.cfg.channel));
        self.shared.listeners.lock().unwrap().moved(new.user_id.get(), me, here);
    }
}

/// The slash commands, by name.
const COMMAND_NAMES: [&str; 7] = ["hold", "release", "held", "mute", "unmute", "muted", "mutestream"];

/// The commands that are switched on, by name.
fn command_names(hold: bool, mute: bool) -> Vec<&'static str> {
    let mut out = Vec::new();
    if hold {
        out.extend(&COMMAND_NAMES[..3]);
    }
    if mute {
        out.extend(&COMMAND_NAMES[3..]);
    }
    out
}

/// "/hold, /release and /held".
fn slash_list(names: &[&str]) -> String {
    let all: Vec<String> = names.iter().map(|n| format!("/{n}")).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// What the bot adds to the server.
fn commands(hold: bool, mute: bool) -> Vec<CreateCommand> {
    let mut list = Vec::new();
    if hold {
        list.extend(hold_commands());
    }
    if mute {
        list.extend(mute_commands());
    }
    list
}

fn mute_commands() -> Vec<CreateCommand> {
    vec![
        CreateCommand::new("mute")
            .description("Skip the chosen talkgroups for a while")
            .dm_permission(false)
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "talkgroup",
                    "One or more talkgroups, with commas between (numbers, or pick from the list)",
                )
                .required(true)
                .set_autocomplete(true),
            )
            .add_option(
                CreateCommandOption::new(CommandOptionType::Integer, "minutes", "How long to mute them (it ends by itself)")
                    .min_int_value(1)
                    .max_int_value(u64::from(MAX_MUTE_MINUTES)),
            ),
        CreateCommand::new("unmute").description("Play muted talkgroups, or the muted stream, again").dm_permission(false).add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "talkgroup",
                "Talkgroups to unmute, with commas between, or the whole stream (leave empty for everything)",
            )
            .set_autocomplete(true),
        ),
        CreateCommand::new("muted").description("Show what is muted: talkgroups, or the whole stream").dm_permission(false),
        CreateCommand::new("mutestream").description("Skip every call for a while").dm_permission(false).add_option(
            CreateCommandOption::new(CommandOptionType::Integer, "minutes", "How long to mute the stream (it ends by itself)")
                .min_int_value(1)
                .max_int_value(u64::from(MAX_MUTE_MINUTES)),
        ),
    ]
}

fn hold_commands() -> Vec<CreateCommand> {
    vec![
        CreateCommand::new("hold")
            .description("Play only the chosen talkgroups for a while")
            .dm_permission(false)
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "talkgroup",
                    "One or more talkgroups, with commas between (numbers, or pick from the list)",
                )
                .required(true)
                .set_autocomplete(true),
            )
            .add_option(
                CreateCommandOption::new(CommandOptionType::Integer, "minutes", "How long to hold it (it ends by itself)")
                    .min_int_value(1)
                    .max_int_value(u64::from(MAX_HOLD_MINUTES)),
            ),
        CreateCommand::new("release").description("Go back to playing every call").dm_permission(false),
        CreateCommand::new("held").description("Show which talkgroups are held").dm_permission(false),
    ]
}

/// Discord's clock markup: shows the time in each reader's own time zone.
fn clock(after: Duration) -> String {
    let at = std::time::SystemTime::now().checked_add(after).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("<t:{at}:t>")
}

/// A reply to a command: in the channel for everyone to see, or only for the one who asked.
async fn reply(ctx: &Context, cmd: &CommandInteraction, text: String, everyone: bool) {
    let message = CreateInteractionResponseMessage::new().content(text).ephemeral(!everyone);
    let _ = cmd.create_response(&ctx.http, CreateInteractionResponse::Message(message)).await;
}

impl Handler {
    /// Adds the commands to the server (or takes them away, if they're switched off).
    async fn setup_commands(&self, ctx: &Context, guild: GuildId) {
        let names = command_names(self.cfg.commands, self.cfg.mute_commands);
        if !names.is_empty() {
            let list = slash_list(&names);
            match guild.set_commands(&ctx.http, commands(self.cfg.commands, self.cfg.mute_commands)).await {
                Ok(_) => (self.report)(Event::Info(format!("the commands {list} are ready in the server"))),
                Err(e) => (self.report)(Event::Info(format!(
                    "couldn't add the commands {list} ({e}). Invite the bot again with the applications.commands scope \
                     (see the plugin's README). Calls play as usual meanwhile"
                ))),
            }
        } else if let Ok(found) = guild.get_commands(&ctx.http).await {
            // Switched off: remove only our own commands, if an earlier run added them.
            for c in found.into_iter().filter(|c| COMMAND_NAMES.contains(&c.name.as_str())) {
                let _ = guild.delete_command(&ctx.http, c.id).await;
            }
        }
    }

    /// The talkgroups heard lately, as the list under /hold and /mute; under /unmute, the ones that are muted.
    async fn suggest(&self, ctx: &Context, cmd: &CommandInteraction) {
        let typed = cmd.data.autocomplete().map(|a| a.value.to_string()).unwrap_or_default();
        let found = if cmd.data.name == "unmute" {
            let mut muted = Recent::new(MAX_MUTED);
            let now = Instant::now();
            let (list, stream) = {
                let mutes = self.shared.mutes.lock().unwrap();
                (mutes.active(now), mutes.stream_active(now))
            };
            for m in list.iter().rev() {
                muted.note(m.talkgroup, &m.label);
            }
            let mut found = suggest_choices(&typed, &muted, SUGGESTIONS - 1);
            // Offered first, while nothing has been chosen yet and what is typed could still be the word for it.
            if stream.is_some() && !typed.contains([',', ';']) && STREAM_WORD.starts_with(&typed.trim().to_lowercase()) {
                found.insert(0, ("The whole stream".to_string(), STREAM_WORD.to_string()));
            }
            found
        } else {
            let recent = self.shared.recent.lock().unwrap();
            suggest_choices(&typed, &recent, SUGGESTIONS)
        };
        let mut response = CreateAutocompleteResponse::new();
        for (name, value) in found {
            response = response.add_string_choice(name, value);
        }
        let _ = cmd.create_response(&ctx.http, CreateInteractionResponse::Autocomplete(response)).await;
    }

    async fn command(&self, ctx: &Context, cmd: &CommandInteraction) {
        let who = cmd.member.as_ref().map_or_else(|| cmd.user.name.clone(), |m| m.display_name().to_string());
        let name = cmd.data.name.as_str();
        let (is_hold, is_mute) = (["hold", "release", "held"].contains(&name), ["mute", "unmute", "muted", "mutestream"].contains(&name));
        if (is_hold && !self.cfg.commands) || (is_mute && !self.cfg.mute_commands) {
            return reply(ctx, cmd, "That command is switched off in the plugin's settings.".into(), false).await;
        }
        if name == "muted" {
            let now = Instant::now();
            let (list, stream) = {
                let mutes = self.shared.mutes.lock().unwrap();
                (mutes.active(now), mutes.stream_active(now))
            };
            let text = if list.is_empty() && stream.is_none() {
                "Nothing is muted: every call plays.".to_string()
            } else {
                let mut lines: Vec<String> = Vec::new();
                if let Some(m) = &stream {
                    lines.push(format!(
                        "The whole stream, asked by {}, until {}: {} skipped so far",
                        m.by,
                        clock(m.until.saturating_duration_since(now)),
                        calls_phrase(m.skipped).to_lowercase()
                    ));
                }
                lines.extend(list.iter().map(|m| {
                    format!(
                        "{}, asked by {}, until {}: {} skipped so far",
                        m.name(true),
                        m.by,
                        clock(m.until.saturating_duration_since(now)),
                        calls_phrase(m.skipped).to_lowercase()
                    )
                }));
                format!("Muted:\n{}", lines.join("\n"))
            };
            return reply(ctx, cmd, text, false).await;
        }
        if cmd.data.name == "held" {
            let now = Instant::now();
            let text = match self.shared.hold.lock().unwrap().active(now) {
                Some(h) => format!(
                    "Holding {}, asked by {}. Other talkgroups are skipped until {}. {} skipped so far.",
                    h.names_bold(),
                    h.by,
                    clock(h.until.saturating_duration_since(now)),
                    h.skipped_phrase()
                ),
                None => "Nothing is held: every call plays.".to_string(),
            };
            return reply(ctx, cmd, text, false).await;
        }
        let (manages, roles) = match &cmd.member {
            Some(m) => (m.permissions.is_some_and(|p| p.administrator() || p.manage_guild()), m.roles.iter().map(|r| r.get()).collect::<Vec<u64>>()),
            None => (false, Vec::new()),
        };
        if !may_hold(manages, &roles, &self.cfg.hold_roles) {
            let text = if self.cfg.hold_roles.is_empty() {
                "Only people who can manage the server may do that."
            } else {
                "Only people who can manage the server, or who have one of the hold roles, may do that."
            };
            return reply(ctx, cmd, text.into(), false).await;
        }
        match cmd.data.name.as_str() {
            "hold" => self.hold(ctx, cmd, who).await,
            "mute" => self.mute(ctx, cmd, who).await,
            "unmute" => self.unmute(ctx, cmd, who).await,
            "mutestream" => self.mute_stream(ctx, cmd, who).await,
            "release" => {
                let released = self.shared.hold.lock().unwrap().release(Instant::now());
                let text = match released {
                    Some(h) => {
                        (self.report)(Event::Info(ended_line(&h, &format!("ended by {who}"))));
                        if self.cfg.show_playing {
                            ctx.set_activity(None);
                        }
                        format!("{who} ended the hold on {}. {} skipped while it lasted. Every call plays again.", h.names_bold(), h.skipped_phrase())
                    }
                    None => return reply(ctx, cmd, "Nothing is held.".into(), false).await,
                };
                reply(ctx, cmd, text, true).await;
            }
            _ => {}
        }
    }

    async fn hold(&self, ctx: &Context, cmd: &CommandInteraction, who: String) {
        let mut typed = String::new();
        let mut minutes = None;
        for o in cmd.data.options() {
            match (o.name, o.value) {
                ("talkgroup", ResolvedValue::String(s)) => typed = s.to_string(),
                ("minutes", ResolvedValue::Integer(m)) => minutes = Some(m),
                _ => {}
            }
        }
        let now = Instant::now();
        let parsed = {
            let recent = self.shared.recent.lock().unwrap();
            parse_hold_targets(&typed, &recent)
                .map(|list| list.into_iter().map(|tg| (tg, recent.label_of(tg).map_or_else(|| format!("talkgroup {tg}"), str::to_string))).collect::<Vec<_>>())
        };
        let targets = match parsed {
            Ok(x) => x,
            Err(e) => return reply(ctx, cmd, format!("{e}."), false).await,
        };
        let len = hold_length(minutes, self.cfg.hold_minutes);
        let (hold, replaced) = self.shared.hold.lock().unwrap().start(targets, who.clone(), now, len);
        if let Some(old) = replaced {
            (self.report)(Event::Info(ended_line(&old, &format!("replaced by {who}"))));
        }
        (self.report)(Event::Info(format!("{who} is holding {} for {} min", hold.names(), len.as_secs() / 60)));
        ctx.set_activity(idle_status(&self.shared, self.cfg.show_playing));
        // When the time is up, say so in the voice channel's chat (if the bot may write there).
        let (shared, report, ctx2, channel, id, show) =
            (self.shared.clone(), self.report.clone(), ctx.clone(), ChannelId::new(self.cfg.channel), hold.id, self.cfg.show_playing);
        tokio::spawn(async move {
            tokio::time::sleep(len).await;
            let ended = shared.hold.lock().unwrap().expire(id, Instant::now());
            if let Some(h) = ended {
                report(Event::Info(ended_line(&h, "ran out")));
                if show {
                    ctx2.set_activity(None);
                }
                let _ = channel
                    .say(&ctx2.http, format!("The hold on {} ran out. {} skipped while it lasted. Every call plays again.", h.names_bold(), h.skipped_phrase()))
                    .await;
            }
        });
        let text = format!(
            "{who} is holding {} for {} min. Other talkgroups are skipped until {}, or until someone uses /release.",
            hold.names_bold(),
            len.as_secs() / 60,
            clock(len)
        );
        reply(ctx, cmd, text, true).await;
    }
}

impl Handler {
    async fn mute(&self, ctx: &Context, cmd: &CommandInteraction, who: String) {
        let mut typed = String::new();
        let mut minutes = None;
        for o in cmd.data.options() {
            match (o.name, o.value) {
                ("talkgroup", ResolvedValue::String(s)) => typed = s.to_string(),
                ("minutes", ResolvedValue::Integer(m)) => minutes = Some(m),
                _ => {}
            }
        }
        let parsed = {
            let recent = self.shared.recent.lock().unwrap();
            parse_hold_targets(&typed, &recent)
                .map(|list| list.into_iter().map(|tg| (tg, recent.label_of(tg).map_or_else(|| format!("talkgroup {tg}"), str::to_string))).collect::<Vec<_>>())
        };
        let targets = match parsed {
            Ok(x) => x,
            Err(e) => return reply(ctx, cmd, format!("{e}."), false).await,
        };
        let len = mute_length(minutes, self.cfg.mute_minutes);
        let started = self.shared.mutes.lock().unwrap().start(targets, &who, Instant::now(), len);
        let list = match started {
            Ok(list) => list,
            Err(e) => return reply(ctx, cmd, format!("{e}."), false).await,
        };
        (self.report)(Event::Info(format!("{who} muted {} for {} min", mute_names(&list, false), len.as_secs() / 60)));
        // When the time is up, say so in the voice channel's chat (if the bot may write there).
        let (shared, report, http, channel) = (self.shared.clone(), self.report.clone(), ctx.http.clone(), ChannelId::new(self.cfg.channel));
        tokio::spawn(async move {
            tokio::time::sleep(len).await;
            let ended = shared.mutes.lock().unwrap().expire_due(Instant::now());
            if !ended.is_empty() {
                report(Event::Info(ended_mute_line(&ended, "ran out")));
                let _ = channel
                    .say(
                        &http,
                        format!(
                            "The mute on {} ran out. {} skipped while it lasted. Those talkgroups play again.",
                            mute_names(&ended, true),
                            mute_summary(&ended)
                        ),
                    )
                    .await;
            }
        });
        let text = format!(
            "{who} muted {} for {} min. Their calls are skipped until {}, or until someone uses /unmute.",
            mute_names(&list, true),
            len.as_secs() / 60,
            clock(len)
        );
        reply(ctx, cmd, text, true).await;
    }

    /// Mutes the whole stream: every call is skipped, held or not, until the time is up.
    async fn mute_stream(&self, ctx: &Context, cmd: &CommandInteraction, who: String) {
        let minutes = cmd.data.options().into_iter().find_map(|o| match (o.name, o.value) {
            ("minutes", ResolvedValue::Integer(m)) => Some(m),
            _ => None,
        });
        let len = mute_length(minutes, self.cfg.mute_minutes);
        let now = Instant::now();
        let held = self.shared.hold.lock().unwrap().active(now).is_some();
        self.shared.mutes.lock().unwrap().start_stream(&who, now, len);
        (self.report)(Event::Info(format!("{who} muted the whole stream for {} min", len.as_secs() / 60)));
        // When the time is up, say so in the voice channel's chat (if the bot may write there).
        let (shared, report, http, channel) = (self.shared.clone(), self.report.clone(), ctx.http.clone(), ChannelId::new(self.cfg.channel));
        tokio::spawn(async move {
            tokio::time::sleep(len).await;
            let ended = shared.mutes.lock().unwrap().expire_stream(Instant::now());
            if let Some(m) = ended {
                report(Event::Info(ended_stream_line(&m, "ran out")));
                let _ = channel
                    .say(
                        &http,
                        format!("The mute on the whole stream ran out. {} skipped while it lasted. Calls play again.", calls_phrase(m.skipped).to_lowercase()),
                    )
                    .await;
            }
        });
        let mut text =
            format!("{who} muted the whole stream for {} min. Every call is skipped until {}, or until someone uses /unmute.", len.as_secs() / 60, clock(len));
        if held {
            text.push_str(" A hold is in force, but the mute comes first: nothing plays, held or not, until the mute ends.");
        }
        reply(ctx, cmd, text, true).await;
    }

    async fn unmute(&self, ctx: &Context, cmd: &CommandInteraction, who: String) {
        let typed = cmd.data.options().into_iter().find_map(|o| match (o.name, o.value) {
            ("talkgroup", ResolvedValue::String(s)) => Some(s.to_string()),
            _ => None,
        });
        let now = Instant::now();
        let typed = typed.unwrap_or_default();
        // The lock is let go before anything is awaited.
        let result: Result<(Vec<Mute>, Option<StreamMute>), String> = {
            let mut mutes = self.shared.mutes.lock().unwrap();
            if typed.trim().is_empty() {
                // Nothing chosen: everything is unmuted, the whole stream too.
                Ok((mutes.clear(now), mutes.clear_stream(now)))
            } else {
                let (stream_named, rest) = split_stream_word(&typed);
                let mut muted = Recent::new(MAX_MUTED);
                for m in mutes.active(now).iter().rev() {
                    muted.note(m.talkgroup, &m.label);
                }
                let parsed = if rest.is_empty() { Ok(Vec::new()) } else { parse_hold_targets(&rest, &muted) };
                parsed.map(|list| (mutes.remove(&list, now), if stream_named { mutes.clear_stream(now) } else { None }))
            }
        };
        let (ended, stream) = match result {
            Ok(x) => x,
            Err(e) => return reply(ctx, cmd, format!("{e}."), false).await,
        };
        if ended.is_empty() && stream.is_none() {
            return reply(ctx, cmd, "None of those were muted.".into(), false).await;
        }
        let mut lines: Vec<String> = Vec::new();
        if let Some(m) = &stream {
            (self.report)(Event::Info(ended_stream_line(m, &format!("ended by {who}"))));
            lines.push(format!("{who} unmuted the whole stream. {} skipped while it was muted. Calls play again.", calls_phrase(m.skipped)));
        }
        if !ended.is_empty() {
            (self.report)(Event::Info(ended_mute_line(&ended, &format!("ended by {who}"))));
            lines.push(format!("{who} unmuted {}. {} skipped while they were muted. Their calls play again.", mute_names(&ended, true), mute_summary(&ended)));
        }
        reply(ctx, cmd, lines.join("\n"), true).await;
    }
}

/// The log line for a whole-stream mute that ended: how it ended, and how many calls it skipped.
fn ended_stream_line(m: &StreamMute, how: &str) -> String {
    format!("mute on the whole stream {how}: {} skipped", calls_phrase(m.skipped).to_lowercase())
}

/// The log line for mutes that ended: what was muted, how it ended, and how many calls it skipped.
fn ended_mute_line(list: &[Mute], how: &str) -> String {
    format!("mute on {} {how}: {} skipped", mute_names(list, false), mute_summary(list).to_lowercase())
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

/// The log line for a hold that ended: what was held, how it ended, and how many calls it skipped.
fn ended_line(h: &Hold, how: &str) -> String {
    format!("hold on {} {how}: {} skipped", h.names(), h.skipped_phrase().to_lowercase())
}

/// What the bot's status says when no call is playing: the talkgroups held, if there is a hold and the status is shown.
fn idle_status(shared: &Shared, show: bool) -> Option<ActivityData> {
    if !show {
        return None;
    }
    let hold = shared.hold.lock().unwrap();
    let status = hold.active(Instant::now()).map(|h| ActivityData::watching(h.status()));
    status
}

/// What the bot's status says: Discord shows it after "Playing".
fn status_text(label: &str) -> String {
    label.chars().take(100).collect()
}

const JOIN_HELP: &str = "the bot needs View Channel, Connect and Speak on that voice channel";

/// Joins the channel, then plays each call that comes, one after another.
async fn play(ctx: Context, manager: Arc<Songbird>, guild: GuildId, channel: ChannelId, cfg: Arc<StreamConfig>, shared: Arc<Shared>, report: Report) {
    let mut online = false;
    let mut status_shown = false;
    let mut status_gate = Gate::new(STATUS_EVERY);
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
        let (queued_at, call) = if status_shown {
            match tokio::time::timeout(STATUS_IDLE, shared.next()).await {
                Ok(item) => item,
                Err(_) => {
                    // Quiet for a while: the bot no longer says it's playing something.
                    ctx.set_activity(idle_status(&shared, cfg.show_playing));
                    status_shown = false;
                    continue;
                }
            }
        } else {
            shared.next().await
        };
        // A hold or a mute may have started while the call waited.
        if let Screen::Skip(why) = shared.screen(call.talkgroup) {
            report(Event::Skipped { call: call.call, why });
            continue;
        }
        if queued_at.elapsed() > cfg.max_wait {
            let why = format!("{} waited longer than {} s for its turn, so it wasn't played", call.label, cfg.max_wait.as_secs());
            report(Event::Dropped { call: call.call, why });
            continue;
        }
        if cfg.skip_empty && !shared.anyone() {
            report(Event::Skipped { call: call.call, why: NOBODY.into() });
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
        if cfg.show_playing && status_gate.allow(Instant::now()) {
            ctx.set_activity(Some(ActivityData::playing(status_text(&call.label))));
            status_shown = true;
        }
        report(Event::Played { call: call.call, waited: queued_at.elapsed() });
        tokio::time::sleep(Duration::from_secs_f64(seconds) + GAP).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discord rejects a command list that breaks its limits, and the bot would then have no commands: check them here.
    #[test]
    fn the_commands_meet_discords_limits() {
        let list = serde_json::to_value(commands(true, true)).unwrap();
        let list = list.as_array().unwrap();
        assert_eq!(list.iter().map(|c| c["name"].as_str().unwrap()).collect::<Vec<_>>(), COMMAND_NAMES);
        for c in list {
            let name = c["name"].as_str().unwrap();
            assert!(name.len() <= 32 && name.chars().all(|ch| ch.is_ascii_lowercase()), "{name}");
            assert!(!c["description"].as_str().unwrap().is_empty() && c["description"].as_str().unwrap().chars().count() <= 100);
            assert_eq!(c["dm_permission"], false, "{name} must not work in direct messages");
            for o in c["options"].as_array().into_iter().flatten() {
                let n = o["name"].as_str().unwrap();
                assert!(n.len() <= 32 && n.chars().all(|ch| ch.is_ascii_lowercase()), "{n}");
                assert!(o["description"].as_str().unwrap().chars().count() <= 100);
            }
        }
        assert_eq!(command_names(true, false), ["hold", "release", "held"]);
        assert_eq!(command_names(false, true), ["mute", "unmute", "muted", "mutestream"]);
        assert!(command_names(false, false).is_empty());
        assert_eq!(serde_json::to_value(commands(true, false)).unwrap().as_array().unwrap().len(), 3);
        assert_eq!(serde_json::to_value(commands(false, true)).unwrap().as_array().unwrap().len(), 4);
        assert_eq!(slash_list(&command_names(true, false)), "/hold, /release and /held");
        assert_eq!(slash_list(&["hold"]), "/hold");
        let mute = &list[3];
        assert_eq!(mute["name"], "mute");
        let mo = mute["options"].as_array().unwrap();
        assert_eq!((mo[0]["name"].as_str(), mo[0]["required"].as_bool(), mo[0]["autocomplete"].as_bool()), (Some("talkgroup"), Some(true), Some(true)));
        assert_eq!((mo[1]["name"].as_str(), mo[1]["max_value"].as_u64()), (Some("minutes"), Some(u64::from(MAX_MUTE_MINUTES))));
        let unmute = &list[4];
        let uo = unmute["options"].as_array().unwrap();
        assert_eq!(uo.len(), 1);
        assert_ne!(uo[0]["required"], true, "no talkgroup means all of them");
        assert_eq!(uo[0]["autocomplete"], true);
        let stream = &list[6];
        assert_eq!(stream["name"], "mutestream");
        let so = stream["options"].as_array().unwrap();
        assert_eq!(so.len(), 1);
        assert_eq!(
            (so[0]["name"].as_str(), so[0]["type"].as_u64(), so[0]["max_value"].as_u64()),
            (Some("minutes"), Some(4), Some(u64::from(MAX_MUTE_MINUTES)))
        );
        assert_ne!(so[0]["required"], true, "the setting's length is used when nobody says");
        let hold = &list[0];
        let options = hold["options"].as_array().unwrap();
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["name"], "talkgroup");
        assert_eq!(options[0]["type"], 3, "a string, so a typed number works as well as a pick");
        assert_eq!(options[0]["required"], true);
        assert_eq!(options[0]["autocomplete"], true);
        assert_eq!(options[1]["name"], "minutes");
        assert_eq!(options[1]["type"], 4);
        assert_eq!(options[1]["min_value"], 1);
        assert_eq!(options[1]["max_value"], MAX_HOLD_MINUTES);
        // Required options come first, as Discord demands.
        assert_ne!(options[1]["required"], true);
    }

    #[test]
    fn a_clock_is_discords_time_markup() {
        let c = clock(Duration::from_secs(60));
        assert!(c.starts_with("<t:") && c.ends_with(":t>"), "{c}");
    }
}
