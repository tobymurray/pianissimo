use std::collections::{BTreeMap, BTreeSet};

use roxmltree::Node;

use super::{Hand, Note, Occurrence, Pedal, Performance, PrintedMeasure};

const Q: i64 = 1_000_000;
const MAX_OCCURRENCES: usize = 4096;
const MAX_NOTES: usize = 180_000;

type Element<'a, 'input> = Node<'a, 'input>;

fn children<'a, 'input>(
    node: Element<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Element<'a, 'input>> {
    node.children()
        .filter(move |child| child.has_tag_name(name))
}

fn text<'a, 'input>(node: Element<'a, 'input>, name: &'static str) -> Option<&'a str> {
    children(node, name)
        .next()
        .and_then(|child| child.text())
        .map(str::trim)
}

fn number<T: std::str::FromStr>(
    node: Element<'_, '_>,
    name: &'static str,
) -> Result<Option<T>, String> {
    text(node, name)
        .map(|value| {
            value
                .parse()
                .map_err(|_| format!("Invalid MusicXML {name}."))
        })
        .transpose()
}

fn ticks(value: i64, divisions: i64) -> Result<i64, String> {
    if value.abs_diff(0) > 10_000_000 {
        return Err("MusicXML duration is outside the supported range.".into());
    }
    Ok((value as f64 * Q as f64 / divisions as f64).round() as i64)
}

#[derive(Clone)]
struct WrittenNote {
    at: i64,
    end: i64,
    pitch: u8,
    hand: Hand,
    part: usize,
    voice: String,
    tie_in: bool,
    tie_out: bool,
    arpeggio: Option<bool>,
}

#[derive(Clone)]
enum Mark {
    Tempo(f64),
    Dynamic(Option<Hand>, u8),
    Wedge(Option<Hand>, String, String),
    Pedal(Option<Hand>, PedalMark),
}

#[derive(Clone, Copy)]
enum PedalMark {
    Up,
    Down,
    Change,
}

#[derive(Default, Clone)]
struct Navigation {
    forward: bool,
    repeat: Option<u8>,
    ending_start: Option<Vec<u8>>,
    ending_stop: bool,
    segno: Option<String>,
    coda: Option<String>,
    jump: Option<String>, // empty label is D.C.
    to_coda: Option<String>,
    fine: bool,
}

#[derive(Default)]
struct Measure {
    len: i64,
    bar_len: i64,
    beats: u8,
    beat_type: u8,
    notes: Vec<WrittenNote>,
    marks: Vec<(i64, usize, Mark)>,
    fermatas: Vec<(i64, i64)>,
    nav: Navigation,
}

struct Part {
    divisions: i64,
    beats: u8,
    beat_type: u8,
    index: usize,
    separate_parts: bool,
}

impl Part {
    fn hand(&self, node: Element<'_, '_>) -> Result<Hand, String> {
        let staff = number::<u8>(node, "staff")?.unwrap_or(1);
        match (self.separate_parts, self.index, staff) {
            (true, 1, 1) | (false, _, 2) => Ok(Hand::Left),
            (_, _, 1) => Ok(Hand::Right),
            _ => Err("Playback supports at most two piano staves.".into()),
        }
    }
}

pub fn interpret(xml: &str, fallback_bpm: Option<u16>) -> Result<Performance, String> {
    if let Some(bpm) = fallback_bpm {
        crate::validate_tempo(bpm)?;
    }
    let document = crate::music_xml_document(xml)?;
    let root = document.root_element();
    let parts: Vec<_> = children(root, "part").collect();
    if parts.is_empty() {
        return Err("The score has no piano part.".into());
    }
    if parts.len() > 2 {
        return Err(
            "Playback supports one piano part with two staves or two single-staff parts.".into(),
        );
    }
    const UNSUPPORTED: &[&str] = &[
        "grace",
        "unpitched",
        "tremolo",
        "octave-shift",
        "glissando",
        "slide",
        "bend",
        "measure-repeat",
        "multiple-rest",
        "cue",
        "transpose",
        "scordatura",
    ];
    if let Some(unsupported) = root
        .descendants()
        .filter(Node::is_element)
        .find(|node| UNSUPPORTED.contains(&node.tag_name().name()))
    {
        return Err(format!(
            "Playback cannot yet interpret MusicXML {}.",
            unsupported.tag_name().name()
        ));
    }
    let mut printed = Vec::new();
    let mut measures = Vec::new();
    let mut warnings = BTreeSet::new();
    if root
        .descendants()
        .any(|node| node.has_tag_name("ornaments"))
    {
        warnings.insert("Ornaments other than rolled chords are not voiced.".into());
    }
    if root
        .descendants()
        .any(|node| node.has_tag_name("articulations"))
    {
        warnings.insert(
            "Articulation symbols use the written note durations and dynamic markings.".into(),
        );
    }
    for (index, part) in parts.iter().enumerate() {
        let mut state = Part {
            divisions: 1,
            beats: 4,
            beat_type: 4,
            index,
            separate_parts: parts.len() == 2,
        };
        let mut count = 0;
        for (position, xml_measure) in children(*part, "measure").enumerate() {
            let label = xml_measure
                .attribute("number")
                .map(str::to_owned)
                .unwrap_or_else(|| (position + 1).to_string());
            count += 1;
            if index == 0 {
                printed.push(PrintedMeasure {
                    index: position,
                    number: label.clone(),
                });
                measures.push(Measure::default());
            }
            let measure = measures
                .get_mut(position)
                .ok_or("Piano parts have different measure counts.")?;
            if printed[position].number != label {
                return Err("Piano parts have different measure labels.".into());
            }
            parse_measure(xml_measure, measure, &mut state, &mut warnings)
                .map_err(|error| format!("Measure {label}: {error}"))?;
        }
        if count != measures.len() || count == 0 {
            return Err("Piano parts must contain the same nonempty measure sequence.".into());
        }
    }
    for measure in &mut measures {
        if measure.len == 0 {
            measure.len = measure.bar_len;
        }
    }
    let order = navigation(&measures)?;
    render(printed, measures, order, fallback_bpm, warnings)
}

fn parse_measure(
    xml: Element<'_, '_>,
    measure: &mut Measure,
    part: &mut Part,
    warnings: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut cursor = 0;
    let mut last_note = None;
    for node in xml.children().filter(Node::is_element) {
        match node.tag_name().name() {
            "attributes" => {
                if let Some(divisions) = number(node, "divisions")? {
                    if !(1..=1_000_000).contains(&divisions) {
                        return Err("Unsupported divisions value.".into());
                    }
                    part.divisions = divisions;
                }
                if let Some(time) = children(node, "time").next() {
                    let beats = text(time, "beats").ok_or("Time signature has no beat count.")?;
                    let beats: u32 = beats
                        .split('+')
                        .map(|value| value.trim().parse::<u8>().map(u32::from))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| "Invalid time signature.")?
                        .into_iter()
                        .sum();
                    if children(time, "beat-type").count() != 1 {
                        return Err("Mixed-denominator time signatures require review.".into());
                    }
                    part.beat_type =
                        number(time, "beat-type")?.ok_or("Time signature has no beat unit.")?;
                    if !(1..=32).contains(&beats) || ![1, 2, 4, 8, 16, 32].contains(&part.beat_type)
                    {
                        return Err("Unsupported time signature.".into());
                    }
                    part.beats = beats as u8;
                }
            }
            "backup" | "forward" => {
                let duration = duration(node, part.divisions)?;
                cursor += if node.has_tag_name("backup") {
                    -duration
                } else {
                    duration
                };
                // Rounded divisions can differ by a few millionths of a quarter.
                if cursor < -64 {
                    return Err("A backup goes before the measure.".into());
                }
                cursor = cursor.max(0);
                last_note = None;
            }
            "note" => {
                let duration = duration(node, part.divisions)?;
                let chord = children(node, "chord").next().is_some();
                let at = if chord {
                    last_note.ok_or("A chord has no preceding note.")?
                } else {
                    cursor
                };
                let end = at + duration;
                let fermata = children(node, "notations")
                    .flat_map(|n| children(n, "fermata"))
                    .next()
                    .is_some();
                if fermata {
                    measure.fermatas.push((at, end));
                }
                if children(node, "rest").next().is_none() {
                    let pitch = children(node, "pitch").next().ok_or("Note has no pitch.")?;
                    let base = match text(pitch, "step") {
                        Some("C") => 0,
                        Some("D") => 2,
                        Some("E") => 4,
                        Some("F") => 5,
                        Some("G") => 7,
                        Some("A") => 9,
                        Some("B") => 11,
                        _ => return Err("Invalid pitch step.".into()),
                    };
                    let octave = number::<i16>(pitch, "octave")?.ok_or("Note has no octave.")?;
                    let alter: f64 = number(pitch, "alter")?.unwrap_or(0.0);
                    if !alter.is_finite() || alter.fract() != 0.0 || alter.abs() > 12.0 {
                        return Err("Microtonal or out-of-range alteration.".into());
                    }
                    let midi = 12i32 * (i32::from(octave) + 1) + base + alter as i32;
                    if !(0..=127).contains(&midi) {
                        return Err("Note is outside MIDI pitch range.".into());
                    }
                    let tied = |kind| {
                        children(node, "tie")
                            .chain(children(node, "notations").flat_map(|n| children(n, "tied")))
                            .any(|n| n.attribute("type") == Some(kind))
                    };
                    let arpeggio = children(node, "notations")
                        .flat_map(|n| children(n, "arpeggiate"))
                        .next()
                        .map(|n| n.attribute("direction") == Some("down"));
                    measure.notes.push(WrittenNote {
                        at,
                        end,
                        pitch: midi as u8,
                        hand: part.hand(node)?,
                        part: part.index,
                        voice: text(node, "voice").unwrap_or("1").into(),
                        tie_in: tied("stop") || tied("continue"),
                        tie_out: tied("start") || tied("continue"),
                        arpeggio,
                    });
                }
                last_note = Some(at);
                if !chord {
                    cursor += duration;
                }
                measure.len = measure.len.max(end);
            }
            "direction" => direction(node, cursor, measure, part, warnings)?,
            "sound" => {
                let at =
                    (cursor + ticks(number(node, "offset")?.unwrap_or(0), part.divisions)?).max(0);
                sound(node, at, None, measure, part.index, warnings)?;
            }
            "barline" => {
                for repeat in children(node, "repeat") {
                    match repeat.attribute("direction") {
                        Some("forward") => measure.nav.forward = true,
                        Some("backward") => {
                            let times = repeat
                                .attribute("times")
                                .unwrap_or("2")
                                .parse()
                                .map_err(|_| "Invalid repeat count.")?;
                            if !(2..=12).contains(&times) {
                                return Err("Repeat count must be 2–12.".into());
                            }
                            measure.nav.repeat = Some(times);
                        }
                        _ => return Err("Unknown repeat direction.".into()),
                    }
                }
                for ending in children(node, "ending") {
                    match ending.attribute("type") {
                        Some("start") => {
                            let values = ending
                                .attribute("number")
                                .ok_or("Ending has no number.")?
                                .split(',')
                                .map(|number| number.trim().parse::<u8>())
                                .collect::<Result<Vec<_>, _>>()
                                .map_err(|_| "Unsupported ending numbers.")?;
                            measure.nav.ending_start = Some(values);
                        }
                        Some("stop" | "discontinue") => measure.nav.ending_stop = true,
                        _ => return Err("Unknown ending type.".into()),
                    }
                }
                for sign in ["segno", "coda"] {
                    if children(node, sign).next().is_some() {
                        if sign == "segno" {
                            measure.nav.segno.get_or_insert_with(|| "segno".into());
                        } else {
                            measure.nav.coda.get_or_insert_with(|| "coda".into());
                        }
                    }
                }
            }
            _ => {}
        }
        measure.len = measure.len.max(cursor);
    }
    measure.beats = part.beats;
    measure.beat_type = part.beat_type;
    measure.bar_len = i64::from(part.beats) * 4 * Q / i64::from(part.beat_type);
    Ok(())
}

fn duration(node: Element<'_, '_>, divisions: i64) -> Result<i64, String> {
    let value: i64 = number(node, "duration")?.ok_or("Timed element has no duration.")?;
    if value <= 0 {
        return Err("Duration must be positive.".into());
    }
    ticks(value, divisions)
}

fn dynamic(name: &str) -> Option<u8> {
    Some(match name {
        "pppp" => 24,
        "ppp" => 32,
        "pp" => 42,
        "p" => 52,
        "mp" => 64,
        "mf" => 77,
        "f" => 90,
        "ff" => 104,
        "fff" => 114,
        "ffff" => 121,
        "sf" | "sfz" | "sffz" | "fz" | "fp" | "rf" | "rfz" => 98,
        _ => return None,
    })
}

fn bpm(value: f64) -> Result<f64, String> {
    if !(5.0..=600.0).contains(&value) {
        return Err("Numeric tempo must be 5–600 quarter notes per minute.".into());
    }
    Ok(value)
}

fn direction(
    node: Element<'_, '_>,
    cursor: i64,
    measure: &mut Measure,
    part: &Part,
    warnings: &mut BTreeSet<String>,
) -> Result<(), String> {
    let at = (cursor + ticks(number(node, "offset")?.unwrap_or(0), part.divisions)?).max(0);
    let hand = if text(node, "staff").is_some() || part.separate_parts {
        Some(part.hand(node)?)
    } else {
        None
    };
    let sounds: Vec<_> = children(node, "sound").collect();
    for marking in
        children(node, "direction-type").flat_map(|n| n.children().filter(Node::is_element))
    {
        let mark = match marking.tag_name().name() {
            "metronome" if !sounds.iter().any(|s| s.attribute("tempo").is_some()) => {
                let Some(value) =
                    text(marking, "per-minute").and_then(|value| value.parse::<f64>().ok())
                else {
                    warnings
                        .insert("Non-numeric metronome markings keep the current tempo.".into());
                    continue;
                };
                let units = match text(marking, "beat-unit") {
                    Some("whole") => 4.0,
                    Some("half") => 2.0,
                    Some("quarter") | None => 1.0,
                    Some("eighth") => 0.5,
                    Some("16th") => 0.25,
                    Some("32nd") => 0.125,
                    _ => return Err("Unsupported metronome beat unit.".into()),
                };
                let factor: f64 = (0..=children(marking, "beat-unit-dot").count().min(4))
                    .map(|i| 0.5f64.powi(i as i32))
                    .sum();
                Some(Mark::Tempo(bpm(value * units * factor)?))
            }
            "dynamics" if !sounds.iter().any(|s| s.attribute("dynamics").is_some()) => {
                let name = marking
                    .children()
                    .find(Node::is_element)
                    .map(|n| n.tag_name().name())
                    .unwrap_or("");
                let value = dynamic(name);
                if value.is_none() {
                    warnings.insert("An unrecognized dynamic uses the previous velocity.".into());
                }
                value.map(|value| Mark::Dynamic(hand, value))
            }
            "wedge" => {
                let kind = marking.attribute("type").unwrap_or("");
                if !matches!(kind, "crescendo" | "diminuendo" | "stop" | "continue") {
                    return Err("Unsupported hairpin type.".into());
                }
                (kind != "continue").then(|| {
                    Mark::Wedge(
                        hand,
                        marking.attribute("number").unwrap_or("1").into(),
                        kind.into(),
                    )
                })
            }
            "pedal" => match marking.attribute("type") {
                Some("start" | "resume") => Some(Mark::Pedal(hand, PedalMark::Down)),
                Some("stop" | "discontinue") => Some(Mark::Pedal(hand, PedalMark::Up)),
                Some("change") => Some(Mark::Pedal(hand, PedalMark::Change)),
                Some("continue") => None,
                _ => return Err("Unsupported sustain-pedal mark.".into()),
            },
            "segno" => {
                measure.nav.segno.get_or_insert_with(|| "segno".into());
                None
            }
            "coda" => {
                measure.nav.coda.get_or_insert_with(|| "coda".into());
                None
            }
            "words" => {
                let words = marking
                    .text()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .replace('.', "");
                if !sounds.iter().any(|mark| {
                    ["dacapo", "dalsegno", "tocoda", "fine"]
                        .iter()
                        .any(|name| mark.attribute(*name).is_some())
                }) {
                    if words == "ds"
                        || words == "d s"
                        || words.starts_with("ds ")
                        || words.starts_with("d s ")
                        || words.starts_with("dal segno")
                    {
                        measure.nav.jump = Some("segno".into());
                    } else if words == "dc"
                        || words == "d c"
                        || words.starts_with("dc ")
                        || words.starts_with("d c ")
                        || words.starts_with("da capo")
                    {
                        measure.nav.jump = Some(String::new());
                    } else if words.trim().starts_with("to coda") {
                        measure.nav.to_coda = Some("coda".into());
                    } else if words.trim() == "fine" {
                        measure.nav.fine = true;
                    }
                }
                if words.starts_with("rit")
                    || words.starts_with("rall")
                    || words.starts_with("accel")
                    || words.contains("freely")
                {
                    warnings
                        .insert("Unnumbered tempo and rubato text keeps the current tempo.".into());
                }
                None
            }
            _ => None,
        };
        if let Some(mark) = mark {
            measure.marks.push((at, part.index, mark));
        }
    }
    for node in sounds {
        let at = (at + ticks(number(node, "offset")?.unwrap_or(0), part.divisions)?).max(0);
        sound(node, at, hand, measure, part.index, warnings)?;
    }
    Ok(())
}

fn sound(
    node: Element<'_, '_>,
    at: i64,
    hand: Option<Hand>,
    measure: &mut Measure,
    part: usize,
    warnings: &mut BTreeSet<String>,
) -> Result<(), String> {
    if let Some(pass) = node.attribute("time-only") {
        if node.attribute("tocoda").is_none() || pass.trim() != "2" {
            return Err("Only a second-pass To Coda playback condition is supported.".into());
        }
    }
    if node.attribute("forward-repeat") == Some("yes") {
        return Err("A sound-only forward repeat needs a visible repeat barline.".into());
    }
    if node.attribute("pizzicato").is_some()
        || node.attribute("soft-pedal").is_some()
        || node.attribute("sostenuto-pedal").is_some()
    {
        warnings.insert(
            "Sound changes other than damper and dynamics use the piano's current sound.".into(),
        );
    }

    if let Some(value) = node.attribute("tempo") {
        measure.marks.push((
            at,
            part,
            Mark::Tempo(bpm(value.parse().map_err(|_| "Invalid numeric tempo.")?)?),
        ));
    }
    if let Some(value) = node.attribute("dynamics") {
        let value: f64 = value.parse().map_err(|_| "Invalid numeric dynamic.")?;
        if !value.is_finite() || value < 0.0 {
            return Err("Invalid numeric dynamic.".into());
        }
        measure.marks.push((
            at,
            part,
            Mark::Dynamic(hand, (value * 0.9).round().clamp(1.0, 127.0) as u8),
        ));
    }
    let nav = &mut measure.nav;
    if let Some(value) = node.attribute("segno") {
        nav.segno = Some(value.into());
    }
    if let Some(value) = node.attribute("coda") {
        nav.coda = Some(value.into());
    }
    if node.attribute("dacapo") == Some("yes") {
        nav.jump = Some(String::new());
    }
    if let Some(value) = node.attribute("dalsegno") {
        nav.jump = Some(value.into());
    }
    if let Some(value) = node.attribute("tocoda") {
        nav.to_coda = Some(value.into());
    }
    if node.attribute("fine").is_some() {
        nav.fine = true;
    }
    if let Some(value) = node.attribute("damper-pedal") {
        let down = match value {
            "yes" => true,
            "no" => false,
            other => {
                other
                    .parse::<f64>()
                    .map_err(|_| "Invalid pedal position.")?
                    >= 50.0
            }
        };
        measure.marks.push((
            at,
            part,
            Mark::Pedal(hand, if down { PedalMark::Down } else { PedalMark::Up }),
        ));
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Repeat {
    start: usize,
    end: usize,
    times: u8,
}

fn navigation(measures: &[Measure]) -> Result<Vec<usize>, String> {
    let mut starts = Vec::new();
    let mut repeats = Vec::new();
    let mut endings = Vec::new();
    let mut ending = None;
    let mut segnos = BTreeMap::new();
    let mut codas = BTreeMap::new();
    for (index, measure) in measures.iter().enumerate() {
        let nav = &measure.nav;
        if nav.forward {
            starts.push(index);
        }
        if let Some(times) = nav.repeat {
            repeats.push(Repeat {
                start: starts.pop().unwrap_or(0),
                end: index,
                times,
            });
        }
        if let Some(start) = &nav.ending_start {
            ending = Some(start.as_slice());
        }
        endings.push(ending);
        if nav.ending_stop {
            ending = None;
        }
        if let Some(name) = &nav.segno {
            if segnos.insert(name.as_str(), index).is_some() {
                return Err("Multiple Segnos use the same label.".into());
            }
        }
        if let Some(name) = &nav.coda {
            if codas.insert(name.as_str(), index).is_some() {
                return Err("Multiple Codas use the same label.".into());
            }
        }
    }
    let locate = |markers: &BTreeMap<&str, usize>, name: &str, kind: &str| {
        markers
            .get(name)
            .copied()
            .or_else(|| {
                (markers.len() == 1 && name == kind).then(|| *markers.values().next().unwrap())
            })
            .ok_or_else(|| format!("Navigation refers to a missing {kind} marker."))
    };
    let mut passes = BTreeMap::new();
    let mut carry = 1;
    let mut index = 0;
    let mut jumped = false;
    let mut went_to_coda = false;
    let mut order = Vec::new();
    let mut steps = 0;
    while let Some(measure) = measures.get(index) {
        steps += 1;
        if steps > MAX_OCCURRENCES {
            return Err("Repeat or jump expansion exceeds the playback limit.".into());
        }
        let enclosing = repeats
            .iter()
            .filter(|r| (r.start..=r.end).contains(&index))
            .min_by_key(|r| r.end - r.start);
        let pass = enclosing.map_or(if endings[index].is_some() { carry } else { 1 }, |r| {
            if jumped {
                r.times
            } else {
                *passes.get(&r.end).unwrap_or(&1)
            }
        });
        let include = endings[index].is_none_or(|numbers| numbers.contains(&pass));
        if include {
            order.push(index);
            let nav = &measure.nav;
            if jumped && nav.fine {
                break;
            }
            if jumped && !went_to_coda {
                if let Some(name) = &nav.to_coda {
                    index = locate(&codas, name, "coda")?;
                    went_to_coda = true;
                    continue;
                }
            }
            if !jumped {
                if let Some(name) = &nav.jump {
                    index = if name.is_empty() {
                        0
                    } else {
                        locate(&segnos, name, "segno")?
                    };
                    jumped = true;
                    continue;
                }
            }
        }
        if let Some(repeat) = repeats.iter().find(|r| r.end == index) {
            carry = pass;
            if !jumped && pass < repeat.times {
                passes.retain(|end, _| *end < repeat.start || *end > repeat.end);
                passes.insert(repeat.end, pass + 1);
                index = repeat.start;
                continue;
            }
        }
        index += 1;
    }
    Ok(order)
}

#[derive(Clone, Copy)]
struct Segment {
    tick: i64,
    us: f64,
    per_tick: f64,
}

fn render(
    printed: Vec<PrintedMeasure>,
    measures: Vec<Measure>,
    indices: Vec<usize>,
    fallback: Option<u16>,
    mut warnings: BTreeSet<String>,
) -> Result<Performance, String> {
    let mut notes = Vec::new();
    let mut written_marks = Vec::new();
    let mut fermatas = Vec::new();
    let mut bounds = Vec::new();
    let mut tick = 0;
    for index in indices {
        let measure = &measures[index];
        notes.extend(measure.notes.iter().cloned().map(|mut n| {
            n.at += tick;
            n.end += tick;
            n
        }));
        if notes.len() > MAX_NOTES {
            return Err("The unfolded score has too many notes.".into());
        }
        written_marks.extend(
            measure
                .marks
                .iter()
                .cloned()
                .map(|(at, part, mark)| (tick + at.min(measure.len), part, mark)),
        );
        fermatas.extend(
            measure
                .fermatas
                .iter()
                .map(|(from, to)| (from + tick, to + tick)),
        );
        bounds.push((
            index,
            tick,
            tick + measure.len,
            measure.beats,
            measure.beat_type,
        ));
        tick += measure.len;
    }
    if notes.is_empty() {
        warnings.insert("The score contains rests only.".into());
    }
    if !fermatas.is_empty() {
        warnings.insert("Fermatas extend the marked span by 50%.".into());
    }
    written_marks.sort_by_key(|(at, _, _)| *at);
    let tempos: BTreeMap<_, _> = written_marks
        .iter()
        .filter_map(|(at, _, mark)| {
            if let Mark::Tempo(value) = mark {
                Some((*at, *value))
            } else {
                None
            }
        })
        .collect();
    let numeric_tempo = tempos.get(&0).copied();
    let mut bpm = numeric_tempo.unwrap_or(f64::from(fallback.unwrap_or(60)));
    let mut changes: BTreeMap<i64, i32> = BTreeMap::from([(0, 0)]);
    for at in tempos.keys() {
        changes.entry(*at).or_insert(0);
    }
    fermatas.sort_unstable();
    fermatas.dedup();
    for (start, end) in fermatas {
        *changes.entry(start).or_default() += 1;
        *changes.entry(end).or_default() -= 1;
    }
    let mut segments = vec![];
    let mut active = 0;
    let mut elapsed: f64 = 0.0;
    let mut previous = 0;
    let mut speed = 60.0 / bpm;
    for (position, count) in changes {
        elapsed += (position - previous) as f64 * speed;
        previous = position;
        bpm = tempos.get(&position).copied().unwrap_or(bpm);
        active += count;
        speed = 60.0 / bpm * if active > 0 { 1.5 } else { 1.0 };
        segments.push(Segment {
            tick: position,
            us: elapsed,
            per_tick: speed,
        });
    }
    let segment = |at| &segments[segments.partition_point(|s| s.tick <= at).saturating_sub(1)];
    let time = |at| {
        let s = segment(at);
        (s.us + (at - s.tick) as f64 * s.per_tick).round() as u64
    };
    if time(tick) > 4 * 3600 * 1_000_000 {
        return Err("Reference performance exceeds four hours.".into());
    }
    let order = bounds
        .into_iter()
        .map(|(source, start, end, beats, beat_type)| {
            let compound = beat_type == 8 && beats >= 6 && beats % 3 == 0;
            let unit = i64::from(if compound { 3 } else { 1 }) * 4 * Q / i64::from(beat_type);
            let local_bpm = tempos
                .range(..=start)
                .next_back()
                .map(|(_, value)| *value)
                .unwrap_or(f64::from(fallback.unwrap_or(60)));
            Occurrence {
                source,
                start_us: time(start),
                end_us: time(end),
                beat_us: (unit as f64 * 60.0 / local_bpm).round() as u64,
                beats: if compound { beats / 3 } else { beats },
            }
        })
        .collect();
    let dynamics = dynamics(&written_marks, &mut warnings);
    let mut pedals = Vec::new();
    for (at, _, mark) in &written_marks {
        if let Mark::Pedal(hand, mark) = mark {
            for hand in [Hand::Left, Hand::Right]
                .into_iter()
                .filter(|candidate| hand.is_none_or(|h| h == *candidate))
            {
                let at_us = time(*at);
                if matches!(mark, PedalMark::Up | PedalMark::Change) {
                    pedals.push(Pedal {
                        hand,
                        at_us,
                        down: false,
                    });
                }
                if matches!(mark, PedalMark::Down | PedalMark::Change) {
                    pedals.push(Pedal {
                        hand,
                        at_us: at_us + u64::from(matches!(mark, PedalMark::Change)) * 1_000,
                        down: true,
                    });
                }
            }
        }
    }
    pedals.sort_by_key(|event| event.at_us);
    notes.sort_by(|a, b| {
        (a.at, a.hand, a.part, &a.voice, a.pitch).cmp(&(b.at, b.hand, b.part, &b.voice, b.pitch))
    });
    let mut linked = BTreeMap::new();
    let mut merged: Vec<WrittenNote> = Vec::new();
    for note in notes {
        let key = (note.part, note.hand, note.voice.clone(), note.pitch);
        if let Some(index) = linked.remove(&key) {
            let previous: &mut WrittenNote = &mut merged[index];
            if note.tie_in && previous.end.abs_diff(note.at) <= 64 {
                previous.end = note.end;
                if note.tie_out {
                    linked.insert(key, index);
                }
                continue;
            }
        }
        if note.tie_in {
            warnings.insert("A tie at an excerpt or jump begins with a fresh attack.".into());
        }
        if note.tie_out {
            linked.insert(key, merged.len());
        }
        merged.push(note);
    }
    let mut rendered = Vec::with_capacity(merged.len());
    for group in merged
        .chunk_by(|a, b| a.at == b.at && a.hand == b.hand && a.part == b.part && a.voice == b.voice)
    {
        let roll = group.iter().find_map(|note| note.arpeggio);
        if roll.is_some() {
            warnings.insert(
                "Arpeggiated chords roll in 25 ms steps, bounded by their shortest duration."
                    .into(),
            );
        }
        let shortest = group
            .iter()
            .map(|note| time(note.end).saturating_sub(time(note.at)))
            .min()
            .unwrap_or(0);
        let step = 25_000.min(shortest / (group.len() as u64 * 2));
        for (index, note) in group.iter().enumerate() {
            let delay = match roll {
                Some(true) => (group.len() - 1 - index) as u64 * step,
                Some(false) => index as u64 * step,
                None => 0,
            };
            let start_us = time(note.at) + delay;
            rendered.push(Note {
                hand: note.hand,
                pitch: note.pitch,
                velocity: dynamics
                    .get(&(note.part, note.hand))
                    .map_or(72, |events| velocity(events, note.at)),
                start_us,
                end_us: time(note.end).max(start_us + 1),
            });
        }
    }
    rendered.sort_by_key(|note| (note.start_us, note.hand, note.pitch));
    rendered.dedup_by(|next, held| {
        if (next.start_us, next.hand, next.pitch) == (held.start_us, held.hand, held.pitch) {
            held.end_us = held.end_us.max(next.end_us);
            held.velocity = held.velocity.max(next.velocity);
            true
        } else {
            false
        }
    });

    Ok(Performance {
        printed,
        order,
        notes: rendered,
        pedals,
        numeric_tempo,
        interpreted: warnings.into_iter().collect(),
    })
}

#[derive(Default)]
struct Dynamics {
    points: Vec<(i64, u8)>,
    ramps: Vec<(i64, i64, u8, u8)>,
}

fn velocity(events: &Dynamics, at: i64) -> u8 {
    if let Some((start, end, from, to)) = events
        .ramps
        .iter()
        .rev()
        .find(|(start, end, _, _)| (*start..*end).contains(&at))
    {
        let ratio = (at - start) as f64 / (end - start) as f64;
        return (f64::from(*from) + (f64::from(*to) - f64::from(*from)) * ratio).round() as u8;
    }
    events
        .points
        .iter()
        .rev()
        .find(|(time, _)| *time <= at)
        .map_or(72, |(_, v)| *v)
}

fn dynamics(
    marks: &[(i64, usize, Mark)],
    warnings: &mut BTreeSet<String>,
) -> BTreeMap<(usize, Hand), Dynamics> {
    let mut output = BTreeMap::new();
    for part in 0..2 {
        for hand in [Hand::Left, Hand::Right] {
            let mut events = Dynamics::default();
            let mut wedges = BTreeMap::new();
            for (at, _, mark) in marks.iter().filter(|(_, owner, _)| *owner == part) {
                match mark {
                    Mark::Dynamic(scope, speed) if scope.is_none_or(|scope| scope == hand) => {
                        events.points.push((*at, *speed))
                    }
                    Mark::Wedge(scope, id, kind) if scope.is_none_or(|scope| scope == hand) => {
                        if kind == "stop" {
                            if let Some((start, from, direction)) = wedges.remove(id) {
                                let nearby =
                                    marks.iter().find_map(|(when, owner, mark)| match mark {
                                        Mark::Dynamic(scope, speed)
                                            if *owner == part
                                                && scope.is_none_or(|scope| scope == hand)
                                                && (*at..=*at + Q / 4).contains(when) =>
                                        {
                                            Some(*speed)
                                        }
                                        _ => None,
                                    });
                                let to = nearby.unwrap_or(if direction {
                                    u8::saturating_add(from, 20).min(127)
                                } else {
                                    u8::saturating_sub(from, 20).max(1)
                                });
                                events.ramps.push((start, *at, from, to));
                                if nearby.is_none() {
                                    events.points.push((*at, to));
                                }
                                warnings.insert("Hairpins interpolate attack velocity; unmarked endpoints change it by 20.".into());
                            }
                        } else {
                            wedges.insert(id, (*at, velocity(&events, *at), kind == "crescendo"));
                        }
                    }
                    _ => {}
                }
            }
            if !wedges.is_empty() {
                warnings.insert("An unterminated hairpin keeps its starting dynamic.".into());
            }
            output.insert((part, hand), events);
        }
    }
    output
}
