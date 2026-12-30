//! Roland model 00 00 00 28, RQ1 and DT1 framing.

pub type Address = [u8; 4];

const HEADER: [u8; 7] = [0xf0, 0x41, 0x10, 0, 0, 0, 0x28];
pub const IDENTITY_REQUEST: [u8; 6] = [0xf0, 0x7e, 0x10, 0x06, 0x01, 0xf7];

fn checksum(bytes: &[u8]) -> u8 {
    0u8.wrapping_sub(bytes.iter().copied().fold(0u8, u8::wrapping_add)) & 0x7f
}

fn frame(command: u8, address: Address, data: &[u8]) -> Vec<u8> {
    let mut bytes = HEADER.to_vec();
    bytes.push(command);
    bytes.extend(address);
    bytes.extend(data);
    bytes.push(checksum(&bytes[8..]));
    bytes.push(0xf7);
    bytes
}

pub fn read(address: Address, size: u8) -> Vec<u8> {
    frame(0x11, address, &[0, 0, 0, size])
}

pub fn write(address: Address, data: &[u8]) -> Vec<u8> {
    frame(0x12, address, data)
}

pub fn decode(bytes: &[u8]) -> Option<(Address, &[u8])> {
    if bytes.len() < 15
        || !bytes.starts_with(&HEADER)
        || bytes[7] != 0x12
        || bytes.last() != Some(&0xf7)
    {
        return None;
    }
    let end = bytes.len() - 2;
    if bytes[8..=end].iter().any(|b| *b >= 0x80) || checksum(&bytes[8..end]) != bytes[end] {
        return None;
    }
    Some((bytes[8..12].try_into().ok()?, &bytes[12..end]))
}

pub const REMOTE: Address = [1, 0, 3, 6];
pub const PLAYBACK: Address = [1, 0, 1, 7];
pub const SETTINGS: Address = [1, 0, 2, 0x1f];
pub const TOGGLE: Address = [1, 0, 5, 9];
pub const TEMPO: Address = [1, 0, 3, 9];
pub const VOLUME: Address = [1, 0, 2, 0x21];

pub const BEATS: [&str; 13] = [
    "2/2", "3/2", "2/4", "3/4", "4/4", "5/4", "6/4", "7/4", "3/8", "6/8", "8/8", "9/8", "12/8",
];

pub fn fp10_identity(bytes: &[u8]) -> Option<bool> {
    match bytes {
        [0xf0, 0x7e, 0x10, 6, 2, 0x41, a, b, c, d, .., 0xf7] if bytes.len() == 15 => {
            Some([*a, *b, *c, *d] == [0x19, 0x03, 0, 0])
        }
        _ => None,
    }
}

pub fn tempo_bytes(bpm: u16) -> [u8; 2] {
    [(bpm >> 7) as u8, (bpm & 0x7f) as u8]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub running: bool,
    pub bpm: u16,
    pub tempo_unit: &'static str,
    pub beat: &'static str,
    pub volume: u8,
    pub accented: bool,
}

impl State {
    pub fn decode(playback: [u8; 9], settings: [u8; 5]) -> Option<Self> {
        let [notation, hi, lo, numerator, denominator, _, _, _, running] = playback;
        let [beat_index, _, volume, _, accented] = settings;
        let beat = *BEATS.get(usize::from(beat_index))?;
        let (n, d) = beat.split_once('/')?;
        let bpm = (u16::from(hi) << 7) | u16::from(lo);
        // The two reads may straddle a change at the panel. Discard mixed snapshots.
        if n.parse::<u8>().ok()? != numerator
            || d.parse::<u8>().ok()? != denominator
            || !(1..=999).contains(&bpm)
            || !(1..=10).contains(&volume)
        {
            return None;
        }
        let tempo_unit = match notation {
            3 => "half",
            4 => "dotted-quarter",
            5 => "quarter",
            7 => "eighth",
            _ => return None,
        };
        Some(Self {
            running: flag(running)?,
            bpm,
            tempo_unit,
            beat,
            volume,
            accented: flag(accented)?,
        })
    }
}

pub fn flag(value: u8) -> Option<bool> {
    match value {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_captured_packets() {
        assert_eq!(
            read([1, 0, 1, 8], 2),
            [0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x11, 1, 0, 1, 8, 0, 0, 0, 2, 0x74, 0xf7]
        );
        assert_eq!(tempo_bytes(172), [1, 0x2c]);
        assert_eq!(
            write(TEMPO, &tempo_bytes(172)),
            [0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 3, 9, 1, 0x2c, 0x46, 0xf7]
        );
        assert_eq!(checksum(&[1, 127]), 0);
    }

    #[test]
    fn rejects_malformed_or_unrelated_packets() {
        let frame = write(TOGGLE, &[0]);
        assert_eq!(decode(&frame), Some((TOGGLE, &[0][..])));
        for i in [1, 2, 6, 7, 8, 12, 13, 14] {
            let mut corrupt = frame.clone();
            corrupt[i] ^= 1;
            assert_eq!(decode(&corrupt), None, "byte {i}");
        }
        assert_eq!(decode(&write(TOGGLE, &[0x80])), None);
        assert_eq!(decode(&frame[..14]), None);
        assert_eq!(decode(&write(TOGGLE, &[])), None);
        assert_eq!(decode(&read(TOGGLE, 1)), None);
    }

    #[test]
    fn state_checks_meter_consistency_and_value_ranges() {
        let playback = [7, 3, 0x74, 3, 8, 0, 0, 0, 1];
        let settings = [8, 0, 5, 0, 0];
        let state = State::decode(playback, settings).unwrap();
        assert_eq!(
            (state.bpm, state.beat, state.tempo_unit),
            (500, "3/8", "eighth")
        );
        for (i, value) in [(0, 0), (1, 127), (3, 2), (4, 4), (8, 2)] {
            let mut malformed = playback;
            malformed[i] = value;
            assert!(State::decode(malformed, settings).is_none());
        }
        for (i, value) in [(0, 127), (2, 0), (2, 11), (4, 2)] {
            let mut malformed = settings;
            malformed[i] = value;
            assert!(State::decode(playback, malformed).is_none());
        }
    }
}
