# beep-away

Your smoke alarm can have a low battery. It can't have the floor.

`beep-away` filters your mic for smoke-alarm chirps and sends the result to a virtual microphone. It buffers 40 ms so it can mute the beginning of a chirp after confirming the tone. By default it searches from 2.8 to 3.8 kHz and holds the mute for 180 ms after the tone.

## Install

Build from this checkout with `cargo install --locked --path .`.

The release workflow packages macOS (Apple Silicon and Intel) and Linux (x86-64 and ARM64). Run the workflow manually on a branch to build and test without publishing, or push a matching `v<version>` tag to create a release. Once the release exists, run `cargo binstall --git https://github.com/sshmendez/beep-away beep-away` with repository access. A public release and a crates.io listing enable `cargo binstall beep-away`. [Cargo Binstall metadata](https://github.com/cargo-bins/cargo-binstall/blob/main/SUPPORT.md)

## macOS

The release binaries target macOS 14.6 and later. Install BlackHole 2ch and reboot. [BlackHole Homebrew cask](https://formulae.brew.sh/cask/blackhole-2ch)

```sh
brew install --cask blackhole-2ch
```

After rebooting, run `beep-away` from Terminal and allow microphone access if macOS prompts. Choose **BlackHole 2ch** as your call app's microphone and keep playback on your speakers or headphones. If the current input is BlackHole, use `--source` to pick your physical mic. The mic needs to support 44.1 or 48 kHz.

## Linux

Use PipeWire-Pulse or PulseAudio with the `pactl`, `parec`, and `pacat` tools. These come in `pulseaudio-utils` on Debian, Ubuntu, and Fedora.

Run `beep-away`, then select **Beep Away** in Discord, OBS, or your other audio app.

## Tune the detector

```sh
beep-away --list-sources
beep-away --source "YOUR MICROPHONE" --dry-run
beep-away --low-hz 2950 --high-hz 3350 --min-db -50 --hold-ms 250
```

Dry run prints detections without sending audio to a virtual mic. Other sounds in the same band can trigger the detector, and some chirps fall outside it. Press Ctrl+C to quit.

## Verify a local archive with cargo binstall

Run `rustup target add <target>` for the appropriate release target, then run `scripts/package.sh` and start a server bound to localhost.

```sh
python3 -m http.server 8777 --bind 127.0.0.1 --directory dist
```

From a second terminal in this checkout, install the archive.

```sh
cargo binstall --no-confirm --allow-insecure-http --strategies crate-meta-data \
  --manifest-path Cargo.toml \
  --pkg-url 'http://127.0.0.1:8777/{ name }-v{ version }-{ target }.tar.gz' beep-away
```
