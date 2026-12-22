# Changelog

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
