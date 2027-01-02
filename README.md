# pianissimo

A small Rust daemon that records MIDI from a **Roland FP-10** on a Raspberry Pi
and saves it as Standard MIDI Files, organised by date. The piano keyboard
controls recording. The optional LAN web interface adds FP-10 metronome
controls, guided practice, and recording downloads. It exports a practice session
as a ZIP that a person, an LLM, or a MIDI analyser can assess.

## How it works

Hold a control key on its own for ~3 seconds. Playing any other note cancels the
hold, so a gesture can't fire in the middle of a piece:

| Gesture | Action | Chirp |
|---------|--------|-------|
| Hold **lowest key (A0)** | start / stop recording | rising = started, falling = stopped |
| Hold **highest key (C8)** | delete the most recent recording | low descending = deleted, flat two notes = nothing to delete |

The control gestures are never written into the recording, and leading/trailing
silence is trimmed (file starts at the first note or pedal event, ends at the
last). A key or pedal still down when recording stops is released at that moment.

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
| `src/midi.rs`, `src/metronome.rs` | ALSA transport and FP-10 control via `piano-sysex` |
| `src/recording.rs`, `src/metronome_log.rs`, `src/exercise_capture.rs` | recording gestures, MIDI files, and take metadata |
| `src/control.rs`, `src/agent.rs` | recorder socket and SSH-friendly CLI |
| `crates/domain` | shared lesson validation, API types, and WebSocket events |
| `crates/web` | Axum server, practice sessions, lesson state, recording library, and session export |
| `crates/analysis` | **PC-side**: `pianissimo-analyse`, which measures the takes in session exports, checks evaluations of them, and keeps a player profile |
| `crates/frontend` | Leptos CSR interface, CSS, and bundled MusicXML renderer |
| `src/bin/fp10-probe.rs` | standalone USB MIDI diagnostic |
| `examples/simulated-fp10.rs` | stand-in for the piano, used by `tests/workflow.mjs` |
| `.cargo/config.toml` | default build target = Pi (aarch64) + cross linker |
| `sysroot/` | aarch64 `libasound` vendored from the Pi (for cross-linking) |
| `build.sh` | cross-compile the binaries and build the WASM frontend |
| `deploy.sh` | install the binaries, frontend assets, and web service on the Pi |
| `pianissimo.service`, `pianissimo-web.service` | systemd unit templates |
| `pull-render.sh` | **PC-side**: back up takes from the Pi + render them to audio |

## Build & deploy

This is developed on an x86_64 host and cross-compiled for the Pi.

```sh
./build.sh                 # native Pi binaries and target/pianissimo-web/
./deploy.sh                # build and deploy to piano-pi
PI_HOST=otherhost ./deploy.sh   # different ssh host
```

### One-time host prerequisites

```sh
rustup target add aarch64-unknown-linux-gnu wasm32-unknown-unknown
cargo install trunk --locked
# Python 3 is used by the Trunk build hook.
# aarch64 cross linker (Arch): pacman -S aarch64-linux-gnu-gcc
```

The aarch64 `libasound` under `sysroot/` was copied from the Pi:
`/usr/lib/aarch64-linux-gnu/libasound.so.2.0.0`. Refresh it only if the Pi's
ALSA major version changes.

Open the URL printed by deployment in Safari on the same LAN. To pin it, tap
**Share → Add to Home Screen**, turn on **Open as Web App** if offered, then
tap **Add**. The setup guide covers LAN settings, lesson examples, and test
commands. [Practice interface and agent API](docs/practice-web.md)

Load a MusicXML score to listen through the FP-10, loop a passage, or record
one hand with the other supplied by Pianissimo.
[MusicXML reference playback](docs/reference-playback.md)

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
metronome, including while Pianissimo is recording.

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
and downbeat accent. Tempo writes accept 10–500 BPM within the current
meter's hardware range. BPM uses the piano's unit for its current meter. For
example, 4/4 uses quarter notes and 6/8 uses dotted quarters. A meter change
can change the reported BPM. Commands check the actual USB MIDI state and
return a nonzero exit status with details if they cannot verify an operation.
Pianissimo polls the piano roughly twice per second to pick up physical
controls. An unsupported instrument or absent piano returns an error while
the recording service continues to run.

The owner-only Unix socket also accepts these commands without the
`pianissimo metronome` prefix. Send one newline-terminated UTF-8 command per
connection. The daemon sends one JSON line containing `ok` and either
`state` or `error`, then closes the connection. When overriding the socket
path, use a directory writable only by the service account. The web service
uses the socket's `observe` command to fetch the cached recorder snapshot.
That command sends one `Recorder` JSON object and performs no additional MIDI
queries.

### Practice sidecars

Each take has a sibling `.json` file with `schema_version: 3`. It holds the
recording times, the metronome state at the start and each change, an optional
comment, and, for a take made during a practice session, the session, the take
number, the complete exercise, and the progress at the start and stop.

MIDI events and metronome observations share one monotonic clock. The MIDI file
keeps every event unquantized at 50 µs per tick, and `midi_zero_offset_us` places
tick zero on that clock. Metronome changes are found by polling, so each carries
the interval in which it happened. The FP-10 doesn't report when its metronome
clicks, so `metronome_beats_us` is null rather than estimated. The
[export format](docs/session-export.md) documents every field.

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

1. Copy the Pi's entire recordings tree into `/mnt/data/pianissimo/`, preserving
   the `YYYY/YYYY-MM-DD/` layout and `.trash/` for recovery. Existing archive
   files are kept regardless of what is on the Pi. Mount `/mnt/data` first or
   choose a different archive directory with `PIANISSIMO_LIB`.
2. Render any take outside `.trash/` that's missing audio to a sibling `.flac`
   with FluidSynth + Salamander, peak-normalized to −1 dBFS so soft takes stay
   audible without flattening the dynamics, then a 320 kbps `.mp3` for sharing
   over Signal and the like. The script copies the recordings even if the
   SoundFont is missing.

One-time setup on the PC: FluidSynth + ffmpeg installed, and the SoundFont at
`~/.local/share/soundfonts/SalamanderGrandPiano-V3.sf2` (full Salamander SF2,
public domain, from [FreePATS](https://freepats.zenvoid.org/Piano/acoustic-grand-piano.html)).

Tunables (env): `PIANISSIMO_LIB`, `PIANISSIMO_SOUNDFONT`, `PIANISSIMO_TARGET_PEAK_DB`,
`PIANISSIMO_RENDER_SR`, `PIANISSIMO_MP3_BITRATE` (set empty to skip MP3), `PI_HOST`.

The service auto-starts at boot and reconnects on its own if the piano is powered
off/unplugged. If it shuts down mid-recording, the in-progress take is flushed to
disk first.
