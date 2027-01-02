# Discord Voice for Trunk Recorder Pro

A [Trunk Recorder Pro](https://github.com/TrunkRecorder/trunk-recorder-pro) plugin that plays radio
calls into a Discord voice channel, with a Discord bot of your own.

A community plugin: not made by, endorsed by or affiliated with Discord. Discord is a trademark of Discord Inc.

Pick a system and talkgroups (or all of them), and each call is played into the voice channel
when it ends, one at a time, in the order the calls ended. Anyone in the channel hears the radio
traffic, on a phone or a computer, without listening to a feed or opening another app.

- **Calls play after they end.** Each call is gathered whole and played from its start, so you hear
  it a few seconds behind the radio (as long as the call itself), with no breaks in the middle.
- **One at a time.** If calls come faster than they play, they wait their turn. A call that has
  waited longer than **Max wait** (30 s unless you change it) is dropped rather than played late.
- **Priority talkgroups.** List the talkgroups that matter most, and their calls play ahead of the rest
  when calls are waiting. A call that is already playing is never cut off.
- **Hold a talkgroup from Discord.** When something important is happening, someone with permission types
  `/hold` and one or more talkgroups, and only those play until the hold runs out or someone types `/release`.
  See [Holding a talkgroup](#holding-a-talkgroup-from-discord). Off until you turn it on.
- **Mute a talkgroup from Discord.** A talkgroup that talks too much, or has interference, can be skipped for a while with
  `/mute`, and played again with `/unmute`. `/mutestream` skips every call for a while. See
  [Muting a talkgroup](#muting-a-talkgroup-from-discord). Off until you turn it on.
- **Steady loudness.** Each call is brought to about the same loudness, so quiet radio audio is easy to hear
  without turning Volume up, and loud calls don't jump out. Loud moments are eased, not cut off.
- **Shows what's playing.** While a call plays, the bot's status in Discord says "Playing" and the
  talkgroup's name (its number, if the recorder has no name for it).
- **Nobody listening, nothing played.** While no one else is in the voice channel, calls are skipped
  instead of piling up to play to an empty room. Turn this off to play regardless.
- **Encrypted calls are never played.**
- **Light.** Built to use little memory and CPU, so it suits a Raspberry Pi.

Each stream's card shows whether its bot is in the voice channel and how many calls it has heard,
played and dropped. The log says when a bot connects, can't join, or drops a call.

On the plugin's card in Trunk Recorder Pro, **Sent** counts the calls that were played, **Failed** the calls that
were dropped (they waited too long, or the bot wasn't in the channel), and **Skipped** the calls that no stream
wanted, that were encrypted, that were too short to play, or that came when nobody was in the voice channel.

## Installing

Needs a recent Trunk Recorder Pro (tested on 0.8.0). In Trunk Recorder Pro, open **Plugins**, find
**Discord Voice** in the store and install it. Or from a terminal, with the plugin's address:

    trunk-pro plugin install https://github.com/cofire719/trunk-plugin-discord-voice

Builds for Linux (x86_64 and ARM64, such as a Raspberry Pi with a 64-bit OS), macOS and Windows are on the
[releases page](https://github.com/cofire719/trunk-plugin-discord-voice/releases). Nothing else needs installing on Linux or macOS. On Windows it needs the Microsoft Visual C++ Redistributable, which most PCs already have.

## Setting up the bot

Each stream needs a Discord bot of your own. It's free and takes a few minutes. You do this once per bot.

1. Go to <https://discord.com/developers/applications> and choose **New Application**. Name it what
   people will see in the voice channel, such as "Scanner".
2. Open the **Bot** page and choose **Reset Token**. Copy the token. It's a password for the bot: keep it
   private, and never post it. You don't need any of the "privileged intents" switches.
3. Open **OAuth2**, then **URL Generator**. Tick the scope **bot**, then under permissions tick **View Channels**,
   **Connect** and **Speak**. Open the link it makes and add the bot to your server (you need the
   Manage Server permission there). To use the `/hold` commands, also tick the scope **applications.commands**
   (see below).
4. In Discord, open **Settings, Advanced** and turn on **Developer Mode**. Make a voice channel for the
   radio, press and hold it (or right-click) and choose **Copy Channel ID**.
5. In the plugin's settings, add a stream, paste the token and the channel ID, choose the system and
   talkgroups, and turn the plugin on.

The bot joins the channel as soon as the plugin starts and stays there.

A bot can sit in only one voice channel per server. For a second channel (fire in one, police in
another) make a second bot and add a second stream.

## Holding a talkgroup from Discord

When something important is going on, you can hear just that talkgroup. Turn on **Let people in Discord hold a
talkgroup** in the stream's settings and apply. The bot then adds three commands to your server:

| Command | What it does |
|---|---|
| `/hold talkgroup:8240` | Plays only that talkgroup. Every other call is skipped (shown as Skipped, "on hold") until the time is up. A call that is already playing is not cut off. The talkgroup box suggests talkgroups heard lately, with their names, as you type. Add `minutes:` to choose how long (up to 240) |
| `/hold talkgroup:8240,8241` | The same for several talkgroups (up to 10): put commas between them. After a comma, the box suggests the next one |
| `/release` | Ends the hold. Every call plays again |
| `/held` | Shows what is held, who asked, until when, and how many calls it has skipped so far. Only you see the answer |

A hold ends by itself, so a forgotten hold can't silence the channel overnight. When it does, the bot says so in the
voice channel's chat, if it may write there (give it **Send Messages** on that channel; it's not needed otherwise).
A new `/hold` replaces the one before it. When a hold ends, the log and the message in Discord say how many calls it skipped.

While talkgroups are held and nothing is playing, the bot's status says "hold:" and their names (if **Show the talkgroup in the
bot's status** is on).

**Who can use it.** `/hold` and `/release` work for people who can manage the server, and for anyone with a role you list in
**Who can hold or mute**. To get a role's ID, turn on Developer Mode (Settings, Advanced), open Server Settings, Roles, press and
hold (or right-click) the role and choose **Copy Role ID**. `/held` works for everyone. Anyone else who tries `/hold` is told they
can't, and nothing changes.

**Adding the commands to a bot you already set up.** The bot needs the **applications.commands** scope. On the
Developer Portal's **OAuth2**, **URL Generator** page, tick **bot** and **applications.commands** (and the same permissions as
before), open the link and choose your server. The bot stays in the channel. Then restart the plugin (or apply the settings).
If the bot lacks the scope, the log says so, and calls play as usual.

Turning the setting off removes its three commands from the server the next time the plugin starts.

A hold is by talkgroup number. If a stream plays more than one system and two of them use the same number, a hold applies to both.
Names you type that contain a comma can't be used in a list: use the numbers.

## Muting a talkgroup from Discord

A talkgroup that talks too much, or has interference, can drown out more interesting traffic. Turn on **Let people in Discord mute
talkgroups** in the stream's settings and apply. The bot then adds four more commands (it needs the **applications.commands** scope, as
described above):

| Command | What it does |
|---|---|
| `/mute talkgroup:4308` | Skips that talkgroup (shown as Skipped, "muted") until the time is up. A call that is already playing is not cut off. The talkgroup box suggests talkgroups heard lately. Add `minutes:` to choose how long (up to 1440, a day) |
| `/mute talkgroup:4308,4309` | The same for several talkgroups (up to 10 at a time, 25 muted at once): put commas between them |
| `/mutestream` | Skips every call (shown as Skipped, "muted: the whole stream") until the time is up. Add `minutes:` to choose how long |
| `/unmute talkgroup:4308` | Plays that talkgroup again. The box suggests the talkgroups that are muted, and "The whole stream" while it is muted. With no talkgroup, everything is unmuted, the whole stream too. `/unmute talkgroup:stream` ends only the stream mute |
| `/muted` | Shows what is muted (the whole stream first), who asked, until when, and how many calls each has skipped so far. Only you see the answer |

A mute ends by itself (after **Mute length, minutes**, 60 unless you change it), so a forgotten mute can't hide a talkgroup, or the
stream, for good. When it does, the bot says so in the voice channel's chat, if it may write there. Muting again starts the time over.
When mutes end, the log and the message in Discord say how many calls they skipped.

`/mute`, `/mutestream` and `/unmute` are for the same people as `/hold`. Between a hold and the mutes:

- A mute on a talkgroup does not stop a hold on it. While talkgroups are held, a held talkgroup plays even if it is muted, and the mute
  applies again when the hold ends.
- Muting the whole stream comes first. While it lasts, nothing plays, held or not, and the calls are counted on the mute, not the hold. The
  hold keeps running, and applies again when the stream mute ends.

Mutes are forgotten when the plugin restarts.

## Settings

| Setting | |
|---|---|
| Streams | Each is one bot in one voice channel. The list shows one line per stream; open one to edit it |
| On | Off: the stream stays in the list, but doesn't connect or play. A stream can be half set up while it's off |
| Name | What the status and log call it |
| System | The system to play, or "every system" |
| Talkgroups | The talkgroups to play. Empty: all of the system's |
| Bot token | From the Bot page (Reset Token). Kept in the recorder's settings and never written to its log |
| Voice channel ID | The channel to play into. Pasting the channel's link works too |
| Volume, percent | 100 is the loudness that "Even out the loudness" aims for (or as recorded, if that is off). Up to 400. Loud moments are eased towards the limit, not cut off |
| Even out the loudness | On (the default): each call is brought to about the same loudness before the volume applies. If you raised Volume to make up for quiet calls, lower it back towards 100 |
| Max wait, seconds | A call waiting longer than this for its turn is dropped |
| Priority talkgroups | Talkgroup numbers with commas between them, such as `4272, 4273`. Their calls play ahead of the others. Empty: none |
| Only play when someone is listening | On (the default): calls are skipped while nobody else is in the voice channel |
| Show the talkgroup in the bot's status | On (the default): the bot's status says which talkgroup is playing, and which are held while a hold is on |
| Let people in Discord hold a talkgroup | Off (the default). On: the bot adds the commands `/hold`, `/release` and `/held` to the server |
| Who can hold or mute | Role IDs with commas between them. People with one of these roles, and anyone who can manage the server, may use `/hold`, `/release`, `/mute`, `/mutestream` and `/unmute`. Empty: only people who can manage the server |
| Hold length, minutes | How long `/hold` lasts when it isn't told (30 unless you change it). Up to 240 |
| Let people in Discord mute talkgroups | Off (the default). On: the bot adds the commands `/mute`, `/mutestream`, `/unmute` and `/muted` to the server |
| Mute length, minutes | How long `/mute` and `/mutestream` last when they aren't told (60 unless you change it). Up to 1440 |

## If it doesn't work

The plugin's status says what's wrong:

| It says | What to do |
|---|---|
| Discord didn't accept the bot token | On the Bot page, choose Reset Token and paste the new token. Pasting it with "Bot " in front is fine |
| Discord can't find that channel for this bot | Check the channel ID, and that you added the bot to the server (setup step 3) |
| that channel isn't a voice channel in a server | You copied a text channel's ID. Use a voice channel's |
| can't join the voice channel | Give the bot View Channel, Connect and Speak on that channel (channel settings, Permissions), and check the channel isn't full |
| another stream uses the same bot token | Each stream needs its own bot |

If the bot is in the channel but you hear nothing, check that you haven't muted or server-deafened the bot,
that the channel's user limit isn't reached, and that calls are matching your system and talkgroups (the
card counts how many it heard).

## Please check first

Some agencies don't allow their radio traffic to be rebroadcast, and a Discord server may be public or
easy to join. Make sure you're allowed to share what you stream, and who can join your server.

## Building from source

    cargo build --release

Needs Rust and CMake. Opus, Discord's audio codec, is built from the source that comes with the crate.
Releases are built by the workflow in `.github/workflows`; tag `v<version>` to make one.

MIT license.
