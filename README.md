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
   Manage Server permission there).
4. In Discord, open **Settings, Advanced** and turn on **Developer Mode**. Make a voice channel for the
   radio, press and hold it (or right-click) and choose **Copy Channel ID**.
5. In the plugin's settings, add a stream, paste the token and the channel ID, choose the system and
   talkgroups, and turn the plugin on.

The bot joins the channel as soon as the plugin starts and stays there.

A bot can sit in only one voice channel per server. For a second channel (fire in one, police in
another) make a second bot and add a second stream.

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
| Volume, percent | 100 is as recorded. Raise it if calls are quiet; loud ones are held at the limit, not distorted |
| Max wait, seconds | A call waiting longer than this for its turn is dropped |
| Priority talkgroups | Talkgroup numbers with commas between them, such as `4272, 4273`. Their calls play ahead of the others. Empty: none |
| Only play when someone is listening | On (the default): calls are skipped while nobody else is in the voice channel |
| Show the talkgroup in the bot's status | On (the default): the bot's status says which talkgroup is playing |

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
