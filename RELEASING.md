# Releasing

A release is a tag. Pushing a tag `v<version>` (the version in `Cargo.toml`) starts the **Release** workflow, which builds the
plugin for every platform Trunk Recorder Pro runs on and publishes the GitHub release with its `SHA256SUMS`, manifest and
build attestations.

The macOS archive is built on a **self-hosted Mac**, not on GitHub's machines (its Mac runners were often queued for hours). That Mac
is not kept running: bring its runner online before you tag, and stop it when the build is done.

## Checklist

1. Bump the version in `Cargo.toml` (and `Cargo.lock`), describe the change in `CHANGELOG.md`, and push. Wait for CI to pass.
2. **On the Mac:** bring the runner online. In a Terminal window (leave it open):

   `cd ~/actions-runner && caffeinate -i ./run.sh`

   Wait for `Listening for Jobs`. `caffeinate` keeps the Mac awake while it builds.
3. **On the machine you release from:** tag and push.

   `git tag v<version> && git push origin v<version>`

4. Watch it with `gh run list`. The Linux and Windows builds finish in minutes. The macOS build takes about half an hour on an older
   Intel Mac.
5. When the run has finished, stop the runner (Ctrl+C in that Terminal window).
6. Check the release has all of its files with `gh release view v<version> --json assets --jq '.assets[].name'`: an archive for each
   of Linux x86_64, Linux aarch64, macOS and Windows, the manifest, and `SHA256SUMS`.
7. Nothing to submit. The registry finds new releases of a plugin it has already approved, checks them and lists them by itself within
   about an hour. To see it listed:
   `gh api repos/TrunkRecorder/plugins/contents/plugins/discord-voice.json --jq .content | base64 -d | grep -o '"version": *"[^"]*"'`
   (A pull request is needed only to list a new plugin the first time: `./add-release <repository URL> v<version>`, then
   `./check plugins/<id>.json`, and open it with the entry, `index.json` and `approved.json`.)

## Good to know

- If the runner is not online, the other platforms still build and the release is published without the macOS archive. Don't re-tag
  to add it afterwards: the registry pins the checksums of what was published. Make the next version instead.
- The Mac needs Xcode's command line tools, Rust with both Apple targets (`aarch64-apple-darwin` and `x86_64-apple-darwin`), and CMake
  (Opus is built from source). After installing or moving any of them, run `./env.sh` in the runner's folder so the runner knows
  where they are.
- Start the runner from a new Terminal window on the Mac. The build finds CMake through that window's PATH, so CMake's folder must be on
  the PATH in every window (a line in `~/.zshrc`). A release built without it fails within minutes with "is `cmake` not installed?", and is
  then published without its macOS archive.
- Only the macOS job of this workflow uses the runner. Keep it that way: the repository is public, so other workflows, and pull
  requests, must stay on GitHub's machines.
- To retire the runner: in the runner's folder, `./config.sh remove --token <a removal token>` (made with
  `gh api -X POST repos/<owner>/<repo>/actions/runners/remove-token --jq .token`), or delete it on the repository's Settings, Actions,
  Runners page.
