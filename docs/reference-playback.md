# MusicXML reference playback

Load a `.musicxml` or `.xml` file from **Load lesson**, or open a lesson with a
`music_xml` exercise. Pianissimo wraps a standalone score in a one-exercise
lesson so it can use the same recording and session export controls.

Choose the measures and the hands Pianissimo should play. Choose **Both hands**
to listen, or choose a single hand to listen to it or practice the other hand.
The tempo percentage scales the whole performance, including tempo changes. If
the beginning has no numeric tempo, enter its quarter-note BPM. **Count-in**
plays one bar at the tempo and meter of the starting measure. With **Loop**, it
also counts into subsequent passes. Start **Record** before **Play reference**
to capture the whole first pass. You can start or stop recording mid-pass.

During playback, the shaded measure follows the Pi's transport. **Jump to
measure** seeks to that printed measure's first visit in the current passage.
Pause and resume preserve the position. Tempo, hands, volume, looping and
count-in can change during a pass with **Apply playback settings**. Stop before
changing the measure range or starting BPM. A range uses the printed measure
order to choose what to keep and the unfolded performance order to decide when
to play it. A repeated measure can play twice in the same pass.

## Interpretation

The Rust domain crate validates and interprets the score for the daemon, web
metadata and offline analyser. The web interface uses the existing offline
notation renderer. It displays the score and uses the daemon's zero-based
printed index for the highlight. The engraving's printed labels can repeat or
contain letters. The interpreter also retains each visit's place and timing in
the unfolded performance.

| Score data | Playback |
| --- | --- |
| Pitch and timing | Written step, chromatic alteration and octave determine pitch. The MusicXML duration and divisions determine timing, including dots and tuplets. Voices, staves, chords, rests, backups and forwards share the measure clock. Ties keep a key down across contiguous tied durations. |
| Meter and tempo | Numeric sound and beat-unit metronome markings set tempo. Dotted units are converted to quarter BPM. A compound eighth-note meter counts in dotted quarters. |
| Hands | Upper staff is the right hand and lower staff is the left hand. Two single-staff parts can stand for the two hands in that order. Cross-staff fingering requires a human interpretation. |
| Repeats and jumps | Repeat barlines and numbered endings are unfolded. A standard D.C. or D.S. is taken once. Fine and To Coda apply on the return. Segno and Coda are measure-entry markers, and jumps occur after the marked measure. An unresolved marker, unsupported pass condition or expansion limit reports an error. Repeats are skipped on the return after D.C./D.S. |
| Dynamics | Dynamic markings set MIDI attack velocity. Hairpins interpolate toward an explicit ending dynamic, or add or subtract 20 velocity units. The volume control scales velocities, so the FP-10's velocity response also affects the tone. |
| Damper | Pedal indications map to channel-specific CC64, with a short release at a written pedal change. Numeric positions are interpreted as up/down. |
| Expression | Rolls use 25 ms steps within each hand and voice, shortened for brief chords. Fermatas extend their marked span by 50%. Unnumbered rubato and tempo words retain the current tempo. |

Playback is limited to plain partwise MusicXML and piano-sized scores. It
reports unsupported notation such as grace and cue notes, transposition,
microtonal alterations, octave shifts, glissandi and tremolos. Articulation and
ornament approximations appear under **Playback interpretation**. It does not
reproduce finely timed pedal depth, pedal-carried resonance at a seek, or
arbitrary playback directives. Seek and resume reattack keys whose written
duration crosses the new play position and reapply the damper state. The
existing MusicXML protection against DTDs and external references applies to
both raw imports and lesson scores.

## Timing, MIDI and recording

The daemon uses its existing ALSA MIDI connection. It schedules notes, pedal,
count-in and loop boundaries from one monotonic timebase. Loop anchors advance
from the planned boundary. The browser receives current position, phase, settings
and measure over the existing WebSocket. Its highlight follows the periodic Pi
snapshot. It does not control MIDI scheduling.

The default FP-10 student input is MIDI channel 1. Pianissimo reserves channels
2 and 3 for reference right and left hands and channel 4 for its count-in. A
recent reference send suppresses returned events on those reserved channels.
Leave the piano's local transmit channel on 1. The recorder timestamps student
input at receipt, before taking its capture lock. On stop, pause, seek, output
failure or disconnect, the daemon releases its tracked notes and pedal. On
reconnect it clears the reserved channels and waits for a new playback command.
Pianissimo stops the piano's independent metronome when starting reference
playback or resuming it. If the piano panel starts its click during reference
playback, the player stops when the daemon observes the change.

Take schema 3 still reads older recordings. New takes can contain an optional
`reference` array. Each item has an `interpretation_version`, source
`exercise_id`, `loop_number`, half-open `start_us` and `end_us` offsets on the
take clock, `reference_from_us` on the unscaled passage clock, and the effective
`options` including range, tempo multiplier, BPM fallback and supplied hands.
For count-in windows, `count_in_started_us` is the actual scheduled anchor
relative to the take and may be negative for a take that began mid-count-in.
Pauses create gaps between windows. Seek, applied settings and each pass create
new windows. The score is already in a linked exercise snapshot. A window that
uses any other score refers to a `source_index` in the take's
`reference_sources` array. The export therefore carries the source even for
recordings started with the piano gesture outside a session.

During a one-hand reference window, the analyser compares student note onsets
with the unsupplied hand. Its 100 ms matching margin is a descriptive
comparison threshold. Counts and the first 48 missed onsets are learner
feedback, with source measure and occurrence indices. The report leaves
count-ins and both-hand listening windows unscored. Reference-assisted takes
use their scheduled windows instead of the full-exercise rubric and cannot
pass an independent competency check-in. Scheduled times describe MIDI dispatch
on the Pi, which does not measure the FP-10's audible response latency.

## Verification

Run the [workspace tests](practice-web.md#verification) for the original interpreter
fixtures and scheduling tests. With an isolated simulated FP-10, run
`tests/workflow.mjs` for actual ALSA messages, intentional MIDI echo,
recording, and export. Run `tests/reference-browser.mjs` against an isolated
web instance with a connected simulated piano for transport, measure highlighting,
multiple-client state, navigation and portrait layouts. It uses the same
Playwright environment variables as the main browser checks.

To run the local-score regression when the private files are available:

```sh
PIANISSIMO_TEST_MUSICXML="/path/to/Your Song.musicxml" \
PIANISSIMO_TEST_MUSICXML_LESSON="/path/to/Your Song - Pianissimo.json" \
cargo test --locked --target x86_64-unknown-linux-gnu -p pianissimo-domain \
    reference::tests::local_score -- --ignored
```
