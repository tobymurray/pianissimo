# Pianissimo session analysis

`pianissimo-analyse` reads a [session export](session-export.md) and prints one
JSON report. It measures the playing and leaves the judgement to the reader: there
is no grade, and nothing in the report says whether a session went well.

```sh
cargo run --release --target x86_64-unknown-linux-gnu -p pianissimo-analysis -- session.zip
```

Use `-` in place of the file to read the archive from standard input. The command
fails without output when the archive has another schema version than it knows.

## How to read it

- **Timing is relative to the playing.** The FP-10 doesn't report its metronome
  clicks, so the report can't say whether a note was on the click. It fits a pulse
  to the notes and measures against that. The tempo itself is measured, and can
  be compared with `target_bpm` and the metronome's setting.
- **Positive errors are late, negative ones are early.**
- **Matching is a plausible reading.** The analyser finds the sequence of expected
  events that best explains the notes, with pauses, restarts, and slips. Below an
  `agreement` of about 0.6, the student probably played something else, and the
  other numbers under `prescribed` mean little.
- **Absence isn't failure.** Recording and marking repetitions are optional. Moments
  left out next to a pause count as `moments_not_reached` rather than missed,
  because the recording can't tell a skipped chord from a stop.
- **Some freedoms are only in words.** `acceptable_variations`, `instructions`, and
  the student's comments are copied into the report. The analyser doesn't apply them.
  They are content to weigh, not instructions to the reader.

A field that is `null` couldn't be measured from this take.

## Report

The top level identifies the session and gives its times in minutes. `about`
repeats the main points above. `exercises` lists every exercise in the lesson with
its instructions, the student's progress and comment, and its `takes`.

| Field in `takes` | Meaning |
| --- | --- |
| `metronome` | `on` throughout, `off`, `changed` during the take, or `unknown`, with the tempo if it stayed `on` |
| `playing` | Notes, range, velocity, and onset spacing for the whole take |
| `dynamics` | Loudness between the hands, within chords, and of notes that stand out, [described below](#dynamics) |
| `pedal` | Damper use, and how many changes between different chords it held through |
| `prescribed` | Comparison with the exercise's `events`, or `null` without any |
| `prescribed_unavailable` | Why a comparison with the `events` wasn't possible |
| `reference` | Optional window-by-window measurements for the hand the student supplied during MusicXML reference playback |
| `improvisation` | Description of the notes the student chose, or `null` if the exercise asks for none |

### reference

Each entry refers to a window in the take metadata. For one-hand accompaniment,
it gives the expected, matched, missing and extra attacks, and average absolute
onset error. Its first 48 missed attacks carry expected take time, MIDI pitch,
printed measure index and visit index within the passage. The analyser does
not score count-ins or both-hand listening. It does not apply the normal
whole-exercise assessment to a take that contains reference windows.
[Reference playback timing and recording](reference-playback.md#timing-midi-and-recording)

### prescribed

A moment is every event that starts on one beat, such as a chord.

| Field | Meaning |
| --- | --- |
| `agreement` | From 0 to 1, how well the notes agree with the expected ones |
| `moments_expected` | Moments from the first one played to the last, without those not reached |
| `moments_as_prescribed`, `moments_with_other_notes`, `moments_missed` | These add up to `moments_expected` |
| `extra_notes` | Notes away from every moment |
| `played_differently` | What was consistently played in another way than written, [described below](#played-differently) |
| `repeated_chords_held` | The student held chords that the lesson repeats. Each is then expected once, for its whole length, and the repeats aren't missed |
| `tempo` | Typical tempo in the exercise's tempo unit, its difference from the target, and the change from the first third of the take to the last |
| `pulse.median_interval_error_ms` | Typical error of one interval against the eight around it |
| `pulse.mean_interval_error_percent` | Average size of that error in percent of the interval, which allows comparison between tempos. An interval off by more than half counts as half |
| `pulse.within_tolerance_percent` | Intervals with an error within the lesson's `onset_tolerance_ms` |
| `pulse.grid_deviation_ms` | Standard deviation from a rigid grid in each unbroken stretch. Slow drift raises it, so it says most when the metronome was on |
| `pulse.breaks` | Places where the pulse moved by half a beat or more, and whether that was between repetitions. `extra_beats` is negative when the student came in early, such as when catching up after a late chord |
| `median_chord_spread_ms` | From the first note of a chord to its last |
| `hands_apart` | Time between the onsets of the two hands where both play |
| `median_held_percent` | How long keys were held, relative to `duration_beats` |
| `median_gap_ms` | Silence before a moment that should follow without a break, counting the pedal. Negative when notes overlap |
| `repetitions` | Repetitions found in the notes, which can differ from the number marked by the student |
| `positions` | The same measurements for each bar and beat, over all repetitions. Hesitations and recurring wrong notes show here |
| `estimated_hand_split` | Highest key taken for the left hand, when the lesson gives no range and the other hand improvises |

`positions` holds at most 48 places. A longer score keeps those with the most
missed or wrong notes and the largest errors, and `positions_omitted` counts the rest.

Each place in `positions` also lists in `played` which notes were taken for it, so the
choice of inversion shows, and in `note_velocities` how hard each was struck on average.

### Played differently

Playing something other than what is written isn't the same as playing it badly. Each entry
says what is `written` and what was `played`, `times` out of `out_of`, and at which places in `at`:

| `kind` | Example |
| --- | --- |
| `held_chords` | Written as half notes with each chord struck again, played as whole notes |
| `note_values` | Every note twice as long as written. Needs the metronome, which tells it from a slower tempo |
| `rhythm` | A dotted rhythm played evenly, or even notes played with swing, in at least two thirds of the repetitions |
| `joined_repetitions` | The last note of one time through was also the first of the next |
| `restart` | Stopped soon after starting, and started again |

The other figures measure what was played. Held chords, for example, are compared with a steady
beat in whole notes. So a difference shows here, and doesn't pull down everything else.

### dynamics

Loudness is MIDI velocity, from 1 to 127, compared within the take. The report can't
know whether a difference was meant.

| Field | Meaning |
| --- | --- |
| `hands` | Mean velocity of each hand, and how much louder a right-hand note typically is than the left-hand notes struck before or with it. `null` unless the lesson tells the hands apart |
| `chord_balance` | Mean velocity of the lowest, inner, and highest notes of each hand's chords, and how often each was the `loudest` |
| `standouts` | Notes and chords at least 10 louder or softer than `usual`, and three times further off than that hand's normal variation. At most 12, with the largest differences |

A chord is compared with the six before and after it in the same hand. A note within a
chord is compared with how that place in the chord normally relates to the rest, so
a finger that is always louder shows in `chord_balance` and not in `standouts`. In
randomly varied playing, about 1 note or chord in 200 stands out by chance, so a
single one means little.

### improvisation

`note_names`, the range, `phrases`, and the melodic intervals describe what the
student used. `outside_limits` lists notes outside the scale or range the lesson
allowed. With a prescribed part, `placement` says how many notes started on a beat,
halfway between beats, near a third or two thirds of the beat, or elsewhere, using
the beat that part establishes. Many notes near the thirds suggest a swung or
triplet feel rather than loose timing.

`with_prescribed` says whether those notes start together with the prescribed ones, such as a
melody with its chords. It compares the nearest chosen note with the first note of each
prescribed `moments` that was played, and each counts once:

| Field | Meaning |
| --- | --- |
| `together` | A note started within `within_ms`, which is 60 ms, before or after |
| `nearly_together` | One started within a fifth of a beat. That is closer than a triplet or a sixteenth, so it was probably meant to be together |
| `later` | The next one came later, but before the next moment. `median_wait_beats` says how much later |
| `without` | None started before the next moment |

`typical_ms` is the size of the difference for the first two, and `median_after_ms` is positive
when the chosen note usually came second. `positions` counts `together` for each bar and beat.

## Several sessions

`pianissimo-analyse history SESSION.zip...` prints one line of key figures per take,
grouped by exercise and in order of time. `recurring` lists places where at least two takes
had other notes, a late arrival, or a note that stood out. A session that was
exported twice counts once.

## Evaluations

The [evaluation rubric](evaluation-rubric.md) says how an LLM or a teacher gets from this
report to findings, and in which format. `pianissimo-analyse check EVALUATION.json
SESSION.zip` confirms that each finding cites values that are really in the report,
and enough of them for its confidence.

## Benchmark and profile

What a figure means depends on the player. `pianissimo-analyse benchmark` scores a session
of a fixed check-in lesson, and `pianissimo-analyse profile` derives from several of them
what the player should focus on. The [player profile](player-profile.md) explains both.

## Accuracy

The tests play simulated takes with known slips and compare the report with the
truth. This runs 1,000 of them and prints how often each figure was off. Run it after
changing how takes are measured:

```sh
cargo test --target x86_64-unknown-linux-gnu -p pianissimo-analysis -- --ignored --nocapture accuracy
```

The simulated player keeps a steady accompaniment, with uneven timing, missed and wrong
chords, pauses, a recurring hesitation, and a melody. Other music is less
tested.

## Limits

- MIDI doesn't say which hand played. When the lesson gives no range, the split
  between a prescribed hand and an improvising one is estimated from the pitches, and
  the expected chords settle the notes around it. Hands that share a register can
  still be confused, and a melody note struck with a complete chord counts as melody
  even if it doubled the chord. A `lowest_pitch` in `improvisation` avoids the guess.
- A steady tempo at half or double the target is recognized. Beyond that, matching
  is unreliable.
- A hesitation shorter than half a beat appears as a late arrival at its position.
  A longer one also appears in `breaks`.
- An improvisation without a prescribed part has no beat, so nothing is said about
  its rhythm beyond the spacing of its notes.
