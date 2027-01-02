# Pianissimo practice interface

Open **Competencies** to browse curriculum coverage, launch check-ins, and
export a learner profile. [Competency curriculum](competency.md)

## Install and open

Build on the workstation with Rust, the AArch64 linker, the
`wasm32-unknown-unknown` target, Trunk, and Python 3. Trunk uses the
`wasm-bindgen` CLI version in `Cargo.lock`. The Pi needs the existing ALSA
runtime and systemd. The compiled WASM, JavaScript, CSS, and notation renderer
are served from the Pi and work on a LAN with no internet connection.

```sh
PI_HOST=piano-pi PIANISSIMO_WEB_BIND=192.168.1.189:8765 ./deploy.sh
```

Use the Pi's own address in the command. If unset on first deploy, the bind
address comes from the Pi end of the SSH connection and the port defaults to
8765. If the installation has Ethernet and Wi-Fi, choose the interface the
iPad can reach and use a stable address or DHCP reservation. The installer
uses a system web service when noninteractive sudo is available. With an
existing system recorder and no noninteractive sudo, it enables a systemd
user web service with lingering. `PIANISSIMO_WEB_SCOPE=system` or `user`
selects a particular scope. `SSH_CONFIG` can select an SSH config file.

Open the configured URL in Safari on the same LAN. Use **Share → Add to Home
Screen**, select **Open as Web App** if offered, and tap **Add**. The home-screen
shortcut still needs the Pi to be reachable over Wi-Fi. Pianissimo opens in
dark mode by default. Use **Light** or **Dark** in the header to switch. The
browser remembers your choice on that device.

### Settings

Deployment keeps an existing recorder unit, local overrides, and all existing
takes. It skips a recorder restart when the installed release is already
running. Web settings are in `~/.config/pianissimo/web.env` for user
installations or `/etc/pianissimo/web.env` for system installations. Edit that
file after the first deployment and restart only `pianissimo-web.service`.
Use `systemctl --user` for the user service.

| Setting | Default before deployment | Purpose |
| --- | --- | --- |
| `PIANISSIMO_WEB_BIND` | `127.0.0.1:8765` | Specific private IPv4 or loopback address and port |
| `PIANISSIMO_WEB_PREFIX` | `24` | Allowed IPv4 subnet prefix length for the bind address |
| `PIANISSIMO_WEB_HOSTNAME` | unset | Optional permitted HTTP hostname, set to `piano-pi.local` on first deployment |
| `PIANISSIMO_WEB_ASSETS` | `~/.local/share/pianissimo/web` | Trunk release directory |
| `PIANISSIMO_LESSON_FILE` | `~/.local/state/pianissimo/lesson.json` | Saved lesson and selected exercise |
| `PIANISSIMO_WEB_SOCKET` | `~/.local/state/pianissimo/web.sock` | Owner-only HTTP socket for the CLI |
| `PIANISSIMO_SOCKET` | `~/.local/state/pianissimo/metronome.sock` | Existing recorder control socket |
| `PIANISSIMO_REC_DIR` | `~/recordings` | Existing recorder output directory, read by the web service |

When the recorder uses a custom socket or recording location, point the web
service at the same paths. When changing the web socket, point the CLI at
the same location via `PIANISSIMO_WEB_SOCKET`.

The service accepts traffic from its configured subnet and checks the HTTP
Host, browser Origin, and Fetch Metadata headers. It uses plain HTTP and
trusts devices on that LAN to operate the piano and access recordings. Keep
the listener on a trusted network and leave the port off internet-facing
proxies and port forwards. SSH and the owner-only Unix socket provide local
agent access.

## Practice flow

The saved lesson and exercise selection are shared across connected clients
and survive a web-service restart. A first launch opens the example warm-up.
Clearing the lesson persists an empty selection. The clocks beside the lesson
name show elapsed session time and playing time for the selected exercise.
Once a session is open, MIDI key presses and releases drive the playing clock.
Gaps shorter than 30 seconds count when the next key event arrives. After
30 seconds of inactivity, the entire break is excluded and the clock resumes
automatically on the next key event. **Pause** and **Resume** are available for
an explicit break. Navigation preserves the total for each exercise and starts
a fresh playing interval on the new visit.

A repetition target set after a session has ended applies to the next one.
Finishing all exercises or choosing **End session** stops both clocks. A
session also ends when the lesson is replaced or cleared, when the web service
stops, or after two hours without playing, recording, or a practice action.
In the last case it ends at the time of the last activity. A new session
starts with fresh progress.

On the last exercise, **Next exercise** becomes **Finish**. It opens a closing
screen that lists each exercise as played, with its active time, or not played.
From there you can go back to any exercise or choose **Finish session**. Nothing
has to be played before finishing. The same screen appears whenever a session
ends, and then offers **Export session** and **Start new session**.

Choose **Load lesson** on the closing screen, or on the Practice page when no lesson is loaded, and
pick a JSON file from the device. The page checks it, says what is wrong if it can't be used,
and shows its exercises before **Use this lesson** replaces the current one. That ends an open
session and keeps its recordings. The button waits while a take is recording. A lesson without
[assessment targets](session-export.md) works, but its takes can't be compared with it.

Pianissimo sets the FP-10 to the exercise's target BPM when you load a
lesson, change exercises, or reconnect the piano. It waits if a take is
still recording and keeps the metronome's current running state. You can
adjust the tempo after the default is set. Use **Set metronome** to apply
the exercise meter along with its BPM. The FP-10 may convert its current
tempo when the meter changes, so this button applies the meter first.
The metronome strip keeps tempo, adjustments, and start/stop visible above
the lesson. Open **Settings** for direct tempo entry, meter, volume, and
presets.

Exercises with `"recording": true` show a **Record** button beside the
practice controls. **Stop recording** saves each non-empty take immediately.
**Keep take** dismisses the review, and **Discard take** moves that take and
its sidecar to `.trash/`. Starting another take keeps the previous one. The
record control is independent of the practice timer. You can stop an exercise
take after navigating to another exercise, and the name still reflects the
exercise where it began. The most recent take remains available for review
across browser reloads and web-service restarts. A recorder restart leaves the
files saved and clears the review prompt.

**Record** starts a session if none is running and enables note-driven timing,
so one tap is enough. During a session, the A0 gesture on the piano does the same
for a selected exercise with `"recording": true`. A gesture recording outside a
session, or on any other exercise, is saved without an exercise.

Takes are numbered per exercise within a session. A discarded take keeps its
number. Comments are optional and save when you leave the field: one per
exercise under the practice controls, and one per take in the review and on the
Recordings page.

Linked recordings use `YYYY-MM-DD_HH-MM-SS__lesson-id__exercise-id.mid`, with
a numeric collision suffix after the time when needed. Unguided recordings use
the timestamp-only name. The name without its extension is the take ID. The
JSON sidecar holds the complete exercise and the session progress.

Recordings shows the latest 10 sessions and the latest 30 published MIDI takes.
Takes without a readable sidecar, including those from before schema version 3,
use the MIDI track duration, and take the local timestamp and any lesson and
exercise IDs from the filename. They can't be exported with a session. Session
records from before schema version 2 aren't listed. Piano playback of takes is deferred. The recorder
continues to own MIDI recording and deletion.

## Session export

**Export session** downloads one ZIP named
`pianissimo-session-<UTC start>-<session ID>.zip` with the lesson, the session
results, and every kept take with its metadata. It is on the Practice page once a session
exists, and beside each session on the Recordings page. It is unavailable while
that session is recording. The archive explains itself to its reader: its
`README.md` is the [export format](session-export.md), which documents every
field, the timing model, and the limits of what the FP-10 reports.

Session records are JSON files in `sessions/` under the recordings directory.
They include the lesson as it was at the time, so later lesson edits don't
change an export.

## Session analysis

`pianissimo-analyse` runs on the workstation and measures the takes in an export:
tempo, evenness, missed and wrong notes, hesitations by bar and beat, pedalling,
and what an improvisation used. It prints JSON for an LLM or a script.

```sh
curl -fsS "$base/sessions"    # lists session IDs
curl -fsS -o session.zip "$base/sessions/2026-12-30_15-15-00/export"
cargo run --release --target x86_64-unknown-linux-gnu -p pianissimo-analysis -- session.zip
```

`$base` is the address under [Agent workflow](#agent-workflow). The
[analysis report](session-analysis.md) explains the fields, the method, and its
limits, and how to compare several sessions. The
[evaluation rubric](evaluation-rubric.md) turns a report into findings, and the
[player profile](player-profile.md) keeps track of what to work on, from an occasional
check-in with the lesson `benchmark-1`.

## Lesson format v1

Each host starts with no lesson and keeps its current selection in its local
state file. Load a JSON lesson on the host where you want to use it. The local
`lessons/` directory is ignored by Git.

Lessons have a numeric `schema_version` of `1`, a nonempty `title`, optional
`instructions`, and 1–64 `exercises`. Each exercise has a nonempty `title`
and accepts optional `instructions`, `tempo` (10–500 BPM), `meter` (such as
`4/4`), `repetitions` (1–99, default 1), and a `content` object. Exercises can opt in to recording with
`"recording": true`. A lesson and its exercises can each supply an optional
`id` of up to 32 lowercase letters, digits, and interior hyphens. Set
explicit IDs to keep recording links stable across title changes or exercise
reordering. Without an ID, Pianissimo derives one from the title, includes
the exercise position in the exercise ID, and stores it with the lesson. A meter can
be displayed even if the FP-10 cannot select it.

| `content.type` | Fields |
| --- | --- |
| `text` | `text` |
| `chords` | `symbols`, an array of 1–64 chord labels |
| `scale` | `key`, `mode`, `octaves` (1–4), `hands` (`left`, `right`, `both`) |
| `music_xml` | `xml`, a self-contained MusicXML `score-partwise` document, and optional `description` |

Use `music_xml` for a rhythm the student should read and play. Show durations,
rests, and ties in standard staff notation, including for single-note exercises.

An exercise can also carry optional `assessment` targets for an external
analyser: expected notes and chords with bar and beat positions, durations,
acceptable pitch classes, voicing constraints, timing tolerances, and acceptable
variations. An `improvisation` object marks notes the student chooses freely,
alone or over a prescribed part. Pianissimo validates and exports the targets. It
doesn't show them to the student or grade the take. The
[export format](session-export.md#assessment-targets) lists the fields.

Count limits and text byte limits are enforced by the shared Rust validator.
Titles are limited to 160 bytes, instructions and notation descriptions to
4,000, and exercise text to 8,000. MusicXML is limited to 192 KiB per exercise
and 384 KiB per lesson. The HTTP body is limited to 512 KiB. Unknown fields,
unsupported versions, malformed XML, DTDs, and external notation references
are rejected. All lesson text is rendered as text. Supply scores you are
authorized to use.

## Agent workflow

Send a lesson over SSH from the development host. The running iPad receives a
lesson update immediately.

```sh
ssh piano-pi '~/.local/bin/pianissimo lesson load -' < lessons/current.json
ssh piano-pi '~/.local/bin/pianissimo lesson status'
ssh piano-pi '~/.local/bin/pianissimo lesson next'
ssh piano-pi '~/.local/bin/pianissimo practice status'
ssh piano-pi '~/.local/bin/pianissimo lesson previous'
ssh piano-pi '~/.local/bin/pianissimo lesson clear'
```

An agent on the trusted LAN can use the same versioned HTTP contract.

```sh
base=http://192.168.1.189:8765/api/v1
curl -fsS -X PUT -H 'Content-Type: application/json' \
  --data-binary @lessons/current.json "$base/lesson"
curl -fsS "$base/state"
curl -fsS -H 'Content-Type: application/json' \
  -d '{"direction":"next"}' "$base/lesson/navigation"
```

| Method and path under `/api/v1` | Contract |
| --- | --- |
| `GET /state` | Recorder, selected lesson/exercise, and practice snapshot |
| `GET /lesson` | `{lesson, exercise_index}`, with a zero-based index and nullable lesson |
| `PUT /lesson` | Validated lesson JSON, selects its first exercise and starts fresh progress |
| `DELETE /lesson` | Clear the lesson and current practice progress |
| `POST /lesson/navigation` | `{"direction":"next"}` or `{"direction":"previous"}` |
| `GET /practice` | Practice phase, elapsed `session_us`, session-wide playing `active_us`, current `exercise_active_us`, remaining activity indicator time in `recent_playing_us`, and repetitions |
| `POST /practice` | `{"action":"start"}`, `pause`, `resume`, `complete` (one repetition), `finish_session`, `{"action":"repetitions","count":5}`, or `{"action":"comment","exercise_id":"…","comment":"…"}` |
| `POST /metronome` | Tagged JSON commands `running` with `running`, `tempo` with `bpm`, `adjust_tempo` with `delta`, `meter` with `meter`, `volume` with `volume`, or `target` with `bpm` and `meter`. Success is HTTP 204 after instrument readback. |
| `GET /recordings` | Recent recording metadata and stable IDs |
| `POST /recordings/capture` | `start` or `stop` with an `exercise` object of `lesson_id`, `exercise_id`, `lesson_title`, and `exercise_title`. `keep` or `discard` takes the saved review `id`. `comment` takes a take `id` and `comment`, and an empty comment clears it. Start must match the selected opt-in exercise. |
| `GET /recordings/{id}/midi`, `GET /recordings/{id}/metadata` | File downloads by listed ID |
| `GET /sessions` | Recent session records, newest first |
| `GET /sessions/{id}/export` | Session ZIP. HTTP 409 while that session is recording |
| `GET /events` | WebSocket upgrade for state synchronization |

Validation and operation errors use JSON `{message}`. HTTP 413 signals a
request that exceeds the body limit, 422 signals invalid domain data or
an unavailable practice action, 409 signals a concurrent metronome command,
and 503 signals a failed recorder operation. After a target command reports
an error, read back the state because the meter might already have changed.

Each WebSocket text message has a `revision`, `event`, and event-specific
`data` when applicable. The first frame after each connection is `snapshot`
with the same state as `GET /state`. The ordered updates are `piano`,
`metronome`, `recording`, `lesson_changed`, `practice`, and
`operation_failed`. `heartbeat` keeps the current revision. A lagging client
receives a fresh snapshot. Treat revisions as scoped to one web-service
process. The web process reads cached observations from the existing private
recorder socket and fans them out to every browser. The daemon is the only
process that ordinarily reads or writes the FP-10. The contracts live in
`pianissimo-domain` for reuse by a future agent adapter.

## Verification

Run native tests on the workstation and build the browser bundle.

```sh
cargo test --target x86_64-unknown-linux-gnu
./build.sh
```

`tests/workflow.mjs` runs the complete practice workflow on the workstation:
the real recorder and web service, a browser, and `examples/simulated-fp10.rs`
in place of the piano. It records from the page and from the piano, restarts both
services, exports and analyses the session, and compares every recorded message and metronome
change with the time at which the simulated piano produced it. It needs `/dev/snd/seq` and Playwright, and uses
temporary directories only. Set `PLAYWRIGHT_MODULE` to Playwright's `index.mjs`
if Node can't resolve the package.

```sh
cargo build --target x86_64-unknown-linux-gnu --all-targets
(cd crates/frontend && trunk build --release --locked)
node tests/workflow.mjs
```

`tests/browser.mjs` uses Playwright from the development host. Run it with
`PIANISSIMO_TEST_URL` pointing at an isolated service. Both browser tests use
Firefox unless `PIANISSIMO_BROWSER` selects another engine. It temporarily replaces the lesson,
exercises practice controls, renders MusicXML, checks browser reconnection
and representative viewports, and blocks requests to other origins.
`PIANISSIMO_TEST_CLI` can point at a local CLI using the matching Unix socket.
For the deployed Pi, `PIANISSIMO_TEST_SSH=piano-pi` exercises SSH lesson
loading. While the piano is idle, `PIANISSIMO_TEST_HARDWARE=1` additionally
checks browser metronome operations against fresh FP-10 readback and restores
the original piano settings.

On the Pi, run the isolated hardware suite while the piano is idle to
exercise recording, the web bridge, and daemon recovery with the real FP-10
and ALSA. Copy `tests/fp10-hardware.py` to the Pi before running it.

```sh
flock -x /tmp/roland-fp10-midi.lock python3 fp10-hardware.py \
  ~/.local/bin/pianissimo ~/.local/bin/pianissimo-web ~/.local/share/pianissimo/web
```

Open the metronome view in Safari for the physical check. Adjust the tempo on
the FP-10 and verify the displayed value. Power the piano off, observe the
disconnected status, and power it back on. The page should resume control once
it receives the new instrument snapshot.

On December 30, 2026, the deployed recorder detected the FP-10 disconnect and
reconnected six seconds later within the same process. The web API then
reported the instrument ready at 108 BPM.
