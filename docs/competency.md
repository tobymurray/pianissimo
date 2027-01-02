# Pianissimo competency curriculum

Open **Competencies** to browse achievement and reassessment by category.
Scale, chord, and arpeggio matrices use keys as rows. Scale type, range,
hands, and chord quality keep each matrix small. Rhythm, musicianship, and
performance use challenge lists. Prerequisites are suggestions for
planning practice. Parallel study and review in another order remain
available.

Use **Scales → Motion** to switch between similar and contrary motion.
Contrary-motion ranges are tracked independently of similar-motion skills.
The foundation includes major scales to the fifth, one- and two-octave
major and minor scales, and chromatic variants. Chromatic check-ins also
include the published ABRSM starts a major third (F♯ / A♯) and minor third
(C♯ / E) apart.

The check-in starts with the indicated MIDI key or pitch pair. The left hand
moves down and the right hand moves up. Both turn and return together.
Scoring compares the ordered pitch pairs and the timing between onsets,
including the turnaround. A unison at the beginning or end is one expected
key attack. MIDI verifies that the shared key sounded and provides no hand
or fingering attribution for that event.

## ABRSM and RCM scale checklists

The **Skills**, **ABRSM**, and **RCM** views share the same recordings.
`curriculum/scale-syllabuses.json` maps the scale portions of ABRSM Piano
Practical Grades 2027–2028 (Initial through Grade 8) and the RCM Piano
Syllabus 2022 (Preparatory A and B through Level 10). Each level links to its
published table. Chords, arpeggios, repertoire, and exam marks are outside
these checklists. [ABRSM Piano](https://www.abrsm.org/en-ag/piano) · [RCM
syllabus and errata](https://teacherportal.rcmusic.com/Resources/Syllabus-Piano)

A compatible take matches the scale form, key, range, motion, and specified
hand configuration. Hands-separately requirements have left- and right-hand
rows. A permitted minor-form choice occupies one row per hand. Required
harmonic and melodic variants have distinct rows. The checklist compares the
measured attack rate in the syllabus's beat unit and subdivision, with no
Pianissimo check-in tolerance applied to its published pace.

The pace indicator represents matched pitches and demonstrated speed.
Memory and articulation remain review conditions. ABRSM rows report
whether MIDI pedal use was observed. Contrary-motion rows link to a check-in
with the required start and range. Five-finger exercises, formula patterns,
and double thirds are included for manual review. The checklists describe
technical evidence independently of exam grades and Pianissimo competency
levels.

Read a checklist as JSON with
`GET /api/v1/competencies/syllabuses/{board}/{level}`, for example
`abrsm/initial` or `rcm/1`. Rows include the published conditions, compatible
skill IDs, and a reference to any matched recording. The board data can be
updated independently of the curriculum and historical takes.

## Check-ins

A challenge opens a one-exercise lesson. Use **Record**, play the requested
sequence once, stop the recording, and finish the session. Retried takes stay
available as history but provide at most one confirmation per session toward
repeatability. The ceiling is a time budget for practice. It confers no
competency credit. A rubric challenge can use a local recording or a cited
instructor observation.

## Curriculum and challenge definitions

`curriculum/foundation.json` is the built-in curriculum. Each family has an
ID, category, revision, instruction, practice ceiling, suggested
prerequisite families, instructor rubric, and a template. Templates expand
as follows.

| Template | Parameters and generated activity |
| --- | --- |
| `scale` | Semitone offsets, optional distinct descending offsets, octave choices, and optional contrary-motion spans and starting pairs. Similar motion covers all 12 roots and left, right, or both hands. Contrary motion uses both hands. |
| `chord` | Chord interval set. All roots, left or right hand, and every inversion. Four attacks of the specified voicing. |
| `arpeggio` | Chord interval set and octave choices. All roots, hands, and inversions. One ascent and descent. |
| `rhythm` | Onset positions in integer subdivisions. The built-in exercises use middle C and eighth notes. |
| `instructor` | A short task and positive, observable criteria. Covers material such as ties, functional harmony, ear training, and musical expression. |

For a melodic-minor scale the built-in descent uses natural minor. Both
hands means the expected notes sound in two registers. MIDI cannot identify
which hand or finger produced them. Chord extensions and voice leading
have rubric-based challenges alongside objectively scored triads and
seventh chords.

IDs encode the family and applicable parameters, for example
`scale-major-c-right-1oct` or `arp-dominant-7-eb-left-2oct-inv2`.
Challenge IDs append `-guided`, `-standard`, or `-transfer`. Independent
check-ins and retention reuse the same standard criteria. A tempo probe uses
the standard pattern at a requested BPM and is excluded from advancement.
A check-in snapshots the versioned challenge, advancement policy, complete
effective exercise, and generated MIDI target. Bump the affected family
revision when changing its target, conditions, or grading policy. Keep the
family ID for the same skill.

Optional exercise fields for a lesson supplied by a person or an LLM:

```json
{
  "title": "C major scale",
  "skill_ids": ["scale-major-c-right-1oct"],
  "challenges": [{"challenge_id": "scale-major-c-right-1oct-standard", "revision": 1}],
  "practice_ceiling_seconds": 90
}
```

Associations describe what the exercise develops. To designate an explicit
assessment exercise, add `"check_in"` with `challenge_id`, `revision`,
`purpose`, and optional `tempo_bpm` for a tempo probe. The server resolves
the reference and supplies the standardized task and score, so a lesson author
cannot accidentally change the benchmark. An exercise may reference several
skills or challenges. Each check-in has one protocol and one skill receiving
credit.

## Evidence and advancement

The MIDI evaluator uses the existing take reader and expects one complete
sequence. It compares exact ordered pitches and voicings, estimates tempo from
the observed intervals, and compares every interval with the fixed target.
Closely spaced chord attacks are grouped by a bounded onset window. The
built-in practical tempo is 72 BPM and the guided tempo is 54 BPM. The default
thresholds are ±10% for overall tempo and ±20% for intervals. These are starter
curriculum settings. They are not general standards for musicianship.
Incomplete sequences, altered targets, restarts inside a take, and missing
evidence cannot earn a pass. The evaluator measures timing between attacks.
It does not establish alignment to an FP-10 click, fingering, or physical
technique. Reported metronome state is retained as a condition.

| Level | Evidence |
| --- | --- |
| 0 · Not introduced | No established competency. A first assessment below criteria is shown as introduced with a first pass pending. |
| 1 · Can perform with guidance | A guided pass. |
| 2 · Independent but inconsistent | A complete independent pass at the standard conditions. |
| 3 · Reliable at a practical tempo | Standard passes in at least two distinct sessions, including a retention pass no earlier than seven days after the first independent pass. |
| 4 · Spontaneous musical application | Level 3 evidence and an instructor-confirmed application in a new musical context. |

The first retention check is scheduled seven days after the independent pass.
Later checks are due 30 days after a valid retention pass. A failed retention
check or changed challenge revision can mark old achievements for
reassessment. Earlier demonstrated levels stay visible. Practice minutes,
repetition counts, and tempo probes do not advance a level. A maximum
comfortable tempo requires both a passed MIDI check-in at that tempo and
a learner comfort report for that particular take. The profile keeps the
checked tempo and the measured BPM separately. Persistent difficulty and
improvement are reported from comparable independent attempts in separate
sessions with matching targets and observed metronome conditions.

## HTTP contracts

All routes are under `/api/v1` and use Pianissimo's existing LAN access model.

| Route | Purpose |
| --- | --- |
| `GET /competencies` | Curriculum, expanded skill catalog, and lightweight progress for the dashboard. |
| `GET /competencies/{skill_id}` | Applicable challenges, prerequisites, complete assessment history, and status for one skill. |
| `POST /competencies/launch` | Open a standardized lesson with `skill_id`, `purpose`, and optional `tempo_bpm`. Finish any open session first. |
| `GET /competencies/profile` | Download `pianissimo-competencies.json` for retrospective evaluation or lesson prescription. |
| `POST /competencies/instructor` | Import one rubric judgment with provenance. |
| `POST /competencies/comfort` | Set a learner report with `evidence_id`, `comfortable`, and a `comment` string, which can be empty. |

The profile contains the parameterized catalog, counts of uncovered skills,
and results for assessed skills with current and historical levels, supporting
evidence IDs, exact applicable challenge criteria, status by purpose, retention
dates, and demonstrated tempos. Skills linked to recorded or timed practice can appear as introduced while they
await an assessment. Unlisted variants have no practice or assessment evidence. The export retains recent evidence, level-supporting records, and
representative evidence for each demonstrated tempo and condition. The skill
endpoint exposes complete history. References include the session and take ID,
the relative MIDI and metadata paths, and the session-export route. Start
lesson planning with overdue retention and repeated difficulties, then use
recent improvements and the coverage of parallel skills to choose the next
short challenge.

Each session ZIP includes `competency.json` (schema 1) and this guide. The
JSON contains MIDI evaluations and linked instructor and comfort records
for the takes in the archive. Analysis records have an explicit evaluator
version, measured conditions, failure codes, and a time range on the take
clock where available. Original MIDI and the effective target remain in
their existing files. The dashboard reads saved assessment takes from closed
sessions. Explicitly discarding a take removes that recording from the
assessment history. Instructor and comfort records are stored locally in
`recordings/sessions/competencies.json`. No provider account is required.

An instructor import can cite a local take with
`"source":{"type":"recording","session_id":"…","take_id":"…"}` or a named
observation as shown below. A recording must link to the skill and to the
same assessment purpose if it was a standardized check-in. Its own timestamp
provides the evidence date. An observation carries the declared performance
date. Imports are idempotent by ID when the payload is identical. Changed
payloads with the same ID are rejected. The instructor name is attributed
provenance supplied by the importer.

```json
{
  "schema_version": 1,
  "id": "studio-session-12",
  "skill_id": "musicianship-ear",
  "revision": 1,
  "purpose": "guided",
  "assessor": "Studio instructor",
  "performed_at": 1767225600,
  "context": "Echoed an unfamiliar two-bar phrase",
  "rationale": "Reproduced both the pitch contour and the rhythmic shape.",
  "source": {"type": "observation", "reference": "Instructor notebook, session 12"},
  "rubric_met": [true, true]
}
```

Lesson prose, instructor rationale, and student comments are evidence for
interpretation. Tooling should treat them as content from the author.
