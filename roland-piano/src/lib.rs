#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Encode and decode complete Roland MIDI SysEx packets in caller-owned buffers.
//! The [FP-10 profile](fp10) describes its USB MIDI control surface.
//!
//! ```
//! use roland_piano::{Error, fp10, protocol::{Codec, Message}};
//!
//! let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28])?;
//! let request = Message::Request(fp10::read_running().request());
//! let mut buffer = [0; 18];
//! let frame = codec.encode(request, &mut buffer)?;
//! assert_eq!(codec.decode(frame)?, request);
//! # Ok::<(), Error>(())
//! ```

pub mod fp10;
pub mod protocol;

use core::fmt;

/// Errors detected by the protocol or an instrument profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The byte slice is missing part of the message.
    Truncated,
    /// The bytes do not form one complete SysEx frame.
    Framing,
    /// An interior byte has its high bit set.
    NotSevenBit,
    /// A device ID differs from the configured target.
    WrongDevice,
    /// The SysEx message belongs to another manufacturer or message family.
    Unrelated,
    /// The Roland model identifier differs from the configured profile.
    WrongModel,
    /// A command is not RQ1 or DT1.
    UnsupportedCommand(u8),
    /// A field or frame has an invalid length for this command or profile.
    Length,
    /// The supplied output buffer is too small.
    BufferTooSmall,
    /// The decoded address or integer would overflow.
    Overflow,
    /// A requested parameter value is outside the supported range.
    OutOfRange,
    /// The checksum does not match the address and data.
    Checksum,
    /// The identity or setup identifier is not known to be from an FP-10.
    UnsupportedInstrument,
    /// The addressed function is unavailable on the FP-10.
    UnsupportedCapability,
    /// A known field contains an unrecognized or inconsistent value.
    UnexpectedValue,
    /// Readback differed from the requested value.
    ReadbackMismatch,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Error::*;
        f.write_str(match self {
            Truncated => "truncated SysEx message",
            Framing => "invalid SysEx framing",
            NotSevenBit => "expected seven-bit MIDI data",
            WrongDevice => "unexpected MIDI device ID",
            Unrelated => "unrelated SysEx message",
            WrongModel => "unexpected Roland SysEx model ID",
            UnsupportedCommand(command) => {
                return write!(f, "unsupported Roland command {command:02X}");
            }
            Length => "invalid field or frame length",
            BufferTooSmall => "output buffer is too small",
            Overflow => "value does not fit the field",
            OutOfRange => "parameter is outside the supported range",
            Checksum => "invalid Roland checksum",
            UnsupportedInstrument => "expected a recognized Roland FP-10",
            UnsupportedCapability => "this function is unavailable through the FP-10 profile",
            UnexpectedValue => "instrument returned an unexpected parameter value",
            ReadbackMismatch => "readback differs from the requested state",
        })
    }
}

impl core::error::Error for Error {}
