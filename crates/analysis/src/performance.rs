//! What a take sounded like, on the clock its metadata uses.
use std::collections::BTreeMap;

use midly::{MidiMessage, Smf, TrackEventKind};
use pianissimo_domain::TakeMetadata;

const DAMPER: u8 = 64;
/// Pedal positions from here up count as down.
const PEDAL_DOWN: u8 = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub onset_us: f64,
    /// When the key came up.
    pub release_us: f64,
    pub pitch: u8,
    pub velocity: u8,
    /// Still held when recording stopped, so its length is unknown.
    pub cut_short: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Performance {
    /// In order of onset.
    pub notes: Vec<Note>,
    /// Intervals with the damper pedal down.
    pub damper: Vec<(f64, f64)>,
    pub elapsed_us: f64,
    pub pedal_used: bool,
}

impl Performance {
    pub fn read(midi: &[u8], metadata: &TakeMetadata) -> Result<Self, String> {
        let smf = Smf::parse(midi).map_err(|error| format!("unreadable MIDI: {error}"))?;
        let [track] = smf.tracks.as_slice() else {
            return Err("expected a single MIDI track".into());
        };
        let elapsed_us = metadata.elapsed_us as f64;
        let mut notes: Vec<Note> = Vec::new();
        let mut held: BTreeMap<(u8, u8), usize> = BTreeMap::new();
        let mut damper = Vec::new();
        let mut down = metadata
            .pedals_at_start
            .get(&DAMPER)
            .is_some_and(|value| *value >= PEDAL_DOWN)
            .then_some(0.0);
        let is_pedal = |number: u8| matches!(number, 64 | 66 | 67);
        let mut pedal_used = metadata
            .pedals_at_start
            .iter()
            .any(|(&number, &value)| is_pedal(number) && value > 0);
        let mut ticks = 0_u64;
        for event in track {
            ticks += u64::from(event.delta.as_int());
            let TrackEventKind::Midi { channel, message } = event.kind else {
                continue;
            };
            let at =
                (metadata.midi_zero_offset_us + ticks * u64::from(metadata.midi_tick_us)) as f64;
            if let MidiMessage::Controller { controller, value } = message {
                pedal_used |= is_pedal(controller.as_int()) && value.as_int() > 0;
            }
            let released = match message {
                MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                    let key = (channel.as_int(), key.as_int());
                    // A second strike without a release ends the first.
                    if let Some(index) = held.insert(key, notes.len()) {
                        notes[index].release_us = at;
                    }
                    notes.push(Note {
                        onset_us: at,
                        release_us: elapsed_us,
                        pitch: key.1,
                        velocity: vel.as_int(),
                        cut_short: false,
                    });
                    continue;
                }
                MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => key.as_int(),
                MidiMessage::Controller { controller, value } if controller == DAMPER => {
                    if value.as_int() >= PEDAL_DOWN {
                        down = down.or(Some(at));
                    } else if let Some(start) = down.take() {
                        damper.push((start, at));
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(index) = held.remove(&(channel.as_int(), released)) {
                notes[index].release_us = at;
            }
        }
        damper.extend(down.map(|start| (start, elapsed_us)));
        // The recorder ends these at the stop, so the last note on each key was cut.
        for pitch in &metadata.released_by_recorder.notes {
            if let Some(note) = notes.iter_mut().rev().find(|note| note.pitch == *pitch) {
                note.cut_short = true;
            }
        }
        Ok(Self {
            notes,
            damper,
            elapsed_us,
            pedal_used,
        })
    }

    /// When a note stops sounding, which the damper pedal can delay.
    pub fn sounding_end(&self, note: &Note) -> f64 {
        self.damper
            .iter()
            .find(|(start, end)| *start <= note.release_us && note.release_us < *end)
            .map_or(note.release_us, |(_, end)| *end)
    }
}

const NAMES: [&str; 12] = [
    "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B",
];

pub fn class_name(class: u8) -> &'static str {
    NAMES[usize::from(class % 12)]
}

/// Names middle C, note 60, as C4.
pub fn note_name(pitch: u8) -> String {
    format!("{}{}", class_name(pitch), i16::from(pitch) / 12 - 1)
}
