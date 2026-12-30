# pianissimo

A small Rust daemon that records MIDI from a **Roland FP-10** on a Raspberry Pi
and saves it as Standard MIDI Files, organised by date. You control it from the
piano keyboard, and there's no screen.

## How it works

Hold a control key on its own for ~3 seconds. Playing any other note cancels the
hold, so a gesture can't fire in the middle of a piece:

| Gesture | Action | Chirp |
|---------|--------|-------|
| Hold **lowest key (A0)** | start / stop recording | rising = started, falling = stopped |
| Hold **highest key (C8)** | delete the most recent recording | low descending = deleted, flat two notes = nothing to delete |

The control gestures are never written into the recording, and leading/trailing
silence is trimmed (file starts at the first note, ends at the last).

Delete is intentionally limited: it only removes the most recent file, and only
within 60 s of it being saved. After that, the take stays put. Deleted files are
moved to `~/recordings/.trash/` rather than erased, so a misfire is recoverable.

Recordings land in:

```
~/recordings/2026/2026-06-01/2026-06-01_14-30-05.mid
```

## Layout

| Path | Purpose |
|------|---------|
| `src/main.rs` | daemon lifecycle and reconnection |
| `src/midi.rs` | ALSA transport for recording and FP-10 SysEx |
| `src/recording.rs`, `src/practice.rs` | recording gestures, MIDI files, and practice sidecars |
| `src/metronome.rs`, `src/control.rs` | metronome control and local socket/CLI |
| `src/bin/fp10-probe.rs` | standalone USB MIDI diagnostic |
| `.cargo/config.toml` | default build target = Pi (aarch64) + cross linker |
| `sysroot/` | aarch64 `libasound` vendored from the Pi (for cross-linking) |
| `build.sh` | cross-compile (sets the pkg-config shim env) |
| `deploy.sh` | build + copy binary & unit to the Pi + restart the service |
| `pianissimo.service` | systemd unit template (runs as the deploy user, group `audio`) |
| `pull-render.sh` | **PC-side**: back up takes from the Pi + render them to audio |

## Build & deploy

This is developed on an x86_64 host and cross-compiled for the Pi.

```sh
./build.sh                 # -> target/aarch64-unknown-linux-gnu/release/pianissimo
./deploy.sh                # build, ship to piano-pi, (re)start the service
PI_HOST=otherhost ./deploy.sh   # different ssh host
```

### One-time host prerequisites

```sh
rustup target add aarch64-unknown-linux-gnu
# aarch64 cross linker (Arch): pacman -S aarch64-linux-gnu-gcc
```

The aarch64 `libasound` under `sysroot/` was copied from the Pi:
`/usr/lib/aarch64-linux-gnu/libasound.so.2.0.0`. Refresh it only if the Pi's
ALSA major version changes.

## Configuration (env / unit file)

| Variable | Default | Meaning |
|----------|---------|---------|
| `PIANISSIMO_PORT_MATCH` | `Roland` | substring of the ALSA MIDI port name |
| `PIANISSIMO_LOW_NOTE` | `21` | record-toggle key (A0) |
| `PIANISSIMO_HIGH_NOTE` | `108` | delete-last key (C8) |
| `PIANISSIMO_HOLD_SECONDS` | `3.0` | how long to hold a gesture key |
| `PIANISSIMO_DELETE_WINDOW_SECONDS` | `60.0` | how soon after saving a take it can still be deleted |
| `PIANISSIMO_REC_DIR` | `~/recordings` | output directory |
| `PIANISSIMO_MIDI_LOCK` | `/tmp/roland-fp10-midi.lock` | advisory lock shared with USB diagnostics |
| `PIANISSIMO_SOCKET` | `~/.local/state/pianissimo/metronome.sock` | absolute local socket path, shared by daemon and CLI |

## Operating it on the Pi

```sh
systemctl status pianissimo         # is it running / connected?
journalctl -u pianissimo -f         # live log (START/STOP lines)
ls ~/recordings/$(date +%Y)/$(date +%Y-%m-%d)/
```

## FP-10 metronome

Run these commands as the service user on the Pi. The FP-10 plays its own
metronome, including while Pianissimo is recording. The daemon uses the
`piano-sysex` crate for FP-10 identity, SysEx framing, and metronome commands.
[Crate on crates.io](https://crates.io/crates/piano-sysex)

```sh
pianissimo metronome status
pianissimo metronome start
pianissimo metronome stop
pianissimo metronome toggle
pianissimo metronome tempo 85
pianissimo metronome tempo +5
pianissimo metronome tempo -5
pianissimo metronome beat 4/4
pianissimo metronome volume 5
```

Replies are JSON with running state, BPM, tempo unit, meter, volume (1–10),
and downbeat accent. Tempo commands accept 10–500 BPM in the piano's unit
for its current meter. For example, 4/4 uses quarter notes and 6/8 uses
dotted quarters. A meter change can change the reported BPM. Commands check the actual USB MIDI state and
return a nonzero exit status with details if they cannot verify an operation.
Pianissimo polls the piano roughly twice per second to pick up physical
controls. An unsupported instrument or absent piano returns an error while
the recording service continues to run.

The owner-only Unix socket also accepts these commands without the
`pianissimo metronome` prefix. Send one newline-terminated UTF-8 command per
connection. The daemon sends one JSON line containing `ok` and either
`state` or `error`, then closes the connection. When overriding the socket
path, use a directory writable only by the service account.

### Practice sidecars

Each take has a sibling `.json` file with schema `version: 1`. It contains
UTC start and stop timestamps, elapsed microseconds, and the most recently
observed metronome state at recording start. Changes include their UTC
observation timestamp, their microsecond offset from recording start, and
the observed state. A `null` state marks an unavailable observation.

`midi_zero_offset_us` is the elapsed time from recording start to MIDI tick
zero after leading silence is trimmed. Subtract it from a change offset to
place the observation on the trimmed timeline. These are observation
timestamps rather than beat-phase measurements. MIDI still uses its original
fixed-tempo timebase, independently of the metronome's BPM.

The delete gesture moves both files to `.trash/`. Backup includes sidecars
and rendering continues to consume only the MIDI files.

See the USB diagnostics, instrument mapping, and test procedure in
[FP-10 protocol notes](docs/fp10-protocol.md).

## Backup + audio rendering (on the PC, on demand)

The Pi only records MIDI. Rendering to audio happens on the workstation, which
has enough RAM for the full Salamander Grand Piano SoundFont (a Pi can't load the
1.2 GB font). `pull-render.sh` handles backup and rendering together:

```sh
./pull-render.sh
```

1. rsync new `.mid` takes from the Pi into `~/Music/piano/`, mirroring the date
   tree and propagating deletes. This is the off-Pi backup.
2. Render any take that's missing audio to a sibling `.flac` (the archive copy)
   with FluidSynth + Salamander, peak-normalized to −1 dBFS so soft takes stay
   audible without flattening the dynamics, then a 320 kbps `.mp3` for sharing
   over Signal and the like. It only writes files that don't already exist.
3. Prune any `.flac`/`.mp3` whose `.mid` was deleted on the Pi.

One-time setup on the PC: FluidSynth + ffmpeg installed, and the SoundFont at
`~/.local/share/soundfonts/SalamanderGrandPiano-V3.sf2` (full Salamander SF2,
public domain, from [FreePATS](https://freepats.zenvoid.org/Piano/acoustic-grand-piano.html)).

Tunables (env): `PIANISSIMO_LIB`, `PIANISSIMO_SOUNDFONT`, `PIANISSIMO_TARGET_PEAK_DB`,
`PIANISSIMO_RENDER_SR`, `PIANISSIMO_MP3_BITRATE` (set empty to skip MP3), `PI_HOST`.

The service auto-starts at boot and reconnects on its own if the piano is powered
off/unplugged. If it shuts down mid-recording, the in-progress take is flushed to
disk first.
