# Player profile and benchmark

What helps a beginner would bore a concert pianist, and the other way around. The
profile records what one player should work on now, so that an
[evaluation](evaluation-rubric.md) says only what is useful to them. Everything else is
still measured, and can be looked back at once it matters.

## Benchmark

`benchmark-1` is a short check-in loaded from a local lesson file, with seven
exercises: chords with and without the metronome, chords under a melody, a scale in each hand,
both hands together, and a small piece. It is the same every time. Practice material keeps
changing, so a better result there could simply mean easier music.

- About five minutes of playing, once every few weeks. More often mostly measures the day.
- It is the one place with fixed conditions. Even so, any exercise can be left out, the
  order is free, and there is no number of attempts. The last take kept is the one that counts.
- Never edit it. A changed benchmark needs a new ID, and its results can't be compared with
  the old ones.

```sh
pianissimo-analyse benchmark SESSION.zip
```

## Steps

Each measure has four steps. An area has the step of its weakest measure, and step 0 means
that the first isn't reached yet. The steps aren't grades: they show which goal is next.

| Area | Measure | Unit | 1 | 2 | 3 | 4 |
| --- | --- | --- | --- | --- | --- | --- |
| `notes` | Expected notes and chords played as written | % | 80 | 90 | 95 | 99 |
| `pulse` | Average unevenness of the chords, with the metronome | % of the interval | 18 | 12 | 8 | 5 |
| `tempo` | Change of tempo without the metronome | % | 14 | 9 | 6 | 3 |
| `changes` | Extra lateness when the chord changes | % of a beat | 30 | 20 | 10 | 5 |
| `connection` | Silence before a chord change | % of a beat | 40 | 20 | 8 | 2 |
| `evenness` | Average unevenness of the notes in the less even scale | % of the interval | 18 | 12 | 8 | 5 |
| `hands_together` | Typical time between the hands | ms | 60 | 40 | 25 | 15 |
| `dynamics` | Variation in loudness in the less even scale | % of the average velocity | 33 | 24 | 16 | 11 |
| `dynamics` | Tune above the chords in the piece | % of their velocity | 0 | 9 | 18 | 27 |
| `independence` | Average unevenness of the chords under a melody | % of the interval | 18 | 12 | 8 | 5 |

Timing is relative to the music, because 40 ms matters more in a fast scale than in slow
chords. Loudness is relative to how loudly the player plays. A difference of 5 is slight at a
velocity of 75 and obvious at 20.

Holding a chord instead of repeating it, or joining two scales on the note they share, doesn't
change a step. The [report](session-analysis.md#played-differently) lists it, and the player hears
about it.

**It can become too easy.** At 72 BPM this material is simple, so step 4 in `notes`, `pulse`,
`changes`, or `hands_together` means that it no longer shows progress there. A harder
benchmark can then get its own ID.

**One weakness, one area.** The tests give a simulated expert one weakness at a time and
check that the other areas stay high. Uneven timing lowers `pulse`, `evenness`, and
`independence` together, and late chord changes also show in `pulse`, `independence`, and
`connection`, because they do disturb the pulse and leave a silence.

**Where the numbers come from.** Seven winners of international piano competitions missed
an interval of 250 ms by 8.5 ms on average, which is 3.4%, and varied by 4.1 in MIDI velocity,
or 5.5% of the velocity of 75 they aimed for
([Tominaga et al. 2016](https://pmc.ncbi.nlm.nih.gov/articles/PMC4990412/)). That paper puts
the smallest difference that experienced listeners notice at about 4% of the interval. Step 4 of
`pulse` and `evenness` is 5%, because the pulse is fitted to the playing here, which adds a
little. Simulated players with the published figures reach the top steps. Music students' scales at 125 ms per note were uneven by 8 to 9 ms
([van Vugt et al. 2013](https://pmc.ncbi.nlm.nih.gov/articles/PMC3604639/)). Those studies used
other instruments and tasks, so treat step 4 as roughly professional, and no more precise. All
other numbers are judgement, to be corrected once there are real results.

## How far to trust a step

A few minutes of playing vary from day to day, even when the player doesn't change. In
simulations, a single result was off the player's usual step up to half the time when they
were close to a threshold, mostly in `tempo` and `changes`. So the profile waits for
several results. An unchanged player's step then still fell about once in 40 check-ins in
each area, so with nine areas one of them falls for no reason in about every fifth
check-in. Real progress was typically noticed at the second check-in after it.

Read a change of one step as a hint, and the measured values as the better guide. The
simulated players are invented, so real results may vary more or less than this. To
repeat the measurement after changing a measure, a step, or a rule:

```sh
cargo test --target x86_64-unknown-linux-gnu -p pianissimo-analysis -- --ignored --nocapture stay_put
```

## Profile

```sh
pianissimo-analyse profile PROFILE.json SESSION.zip...
```

This adds benchmark sessions to the profile, creates it if needed, and prints the result.
Keep the file with the player's own records and not in this repository. It holds earlier
results, so the old exports aren't needed again.

| `priority` | Meaning |
| --- | --- |
| `focus` | Worth feedback now. At most two areas, unless the player chooses more |
| `maintain` | Mentioned when it slips |
| `later` | Measured, and not brought up |

The rules are simple on purpose:

1. `notes`, `pulse`, `tempo`, and `changes` matter from the start. The other areas wait until notes
   and pulse are at step 2.
2. The two lowest steps among the areas that matter are the focus. Between equal steps, those
   four go first.
3. The first result sets a step. After that it rises when two results in a row are
   higher, and falls when three in a row are lower. One good or bad day changes nothing.
4. `voicing`, `pedal`, and `improvisation` aren't in the benchmark, and wait until someone chooses
   them.

`choices` in the file overrides the rules, and updates keep it. What the player cares about is a
good enough reason:

```json
"choices": {"dynamics": "focus", "tempo": "later"}
```
