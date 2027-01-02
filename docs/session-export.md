# Pianissimo session recording and export

**Proposed design.** The running application writes session schema 2 and take
schema 3. The format below is session schema 3 and requires changes to the
recorder, web service, export writer, and analyzer.

For an existing schema 2 archive, start at `session.json` and follow each
`takes` entry to its MIDI and metadata. The metadata embeds the exercise.
Convert absolute MIDI ticks to microseconds since take start with
`midi_zero_offset_us + tick * midi_tick_us`. The take metadata lists
recorder-generated releases separately. Current archives also include versioned
check-in evidence in `competency.json` and its guide in `COMPETENCY.md`.
See the [competency curriculum](competency.md) for the assessment contract.

MusicXML reference playback adds optional `reference` windows to take schema 3.
The original student MIDI remains separate. The windows identify the supplied
hands, passage and tempo against the take's monotonic timebase. A source score
that differs from the exercise snapshot is embedded under `reference_sources`.
See the [reference playback metadata](reference-playback.md#timing-midi-and-recording).

An example of the current take metadata, with a shortened exercise:

```json
{
  "schema_version": 3,
  "session_id": "2026-12-30_10-15-00",
  "take_id": "2026-12-30_10-20-05__warm-up__four-steady-beats",
  "take_number": 1,
  "lesson_id": "warm-up",
  "lesson_title": "Warm-up",
  "exercise": {"id": "four-steady-beats", "title": "Four steady beats", "tempo": 60, "meter": "4/4", "repetitions": 3},
  "recording_started_at": "2026-12-30T15:20:05.104200Z",
  "recording_stopped_at": "2026-12-30T15:20:31.604200Z",
  "elapsed_us": 26500000,
  "student_comments": "Rushed the last bar.",
  "completed_repetitions": 2,
  "progress_at_start": {"target_repetitions": 3, "completed_repetitions": 0, "session_elapsed_us": 305104000, "active_practice_us": 241000000},
  "progress_at_stop": {"target_repetitions": 3, "completed_repetitions": 2, "session_elapsed_us": 331604000, "active_practice_us": 267500000},
  "timing": {"midi_events": "measured", "metronome_changes": "estimated", "metronome_beats": "unavailable"},
  "midi_zero_offset_us": 2310450,
  "midi_tick_us": 50,
  "pedals_at_start": {},
  "released_by_recorder": {"notes": [], "pedals": [64]},
  "metronome_at_start": {
    "observed_at_us": -212000,
    "state": {"bpm": 60, "tempo_unit": "quarter", "beat": "4/4", "volume": 5, "running": false, "accented": true}
  },
  "metronome_changes": [
    {
      "not_before_us": 640000,
      "observed_at_us": 1471000,
      "state": {"bpm": 60, "tempo_unit": "quarter", "beat": "4/4", "volume": 5, "running": true, "accented": true}
    }
  ],
  "metronome_beats_us": null
}
```

## Recommendation

Capture MIDI continuously from **Start session** to **End session**. Write MIDI
and markers to one ordered session journal, partitioned into independently
readable chunks. Index every exercise visit, with its effective targets and
the state needed to analyze it on its own. A visit begins each time the student
opens an exercise, including a return to an exercise already visited.

Use the lesson UI to mark changes of task and deliberate assessment intent.
Use score alignment after the session to find ordinary practice attempts and
repetitions. Preserve aborted attempts, false starts, noodling, and quiet
intervals, since they help explain how the student got to the final performance.

| Approach | Evaluation trade-off |
| --- | --- |
| Continuous file alone | Preserves the whole chronology. Every reviewer has to find the relevant range and reconstruct the exercise, click, and pedal state. |
| Separate recordings started by the student | Easy to open and identify when labeled. Misses early playing, discarded starts, and informal practice. Starting every recording adds friction and can change how the student plays. |
| Automatic files cut by silence | Easy to store and seek. Rests, slow transitions, and thinking breaks can look like boundaries. Held notes and pedal tails can cross any cut. |
| Continuous capture with explicit markers and indexed chunks | Preserves the chronology and makes a visit directly readable. The exporter computes boundary state once, so downstream tools share the same inputs. |

## Current architecture

- The MIDI daemon stamps incoming channel messages with `Instant` on receipt.
  A browser action or a held low piano key toggles a take. Start context links it
  to the exercise then selected. Finishing can add synthetic releases, and the
  low-key gesture is removed. Review can discard a take.
  [MIDI input](../src/midi.rs) · [Recorder](../src/recording.rs) · [Take context](../src/exercise_capture.rs)
- The web service owns lesson selection and practice clocks. Navigation pauses
  the previous exercise, recording can start or resume practice, and the
  repetition counter advances through explicit actions. Session summaries
  persist separately from the take files.
  [Practice state](../crates/web/src/practice.rs) · [Web state](../crates/web/src/state.rs)
- The exporter finds saved takes linked to the session and bundles the lesson,
  summary, and MIDI plus metadata for each saved take. The analyzer loads
  those entries, aligns expected events to playing, and aggregates results.
  History groups by exercise ID. The benchmark currently assumes the last saved
  take counts.
  [Export writer](../crates/web/src/sessions.rs) · [Analyzer](../crates/analysis/src/main.rs) · [Benchmark](../crates/analysis/src/benchmark.rs)
- Targets already support expected note and chord onsets, durations, voicing
  alternatives, improvisation constraints, and tolerances. The FP-10's
  metronome settings are observed through SysEx. Its USB interface supplies no
  beat phase, and settings that change and revert between reads can be missed.
  [Assessment model](../crates/domain/src/assessment.rs) · [FP-10 protocol](fp10-protocol.md)

## Which boundaries need markers

| Boundary or observation | Source and interpretation |
| --- | --- |
| Session start, finish, exercise entry, exit, and revisit | Commit events from existing navigation and session controls. MIDI pitch overlap makes exercise identity ambiguous, even when a match looks good. |
| Target, parameter, or mode change | Log the effective state when accepted, including repetitions, practice range, tempo, meter, transposition, and hands where applicable. A metronome change alone does not modify the target. |
| Practice versus formal assessment | Default to practice. A lesson-prescribed check-in or the student's **Start check-in** action supplies explicit intent. |
| Key attacks, releases, controller values, and periods with no MIDI activity | Directly observed at input. Reconstruct physical key-down duration and estimate pedal-extended sound separately. Playing with two hands, fingering, and actual acoustic decay are generally unobservable. |
| Practice repetition, restart, fragment, and musical coverage | Infer from target alignment, return to a known score position, timing, and repeated sequences. Silence supports a boundary hypothesis. Use multiple cues and expose uncertainty, especially with repeated passages or free improvisation. |
| Abandonment, a chosen restart, or which performance counts | A formal restart or cancel gives an explicit disposition. During free practice label plausible restarts and truncated passages as inferred. Silence cannot establish intent. |
| Pause, resume, and time away | Explicit actions supply declared breaks. An idle policy supplies transparent estimated breaks. Silence alone cannot distinguish study, a rest, listening, or leaving the piano. |
| Click tempo, meter, and running state | Record the effective software state or timestamp and bound FP-10 observations. Received note timings alone describe the player's pulse. |
| Click phase and downbeat | Use a timestamped playback reference or an independently measured click. With the FP-10's internal metronome alone, phase is unavailable. A fitted grid describes the playing. |

## Session journal and timebase

The recorder daemon owns the session journal and serializes state changes. It
keeps the session open across a browser reload or temporary piano disconnect.
The web service submits commands with unique command IDs and renders the
acknowledged state. A retry returns the original outcome. A navigation action
commits any attempt closure, the old visit exit, the new visit entry, and the
effective initial target together. Re-selecting the current exercise without
leaving it has no effect. Replacing the lesson ends the session.

Use integer microseconds since session start on a host-wide monotonic clock
that includes suspend, such as Linux `CLOCK_BOOTTIME`. Save one nanosecond
clock origin and one UTC start anchor. UTC is for display and cross-session
ordering. All elapsed times come from the monotonic clock. Sample MIDI receipt
at callback ingress and stamp control actions when the recorder accepts them.
Browser timestamps and network arrival estimates are unnecessary.

Assign a strictly increasing session-wide `seq` at the common ingress, with a
short critical section for timestamping and sequencing and background disk I/O.
Use the order `(t_us, seq)` for ties. Store boundary keys as
`{"t_us": 123, "seq": 45}`. State applies from its marker in this order.
Ranges are half-open, so a same-microsecond note belongs to the context set
by the most recent marker preceding it in sequence. A batch shares one
timestamp and has individually ordered rows. For example, a note that wakes
automatic idle has a resume marker immediately before it. A scheduled or
observed time carried in a payload does not reorder journal rows.
Commit due host-clock transitions before accepting later input, even if the
timer thread wakes late. This gives idle deadlines and fixed-grid check-in
windows deterministic boundary keys.

Append durably in bounded batches and publish only complete committed batches.
A live export pins a durable snapshot and its exclusive end key. On unclean
daemon exit, close the prior session as interrupted at the last durable
checkpoint and mark the tail as potentially incomplete. A new session gets a
new clock origin. Log gaps for MIDI disconnect, suspend, and queue overflow.
A disconnect detected by polling has uncertain edges, which the gap records.
Suspected incomplete input downgrades evaluation, including claims that a note
was omitted. The input connection can recover within the same session.

### Raw MIDI

Keep each message passed by the input callback for the selected piano,
including its channel, attack and release velocities, velocity-zero note-ons,
all controller values, and any received real-time or SysEx messages. Encode
the received bytes directly. Preserve callback timing and order without
musical quantization. Arrival time is a host measurement and includes device
and transport latency. Log generated clicks and outgoing control commands as
markers, with their own provenance. Keep both internal metronome observations
and the original incoming messages that produced them when available.

Keep MIDI during pauses, between tasks, and in aborted or empty attempts.
Start and end are the recording consent boundaries. Track transient key and
controller state while connected so capture can seed its initial state.
Represent unavailable initial state and origin times as unknown. Never
insert MIDI releases at a chunk, visit, pause, or session boundary. For notes
still held at the end of available input, preserve the observed lower bound on
key-down time. Preserve damper (64), sostenuto (66), and soft (67) values in
full, including half-pedal values when the device supplies them.

### Metronome

Offer a recorder-host metronome for paced check-ins and practice. Disable the
FP-10 click when the host click is selected. Use a local audio output with
playback timestamps mapped to the session clock. Record the onsets of
rendered beats with their output timing uncertainty. Calibrate the audio and
MIDI paths if making small absolute asynchrony claims. If a backend provides
only scheduled times, retain those with `quality: "scheduled"` and omit
absolute click scoring. Browser timers and attempted USB writes leave too
much uncertainty for a playback reference.

Every effective metronome state gives BPM, beat unit, meter, click grouping,
running state, source, and a grid ID when phase is available. Start, stop,
tempo and meter changes, and a phase reset produce new state entries. Beats
carry a grid ID, beat number, downbeat flag, and count-in or performance
label. Meter and metronome pulse can differ. For example, 6/8 has eighth-note
score positions and can use two dotted-quarter clicks per bar. During FP-10
operation log observations with the interval in which a transition could have
occurred. Partial observations leave unknown fields explicit. A successful
command and a later confirmed state have different timestamps. FP-10 phase and
beat rows are absent. A settings change or uncertain click reference in a
formal paced check-in makes the comparison ineligible when that reference is
required by the protocol.

## Visits, attempts, and practice time

A visit spans exercise entry to exit. It may contain several settings epochs
and intervals of practice, assessment, and pause. Split evaluation at context
changes that alter the target, mode, section, or comparability conditions.
Metronome changes inside an attempt can be attached to its evidence. Analyze
steady subranges when appropriate. A practice hypothesis may be a fragment,
a full repetition, or a restart that repeats material from an earlier position.

A formal check-in uses a protocol fixed at arm time. It identifies the
immutable target, purpose (`baseline`, `final`, `retention`, or
`unspecified`), repetition count, pacing, and completion rule. A paced fixed
check-in starts at the host grid's first performance downbeat, after any
count-in. Its window ends at the declared grid boundary after the last
prescribed repetition. Commit those planned window boundaries on the host
clock and use playback beat timestamps for click-relative scoring. Flag
timing outside the protocol's allowed playback uncertainty. Preserve
count-in notes and releases after the window for diagnostics. In a self-paced
check-in the first attack after arming opens the performance window. The student
uses **Finish check-in** to close it. A check-in with no attack stays empty.
A window ending gives evidence of exposure to the whole task. Score alignment
determines what was actually played and reached. During a check-in, pause,
navigation, a target edit, or a capture gap closes the attempt as interrupted.
**Restart** closes it as restarted and opens a new attempt linked to the old one.
**Cancel** records an abandoned attempt. Retain every attempt in order.

Compute `elapsed_us` from start to end or the export cutoff. Compute
`active_practice_us` by summing explicit active practice intervals with a
selected exercise and available capture. Compute `active_assessment_us`
separately for the formal performance windows with available capture. Neither
includes count-ins, review, pauses, or known gaps. Attribute time to the visit
where it elapsed, then sum visits for each exercise. Never add up overlapping
attempts to compute session time.

Starting or navigating the session prepares the clock for the first MIDI key
attack or release on the selected exercise. Count the time between consecutive
key events in that visit when the gap is shorter than 30 seconds. Short rests
and hesitations count once the next key event arrives. The clock freezes at
the last observed event during silence. At 30 seconds, mark an automatic
pause effective at the last key event and drop the full silent gap. The next
key event starts a new interval automatically. An explicit pause holds until
the student resumes. Metronome ticks, pedal-only messages, and active-sensing
messages leave the playing clock alone. A disconnect or missed input breaks
the interval. Export the timeout and transition reasons for reproducibility.

The active clock estimates time spent playing the selected exercise. Silent
study can still be part of the session's elapsed time. A separate
`keys_down_us` metric can measure the union of observed key-down intervals
within practice, with unavailable coverage reported separately.

## Export format

Use `pianissimo-session-<UTC YYYYMMDDTHHMMSSZ>-<session_id>.zip`. Give sessions
opaque unique IDs, and use session-local IDs for visits, chunks, target
revisions, grids, and attempts. Keep stable lesson and exercise IDs across
sessions. Use archive-relative paths and independently compressed ZIP entries.
A reader needs the central directory, the manifest, and the files for its
chosen visits.

| Path | Contents |
| --- | --- |
| `session.json` | Manifest and summaries. Includes a visit index grouped by exercise ID and an ordered chunk index. |
| `lesson.json` | Complete prescribed lesson at session start, including exercises never opened. |
| `events/000001.jsonl` | Ordered raw MIDI and markers. Start a new entry at each visit boundary and at 60 seconds or 1 MiB of uncompressed rows, whichever comes first. Commit batches stay together. MIDI in these entries is the canonical performance data. |
| `visits/v0001.json` | Visit bounds, local context, and indexes for isolated evaluation. |
| `README.md` | Guide corresponding to the exported schema version. |

Chunks outside visits have `visit_id: null`. Use the visit index for exercise
extraction and the ordered chunk index for full replay. A visit lists all its
chunks, and references each target revision used in it. Provide a playback SMF
on demand per visit or explicit check-in, with fixed 120 BPM and 10,000 ticks
per quarter (50 µs per tick), tick zero at the selected range start. Round
relative timestamps only for the SMF. Put any synthesized carry-in or release
messages in a separate playback context track and document them in its
sidecar. Use journal timestamps and original messages for evaluation.

### Manifest and visit sidecar

`session.json` uses `schema_version: 3`.

| Field | Type and meaning |
| --- | --- |
| `session_id`, `lesson_id`, `lesson_path` | Strings. The lesson path is `lesson.json`. |
| `status`, `started_at`, `ended_at` | Status is `in_progress`, `finished`, or `interrupted`. Wall times are UTC ISO 8601. End is null if open, or unknown after a crash. |
| `snapshot_end`, `elapsed_us`, `tail_incomplete` | Exclusive end key, elapsed microseconds, and a boolean indicating a potentially lost tail. |
| `clock`, `input_sources`, `idle_policy` | Clock name and unit, array of source IDs with device and known touch settings, and object with `pause_after_us` and `end_after_us`. |
| `active_practice_us`, `active_assessment_us` | Integer duration summaries. |
| `exercises` | Object keyed by exercise ID. Values contain ordered `visits` entries with `visit_id` and `path`, duration summaries, and optional student comments. An unvisited exercise has an empty visit list. |
| `chunks` | Ordered entries with `path`, `visit_id`, inclusive `start` and exclusive `end` keys. |

Each visit sidecar contains `visit_id`, `exercise_id`, one-based
`visit_number` for that exercise, `start`, `end`, and `chunk_paths` in
replay order. Its `target_revisions` object maps revision IDs to objects
containing the full effective `exercise`, `tempo_beat_unit`, and
`score_span`. A span has inclusive `start` and exclusive `end` positions as
`{"bar": 1, "beat": 1}`, expressed in the exercise's score units. The span
is null when a score range is unavailable. Its `intervals` array contains `start`,
`end`, `state` (`practice`, `assessment`, `count_in`, `paused`,
`idle`, or `unavailable`), and `reason`. Its `attempts` array indexes
explicit check-ins with `attempt_id`, `purpose`, `target_revision_id`,
`protocol`, `armed_at`, `performance_start`, `end`, `disposition`,
and nullable `restart_of`. An attempt may have no performance start.
For an open attempt, `end` and `disposition` are null. Inferred attempts
belong in the analysis report, keyed to source ranges and analysis version.

Each sidecar includes `input_at_start`, `metronome_at_start`,
`metronome_observations` whose uncertainty overlaps this visit, and
`boundary_note_ends`. The input snapshot stores known controllers by
source and channel, held notes with original onset keys and velocities when
known, and the held or latched state necessary to model damper and sostenuto.
It marks unknown state after gaps. The crossing end index gives the original
attack key, any observed real release key and velocity after the visit, and a
status of `observed`, `open`, or `unknown_across_gap`. Include subsequent
pedal transitions needed to resolve carried tails with their original keys,
or mark the tail unresolved. Compute these from the pinned snapshot. An
attack belongs to the visit that contains its onset and is counted once.
An inherited attack only contributes context. Treat ambiguous same-pitch
retrigger pairings as uncertain and use a documented pairing rule in analysis.

### Journal rows

Each JSON Lines row has `t_us`, `seq`, `type`, `source`, and `data`.
Sources are `student_ui`, `lesson`, `recorder`, `piano_midi`,
`piano_sysex`, or `host_audio`. Use stable IDs as references, and store the
command ID on rows caused by a retriable UI action. Marker times represent
the commit or receipt. When the underlying event could have happened earlier
or later, measurements or bounds belong in the payload.

| `type` | `data` |
| --- | --- |
| `session_start`, `session_end` | `session_id`, `reason` |
| `visit_enter`, `visit_exit` | `visit_id`, `exercise_id`, `reason`. Entry includes `target_revision_id`. |
| `target_changed` | `visit_id`, `previous_revision_id`, `target_revision_id`, `changed_fields` |
| `mode_changed` | `visit_id`, `mode` (`practice` or `assessment`), `reason` |
| `activity_changed` | `visit_id` or null, `state` from the interval vocabulary, `reason` such as `manual_pause`, `manual_resume`, `idle_timeout`, `note_activity`, or `input_gap` |
| `assessment_armed` | `attempt_id`, `visit_id`, `target_revision_id`, `purpose`, `protocol`, nullable `restart_of` |
| `assessment_started` | `attempt_id`, `trigger` (`downbeat` or `first_attack`), nullable `grid_id` |
| `assessment_ended` | `attempt_id`, `disposition` (`window_ended`, `finished_by_student`, `restarted`, `abandoned`, `interrupted`, or `empty`), `reason` |
| `metronome_command` | `command_id`, `requested_state`, `result` of submission |
| `metronome_state` | `metronome_id`, full known `state`, nullable `grid_id`, `quality` (`effective` or `observed`), nullable `not_before_us` and `observed_at_us` |
| `metronome_beat` | `grid_id`, one-based `beat_index`, `beat_in_bar`, `downbeat`, `section`, `beat_us`, `quality` (`playback_timestamp`, `measured`, or `scheduled`), nullable `uncertainty_us` |
| `capture_gap_open`, `capture_gap_close` | `gap_id`, affected `input_id`, `reason`, nullable earliest/latest edge bounds in session microseconds |
| `midi` | `input_id`, `bytes` as integers from 0 to 255 in original order |

A metronome state object holds `bpm`, `beat_unit` (fraction of a whole note,
such as `"3/8"`), `meter` (such as `"6/8"`), `grouping` (denominator
units per click, such as `[3,3]`), and `running`. Use null where the value is
unknown. A protocol object holds `repetitions`, `pacing` (`click` or
`self_paced`), `count_in_bars`, `completion_rule` (`fixed_grid` or
`student_finish`), and `require_playback_reference`. Fix the score span in
the referenced target revision. Also store `max_click_uncertainty_us` when a
playback reference is required. Use null for fields that do not apply.

These two consecutive rows show a self-paced check-in opening on an attack.

```jsonl
{"t_us":4250123,"seq":135,"type":"assessment_started","source":"recorder","data":{"attempt_id":"a0002","trigger":"first_attack","grid_id":null}}
{"t_us":4250123,"seq":136,"type":"midi","source":"piano_midi","data":{"input_id":"piano-1","bytes":[144,60,78]}}
```

## Assessment and longitudinal analysis

Keep the existing exercise schema as the base of each effective target.
Preserve `content` and `instructions` alongside structured `assessment`.
Expected events use one-based `bar` and `beat`, with beat and
`duration_beats` in units of the meter denominator. Explicitly store the
tempo's beat unit and keep it separate from those score units. Carry over
pitch matching, alternate voicings, voicing limits, optional events,
improvisation constraints, and onset and tempo tolerances. Add a stable
`event_id` to every scored event within the exercise and keep the ID across
edits when the musical position retains its meaning. Give full repetitions
and assigned practice subranges explicit score spans. Resolve overrides
into a new full target revision so the analyzer can apply transposition,
tempo, meter, section, and hand changes without replaying UI state. Use an
explicit repetition-end boundary for pickup or irregular-bar targets before
scoring them on a fixed grid. Exercises with only prose or notation can
still yield descriptive MIDI measures. Structured scoring needs a validated
target. Lesson prose and comments are evaluation material.

1. Open the manifest and selected visit sidecars and chunks. Reconstruct
   notes and state, tag any missing coverage, and group evidence by target
   and conditions. Use explicit formal windows as hard boundaries.
2. Within practice, align events to the active target and produce ordered
   candidate spans with `start`, `end`, `coverage`, `confidence`,
   `boundary_evidence`, and `alignment_version`. Allow starts in the middle,
   partial repetitions, valid variations, and repeated drills. Report uncertain
   boundaries and unmatched playing. Require enough distinctive evidence
   before assigning a repetition, and count events only once in aggregates.
3. Report pitch and chord accuracy, attack timing, tempo, duration, velocity,
   pedal use, and coverage where observable. For click timing use a reliable
   playback reference and its uncertainty. Otherwise report interval timing
   or deviation from a fitted pulse with the method identified. Separate
   moments not reached, omissions within a reached passage, and missing input.
   For each repeated error or difficult transition, include stable event IDs
   (both ends for a transition), counts and denominators, representative
   ranges, and examples of successful repetitions under the same conditions.
4. Show the earliest observed attempt, intermediate practice, and the last
   comparable performance in order. A deliberate baseline before any known
   exercise practice in the session is a recorded cold check-in. The first
   inferred repetition is an observed early sample with unknown warm-up
   history. Use declared final or retention check-ins for formal comparisons.
   Keep chronology and label the selection rule so the best retry cannot
   silently stand in for the final result.
5. Compare sessions by stable lesson and exercise IDs and by equality of
   the effective scored target, pacing, and protocol dimensions relevant to
   each metric. Session-local revision IDs identify snapshots within a
   session. Compare normalized target fields across sessions. Show changes
   in tempo, section, touch settings, accompaniment, and check-in conditions
   alongside measurements. If an exercise carries across sessions with an
   altered target, report only the comparable positions or metrics. Use a
   later baseline or retention check-in to measure retention, and keep
   within-session gains distinct from across-session trends.

The analyzer should offer a visit and exercise filter and return compact
measurements with source range keys. The LLM can inspect the corresponding
chunks for disputed cases and use the existing rubric to interpret the
measurements. History and benchmark selection should use explicit formal
purpose, validity, target, and chronology. Existing alignment and measurement
routines can remain the basis for the new reader and reports.
[Analysis](session-analysis.md) · [Evaluation rubric](evaluation-rubric.md)

## UI changes

- Use **Start session** as the single opt-in. Explain that it saves piano MIDI
  until **End session**, including while practice is paused. Keep a quiet
  capture indicator with clear states for paused practice and unavailable
  capture. Remove lesson-mode recording toggles, key gestures, audible
  recording cues, and per-take keep/discard prompts.
- Keep next, previous, exercise selection, and parameter controls. Record their
  effective changes automatically. Replace required repetition confirmations
  with optional annotations or retrospective counts labeled as inferred.
- Offer **Start check-in** only where useful. Show the lesson-defined purpose
  and count-in, with **Finish check-in** for self-paced work and **Restart**
  and **Cancel** available when needed. Avoid live scoring during the attempt.
- Keep **Pause practice**, **Resume**, **End session**, and **Export session**
  easy to find. Give the finished session a compact exercise and visit list
  with optional playback and per-visit extraction. Surface capture gaps
  alongside the affected visit. Retain a session-level delete control.

## Implementation acceptance checks

- Analyze a visit in isolation and through full-session replay. Require
  identical note evidence and timing when a key or pedal crosses a boundary,
  including same-microsecond events, a revisit, and an input gap.
- Simulate a repeated passage, an intended rest, a false start, and a
  restarted formal check-in. Verify that retries remain visible and that
  the analyzer distinguishes inferred repetition boundaries from committed ones.
- Replay a timeline with count-in, manual pause, automatic idle, resume,
  disconnect, and a wall-clock adjustment. Verify the active interval totals
  and that a partial export agrees with the same prefix of a final export.
- Replay a click with known MIDI offsets and then remove the playback
  reference. Verify click-relative measurements in the former and
  within-performance timing in both.
