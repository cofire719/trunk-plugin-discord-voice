# Changelog

## [0.6.0]

- **Mute the whole stream from Discord.** The new `/mutestream` skips every call for a while, with `minutes:` to choose how long (it uses
  **Mute length, minutes** otherwise, and ends by itself). It comes with the other mute commands, so it is on when **Let people in Discord
  mute talkgroups** is. `/unmute` with nothing chosen ends it along with the talkgroup mutes, the box under `/unmute` offers "The whole
  stream" while it is muted, and `/unmute talkgroup:stream` ends only the stream mute. `/muted` lists it first.
- Muting the whole stream comes before a hold: nothing plays, held or not, until the mute ends, and the hold applies again after. The
  skipped calls are counted on the mute.
- Discord Voice now adds `/mutestream` to the server when the mute commands are on. Nothing needs changing in the settings.

## [0.5.1]

- The macOS build is back. 0.5.0 was published without its macOS archive. Nothing else changed.

## [0.5.0]

- **Mute talkgroups from Discord.** New slash commands, off until you turn on **Let people in Discord mute talkgroups**: `/mute` skips the
  talkgroups you name (up to 10 at a time) for a while, `/unmute` plays them again (with no talkgroup, all of them), and `/muted` shows what is
  muted and how many calls each has skipped. Use it for a talkgroup that talks too much or has interference. A mute ends by itself
  (**Mute length, minutes**, 60 unless you change it, up to 1440), and the log and Discord say how many calls it skipped.
- A hold comes first: a held talkgroup plays even if it is muted, and the mute applies again when the hold ends.
- The setting **Who can hold** is now **Who can hold or mute**. It decides who may use `/mute` and `/unmute` too. Nothing needs changing.

## [0.4.0]

- **Hold more than one talkgroup.** `/hold talkgroup:8240,8241` plays only those talkgroups (up to 10). The talkgroup box suggests
  talkgroups heard lately, and after a comma it goes on to the next one.
- **The bot's status shows the hold.** While talkgroups are held and nothing is playing, the status says "hold:" and their names, so
  anyone who joins the channel can see why only some calls play. It follows the existing setting **Show the talkgroup in the bot's
  status**.
- **Skipped calls are counted.** The log says how many calls a hold skipped when it ends (by `/release`, by running out, or because a new
  `/hold` replaced it), and so do the messages in Discord. `/held` shows the count so far.
- Release routine for the maintainer: added RELEASING.md.

## [0.3.0]

- **Hold a talkgroup from Discord.** New slash commands, off until you turn on **Let people in Discord hold a talkgroup**:
  `/hold talkgroup:8240` plays only that talkgroup for a while (30 minutes unless you choose, up to 240; it ends by itself),
  `/release` goes back to every call, and `/held` shows what is held. The talkgroup box suggests talkgroups heard lately, with their
  names. People who can manage the server may use it, and so may anyone with a role listed in **Who can hold**. A call that is
  already playing is never cut off. The bot needs the **applications.commands** scope; see the README. Without it the log says so
  and calls play as before.
- **Calls are louder and steadier.** Radio audio comes out of the recorder quiet, and calls differ in level, so the volume had to be
  set very high (the setting stopped at 400, and anything above it was quietly treated as 400). New setting **Even out the loudness**
  (on by default) brings each call to about the same loudness before **Volume** applies. **If you raised Volume to make up for quiet
  calls, lower it back towards 100 after updating.**
- **Loud calls are no longer cut off.** A call that went past full scale was clipped, which sounds harsh. It is now eased towards the
  limit instead.
- The bot needs no new permissions. (Telling the voice channel that a hold ran out needs **Send Messages** there, and is skipped if the
  bot can't.)

## 0.2.2

The macOS build is back: this release includes the Mac archive. No code changes.

## [0.2.1]

- **A stream that isn't finished no longer stops the others.** A stream with a bot token but no voice channel (or the
  channel but no token), such as one added before its channel exists, is now left out with a note in the log and the
  status, and the streams that are set up keep playing. Before, it stopped the whole plugin with "isn't a channel ID".

## [0.2.0]

- **The bot's status says which talkgroup is playing** ("Playing" and the talkgroup's name, or its number if the
  recorder has no name). It's cleared after a quiet spell. Setting: **Show the talkgroup in the bot's status**
  (on by default).
- **Priority talkgroups.** Calls on the talkgroups you list play ahead of the calls waiting; a call that is playing
  is never cut off. When too many calls are waiting, the oldest ordinary call is dropped first.
- **Nothing is played to an empty channel.** While nobody else is in the voice channel, calls are skipped (shown as
  Skipped, with the reason) instead of building up a backlog. Setting: **Only play when someone is listening**
  (on by default). If the plugin can't tell who is in the channel, it plays the calls.
- The bot needs no new permissions.

## [0.1.1]

The plugin's card in Trunk Recorder Pro now counts calls: Sent (played), Failed (dropped) and Skipped (not for any
stream, encrypted, or too short). It also shows whether each bot is in its channel, when a call last played, the last
error, and how long calls wait for their turn.

## [0.1.0]

First release. Streams call audio into a Discord voice channel with a bot of your own: one stream per bot and
channel, each with its own system, talkgroups, volume and max wait. Calls play whole, after they end, one at a time.
