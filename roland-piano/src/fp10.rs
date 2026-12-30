//! Roland FP-10 USB MIDI profile.
//!
//! Identify the piano with an [Identity] reply and the setup identifier before
//! sending writes. The remote write gate and dashboard notifications are
//! independent global settings. Snapshot them and restore them after use.

use crate::Error;
use crate::protocol::{Address, Codec, Data, Identity, Message, Request, decode_u7, encode_u7};

type Addr = Address<4>;

/// Default SysEx address of an FP-10.
pub const DEFAULT_DEVICE_ID: u8 = 0x10;
const MODEL: &[u8] = &[0, 0, 0, 0x28];
const SETUP: Addr = addr(0, 0);
const PLAYBACK: Addr = addr(1, 7);
const TEMPO: Addr = addr(1, 8);
const NUMERATOR: Addr = addr(1, 0x0a);
const RUNNING: Addr = addr(1, 0x0f);
const SETTINGS: Addr = addr(2, 0x1f);
const VOLUME: Addr = addr(2, 0x21);
const SOUND: Addr = addr(2, 0x22);
const ACCENT: Addr = addr(2, 0x23);
const DASHBOARD: Addr = addr(3, 0);
const REMOTE: Addr = addr(3, 6);
const WRITE_TEMPO: Addr = addr(3, 9);
const TOGGLE: Addr = addr(5, 9);

const fn addr(bank: u8, offset: u8) -> Addr {
    match Addr::new([1, 0, bank, offset]) {
        Ok(address) => address,
        Err(_) => panic!("invalid profile address"),
    }
}

/// Candidate setup query using the device ID from a compatible MIDI identity.
///
/// Several Roland models share the family and member code. Pass the query's
/// result to [Fp10::identify] before using any model-specific commands.
pub fn setup_query(identity: Identity) -> Result<(Codec<'static, 4>, Request<4>), Error> {
    if identity.family != [0x19, 0x03] || identity.member != [0, 0] {
        return Err(Error::UnsupportedInstrument);
    }
    Ok((
        Codec::new(identity.device_id, MODEL)?,
        Request::new(SETUP, 32)?,
    ))
}

/// The address map of an identified Roland FP-10.
#[derive(Clone, Copy, Debug)]
pub struct Fp10 {
    codec: Codec<'static, 4>,
}

impl Fp10 {
    /// Confirms an FP-10 using the Universal Identity and validated setup DT1.
    pub fn identify(identity: Identity, setup_reply: &[u8]) -> Result<Self, Error> {
        let (codec, request) = setup_query(identity)?;
        let Message::Data(data) = codec.decode(setup_reply)? else {
            return Err(Error::UnsupportedInstrument);
        };
        if !request.matches(data) {
            return Err(Error::UnsupportedInstrument);
        }
        let Some(padding) = data.bytes().strip_prefix(b"CP043_0001_GL") else {
            return Err(Error::UnsupportedInstrument);
        };
        if padding.iter().any(|&byte| byte != 0 && byte != b' ') {
            return Err(Error::UnsupportedInstrument);
        }
        Ok(Self { codec })
    }

    /// Returns the codec bound to the discovered device ID.
    pub const fn codec(self) -> Codec<'static, 4> {
        self.codec
    }
}

/// Metronome tempo using the piano's current note unit.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Tempo(u16);

impl Tempo {
    /// Smallest supported tempo.
    pub const MIN: u16 = 10;
    /// Largest supported tempo.
    pub const MAX: u16 = 500;

    /// Validates the tempo for use in a write.
    pub fn new(bpm: u16) -> Result<Self, Error> {
        if !(Self::MIN..=Self::MAX).contains(&bpm) {
            return Err(Error::OutOfRange);
        }
        Ok(Self(bpm))
    }

    /// Beats per minute.
    pub const fn bpm(self) -> u16 {
        self.0
    }
}

/// Metronome volume level.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Volume(u8);

impl Volume {
    /// Validates a metronome volume in the range 1–10.
    pub fn new(level: u8) -> Result<Self, Error> {
        if !(1..=10).contains(&level) {
            return Err(Error::OutOfRange);
        }
        Ok(Self(level))
    }

    /// Piano-native volume level.
    pub const fn level(self) -> u8 {
        self.0
    }
}

/// A hardware-tested metronome sound selector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sound(u8);

impl Sound {
    /// Selects a sound by index. Indices 0 and 1 were verified by register readback.
    pub fn new(index: u8) -> Result<Self, Error> {
        if index > 1 {
            return Err(Error::UnsupportedCapability);
        }
        Ok(Self(index))
    }

    /// Piano-native sound index.
    pub const fn index(self) -> u8 {
        self.0
    }
}

/// A meter selectable through the FP-10 address map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Meter(u8);

const METERS: [(u8, u8); 13] = [
    (2, 2),
    (3, 2),
    (2, 4),
    (3, 4),
    (4, 4),
    (5, 4),
    (6, 4),
    (7, 4),
    (3, 8),
    (6, 8),
    (8, 8),
    (9, 8),
    (12, 8),
];

impl Meter {
    /// Validates a numerator and denominator against the FP-10's SysEx table.
    pub fn new(numerator: u8, denominator: u8) -> Result<Self, Error> {
        METERS
            .iter()
            .position(|&pair| pair == (numerator, denominator))
            .map(|index| Self(index as u8))
            .ok_or(Error::OutOfRange)
    }

    /// The numerator and denominator.
    pub fn signature(self) -> (u8, u8) {
        METERS[usize::from(self.0)]
    }
}

/// The note unit to which the piano's current BPM applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum NoteUnit {
    /// Half note.
    Half,
    /// Dotted quarter note.
    DottedQuarter,
    /// Quarter note.
    Quarter,
    /// Eighth note.
    Eighth,
}

impl NoteUnit {
    fn decode(value: u8) -> Result<Self, Error> {
        match value {
            3 => Ok(Self::Half),
            4 => Ok(Self::DottedQuarter),
            5 => Ok(Self::Quarter),
            7 => Ok(Self::Eighth),
            _ => Err(Error::UnexpectedValue),
        }
    }
}

/// Metronome state read in one DT1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Playback {
    /// Whether the metronome is sounding.
    pub running: bool,
    /// The current piano-native BPM, including firmware conversions on meter change.
    pub bpm: u16,
    /// The unit of the reported BPM.
    pub unit: NoteUnit,
    /// The current metronome meter.
    pub meter: Meter,
}

/// Metronome settings read in one DT1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    /// Configured meter index, decoded to a meter.
    pub meter: Meter,
    /// Metronome volume.
    pub volume: Volume,
    /// Whether the first beat is accented.
    pub accent: bool,
}

/// A typed RQ1 and its DT1 field decoder.
#[derive(Clone, Copy, Debug)]
pub struct Read<T> {
    request: Request<4>,
    decode: fn(&[u8]) -> Result<T, Error>,
}

impl<T> Read<T> {
    /// The underlying request to serialize with the instrument codec.
    pub const fn request(&self) -> Request<4> {
        self.request
    }

    /// Decodes an exact response, returning `None` for an unrelated DT1.
    ///
    /// Use one outstanding RQ1 per connection. DT1 carries no request token.
    pub fn response(&self, data: Data<'_, 4>) -> Result<Option<T>, Error> {
        if self.request.matches(data) {
            (self.decode)(data.bytes()).map(Some)
        } else {
            Ok(None)
        }
    }
}

fn read<T>(address: Addr, size: u64, decode: fn(&[u8]) -> Result<T, Error>) -> Read<T> {
    Read {
        request: Request::new(address, size).expect("valid profile range"),
        decode,
    }
}

fn flag(bytes: &[u8]) -> Result<bool, Error> {
    match bytes {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(Error::UnexpectedValue),
    }
}

fn bpm(bytes: &[u8]) -> Result<u16, Error> {
    match decode_u7(bytes)? {
        value @ 1..=999 => Ok(value as u16),
        _ => Err(Error::UnexpectedValue),
    }
}

fn playback(bytes: &[u8]) -> Result<Playback, Error> {
    let [unit, high, low, numerator, denominator, _, _, _, running] = bytes else {
        return Err(Error::Length);
    };
    Ok(Playback {
        unit: NoteUnit::decode(*unit)?,
        bpm: bpm(&[*high, *low])?,
        meter: Meter::new(*numerator, *denominator).map_err(|_| Error::UnexpectedValue)?,
        running: flag(&[*running])?,
    })
}

fn settings(bytes: &[u8]) -> Result<Settings, Error> {
    let [meter, _, volume, _, accent] = bytes else {
        return Err(Error::Length);
    };
    if usize::from(*meter) >= METERS.len() {
        return Err(Error::UnexpectedValue);
    }
    Ok(Settings {
        meter: Meter(*meter),
        volume: Volume::new(*volume).map_err(|_| Error::UnexpectedValue)?,
        accent: flag(&[*accent])?,
    })
}

/// The dashboard mode bytes. Preserve the exact previous mode when leaving.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Dashboard([u8; 2]);

impl Dashboard {
    /// Dashboard mode observed to request push notifications.
    pub const NOTIFICATIONS: Self = Self([0, 1]);

    /// The two raw bytes reported by the instrument.
    pub const fn bytes(self) -> [u8; 2] {
        self.0
    }
}

/// A model-specific DT1 command. Sending it does not acknowledge a write.
#[derive(Clone, Copy, Debug)]
pub struct Write {
    address: Addr,
    bytes: [u8; 2],
    size: usize,
}

impl Write {
    const fn one(address: Addr, value: u8) -> Self {
        Self {
            address,
            bytes: [value, 0],
            size: 1,
        }
    }

    const fn two(address: Addr, bytes: [u8; 2]) -> Self {
        Self {
            address,
            bytes,
            size: 2,
        }
    }

    /// Borrows this write's typed payload as a DT1 message.
    pub fn message(&self) -> Message<'_, 4> {
        Message::Data(
            Data::new(self.address, &self.bytes[..self.size]).expect("valid profile write"),
        )
    }
}

/// Read the instrument's global remote write gate.
pub fn read_remote() -> Read<bool> {
    read(REMOTE, 1, flag)
}

/// Open or close the global remote write gate. Verify using [read_remote].
pub const fn set_remote(enabled: bool) -> Write {
    Write::one(REMOTE, enabled as u8)
}

/// Read the current dashboard mode.
pub fn read_dashboard() -> Read<Dashboard> {
    read(DASHBOARD, 2, |bytes| {
        Ok(Dashboard(bytes.try_into().map_err(|_| Error::Length)?))
    })
}

/// Set the global dashboard mode. Verify using [read_dashboard].
pub const fn set_dashboard(mode: Dashboard) -> Write {
    Write::two(DASHBOARD, mode.0)
}

/// Query current tempo, note unit, meter and running state in one packet.
pub fn read_playback() -> Read<Playback> {
    read(PLAYBACK, 9, playback)
}

/// Query meter, volume and accent setting in one packet.
pub fn read_settings() -> Read<Settings> {
    read(SETTINGS, 5, settings)
}

/// Query just the running flag for a toggle decision or verification.
pub fn read_running() -> Read<bool> {
    read(RUNNING, 1, flag)
}

/// Set native metronome BPM. Verify the new value by reading [read_playback].
pub fn set_tempo(tempo: Tempo) -> Write {
    let mut bytes = [0; 2];
    encode_u7(u64::from(tempo.0), &mut bytes).expect("tempo fits two digits");
    Write::two(WRITE_TEMPO, bytes)
}

/// Set the metronome meter. The piano can convert its BPM to a different note
/// unit as a side effect. Read back playback and settings after setting it.
pub const fn set_meter(meter: Meter) -> Write {
    Write::one(SETTINGS, meter.0)
}

/// Set metronome volume. Verify using [read_settings].
pub const fn set_volume(volume: Volume) -> Write {
    Write::one(VOLUME, volume.0)
}

/// Read the metronome sound selector.
pub fn read_sound() -> Read<Sound> {
    read(SOUND, 1, |bytes| Sound::new(bytes[0]))
}

/// Set the metronome sound selector. Verify using [read_sound].
pub const fn set_sound(sound: Sound) -> Write {
    Write::one(SOUND, sound.0)
}

/// Set downbeat accent. Verify using [read_settings].
pub const fn set_accent(accented: bool) -> Write {
    Write::one(ACCENT, accented as u8)
}

/// Low-level physical toggle. For start or stop, use [RunningAction].
pub const fn toggle() -> Write {
    Write::one(TOGGLE, 0)
}

/// A desired change to the metronome running state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunningAction {
    /// Ensure the metronome is on.
    Start,
    /// Ensure the metronome is off.
    Stop,
    /// Invert the current state.
    Toggle,
}

impl RunningAction {
    /// Plans an operation using a fresh [read_running] response.
    pub const fn plan(self, observed: bool) -> RunningChange {
        let target = match self {
            Self::Start => true,
            Self::Stop => false,
            Self::Toggle => !observed,
        };
        RunningChange {
            target,
            needs_toggle: target != observed,
        }
    }
}

/// A running-state change awaiting verification via a fresh read.
#[derive(Clone, Copy, Debug)]
pub struct RunningChange {
    target: bool,
    needs_toggle: bool,
}

impl RunningChange {
    /// The toggle to send, if the initial readback requires a change.
    pub const fn command(self) -> Option<Write> {
        if self.needs_toggle {
            Some(toggle())
        } else {
            None
        }
    }

    /// Reports success only if readback equals the requested running state.
    pub const fn verify(self, readback: bool) -> Result<(), Error> {
        if readback == self.target {
            Ok(())
        } else {
            Err(Error::ReadbackMismatch)
        }
    }
}

/// Metronome fields present within a DT1, including unsolicited notifications.
///
/// Merge individual fields into state or re-read the snapshots. A single DT1
/// can contain several fields. An all-empty update has no recognized fields.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Update {
    /// Native BPM when both tempo bytes are present.
    pub bpm: Option<u16>,
    /// Tempo note unit.
    pub unit: Option<NoteUnit>,
    /// Meter when both numerator and denominator are present, or the index is present.
    pub meter: Option<Meter>,
    /// Whether the metronome is running.
    pub running: Option<bool>,
    /// Metronome volume.
    pub volume: Option<Volume>,
    /// Metronome sound selector when the index is recognized.
    pub sound: Option<Sound>,
    /// Whether downbeat accent is enabled.
    pub accent: Option<bool>,
}

impl Update {
    /// Extracts known metronome fields from a validated FP-10 DT1.
    pub fn decode(data: Data<'_, 4>) -> Result<Self, Error> {
        let meter = match (data.field(NUMERATOR, 2), data.field(SETTINGS, 1)) {
            (Some(pair), _) => {
                Some(Meter::new(pair[0], pair[1]).map_err(|_| Error::UnexpectedValue)?)
            }
            (None, Some(index)) if usize::from(index[0]) < METERS.len() => Some(Meter(index[0])),
            (None, Some(_)) => return Err(Error::UnexpectedValue),
            (None, None) => None,
        };
        Ok(Self {
            bpm: data.field(TEMPO, 2).map(bpm).transpose()?,
            unit: data
                .field(PLAYBACK, 1)
                .map(|v| NoteUnit::decode(v[0]))
                .transpose()?,
            meter,
            running: data.field(RUNNING, 1).map(flag).transpose()?,
            volume: data
                .field(VOLUME, 1)
                .map(|v| Volume::new(v[0]).map_err(|_| Error::UnexpectedValue))
                .transpose()?,
            sound: data.field(SOUND, 1).and_then(|v| Sound::new(v[0]).ok()),
            accent: data.field(ACCENT, 1).map(flag).transpose()?,
        })
    }
}
