//! Roland Data Request (RQ1), Data Set (DT1) and universal MIDI identity.
//! Pass one complete frame at a time. Streaming MIDI framing and real-time
//! byte removal belong to the transport.

use crate::Error;

/// Roland's one-byte MIDI manufacturer identifier.
pub const ROLAND_ID: u8 = 0x41;

fn seven_bit(bytes: &[u8]) -> Result<(), Error> {
    if bytes.iter().any(|&byte| byte > 0x7f) {
        return Err(Error::NotSevenBit);
    }
    Ok(())
}

/// Decode a nonempty big-endian integer with seven bits per byte.
pub fn decode_u7(bytes: &[u8]) -> Result<u64, Error> {
    if bytes.is_empty() {
        return Err(Error::Length);
    }
    seven_bit(bytes)?;
    bytes.iter().try_fold(0u64, |value, &byte| {
        value
            .checked_mul(128)
            .and_then(|v| v.checked_add(u64::from(byte)))
            .ok_or(Error::Overflow)
    })
}

/// Encode a big-endian integer using the full width of a nonempty output slice.
pub fn encode_u7(mut value: u64, out: &mut [u8]) -> Result<(), Error> {
    if out.is_empty() {
        return Err(Error::Length);
    }
    if out.len() < 10 && value >> (out.len() * 7) != 0 {
        return Err(Error::Overflow);
    }
    for digit in out.iter_mut().rev() {
        *digit = (value & 0x7f) as u8;
        value >>= 7;
    }
    Ok(())
}

/// Roland checksum over the address and payload (or request size).
pub fn checksum(bytes: &[u8]) -> u8 {
    0u8.wrapping_sub(bytes.iter().copied().fold(0, u8::wrapping_add)) & 0x7f
}

/// A fixed-width Roland address in big-endian base 128.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Address<const N: usize>([u8; N]);

impl<const N: usize> Address<N> {
    /// Constructs an address from seven-bit wire digits.
    pub const fn new(bytes: [u8; N]) -> Result<Self, Error> {
        if N == 0 {
            return Err(Error::Length);
        }
        let mut i = 0;
        while i < N {
            if bytes[i] > 0x7f {
                return Err(Error::NotSevenBit);
            }
            i += 1;
        }
        Ok(Self(bytes))
    }

    /// Returns the wire digits.
    pub const fn bytes(self) -> [u8; N] {
        self.0
    }

    /// Adds an offset while retaining the address width.
    pub fn checked_add(self, mut offset: u64) -> Result<Self, Error> {
        let mut bytes = self.0;
        for digit in bytes.iter_mut().rev() {
            let sum = u64::from(*digit) + (offset & 0x7f);
            *digit = (sum & 0x7f) as u8;
            offset = (offset >> 7) + (sum >> 7);
        }
        if offset != 0 {
            return Err(Error::Overflow);
        }
        Ok(Self(bytes))
    }

    fn offset_from(self, base: Self) -> Option<usize> {
        let mut difference = self.0;
        let mut borrow = 0i16;
        for (digit, base_digit) in difference.iter_mut().zip(base.0).rev() {
            let delta = i16::from(*digit) - i16::from(base_digit) - borrow;
            *digit = (delta & 0x7f) as u8;
            borrow = i16::from(delta < 0);
        }
        if borrow != 0 {
            return None;
        }
        decode_u7(&difference).ok()?.try_into().ok()
    }
}

/// A decoded command with a borrowed DT1 payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Message<'a, const N: usize> {
    /// Request a nonempty range.
    Request(Request<N>),
    /// Data transfer, from a read, notification or write.
    Data(Data<'a, N>),
}

/// An RQ1 request and its expected response range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request<const N: usize> {
    address: Address<N>,
    size: u64,
}

impl<const N: usize> Request<N> {
    /// Constructs a request whose size and last address fit the wire width.
    pub fn new(address: Address<N>, size: u64) -> Result<Self, Error> {
        let end_offset = size.checked_sub(1).ok_or(Error::Length)?;
        address.checked_add(end_offset)?;
        encode_u7(size, &mut [0; N])?;
        Ok(Self { address, size })
    }

    /// Request's starting address.
    pub const fn address(self) -> Address<N> {
        self.address
    }

    /// Number of requested bytes.
    pub const fn size(self) -> u64 {
        self.size
    }

    /// Matches an exact DT1 address and payload size after codec validation.
    ///
    /// There is no transaction ID. An unsolicited DT1 with the same address
    /// and size or a delayed reply to a previous request is indistinguishable.
    pub fn matches(self, reply: Data<'_, N>) -> bool {
        self.address == reply.address && reply.bytes.len() as u64 == self.size
    }
}

/// A DT1 parameter range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Data<'a, const N: usize> {
    address: Address<N>,
    bytes: &'a [u8],
}

impl<'a, const N: usize> Data<'a, N> {
    /// Constructs a DT1 from a nonempty seven-bit data slice.
    pub fn new(address: Address<N>, bytes: &'a [u8]) -> Result<Self, Error> {
        let end_offset = bytes.len().checked_sub(1).ok_or(Error::Length)?;
        address.checked_add(end_offset as u64)?;
        seven_bit(bytes)?;
        Ok(Self { address, bytes })
    }

    /// DT1 starting address.
    pub const fn address(self) -> Address<N> {
        self.address
    }

    /// DT1 payload without the checksum.
    pub const fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// Returns a contiguous field when the entire field fits inside this DT1.
    pub fn field(self, address: Address<N>, size: usize) -> Option<&'a [u8]> {
        let offset = address.offset_from(self.address)?;
        self.bytes.get(offset..offset.checked_add(size)?)
    }
}

/// A Roland codec parameterized by its model header and address width.
#[derive(Clone, Copy, Debug)]
pub struct Codec<'a, const N: usize> {
    device_id: u8,
    model_id: &'a [u8],
}

impl<'a, const N: usize> Codec<'a, N> {
    /// Creates a codec for a known model identifier and SysEx device ID.
    pub fn new(device_id: u8, model_id: &'a [u8]) -> Result<Self, Error> {
        if N == 0 || model_id.is_empty() {
            return Err(Error::Length);
        }
        seven_bit(&[device_id])?;
        seven_bit(model_id)?;
        Ok(Self {
            device_id,
            model_id,
        })
    }

    /// Device ID used in Roland RQ1 and DT1 headers.
    pub const fn device_id(self) -> u8 {
        self.device_id
    }

    /// Encodes a frame into a caller-provided buffer and returns the used slice.
    pub fn encode<'b>(self, message: Message<'_, N>, out: &'b mut [u8]) -> Result<&'b [u8], Error> {
        let mut size_bytes = [0; N];
        let (command, address, payload) = match message {
            Message::Request(req) => {
                encode_u7(req.size, &mut size_bytes)?;
                (0x11, req.address, size_bytes.as_slice())
            }
            Message::Data(data) => (0x12, data.address, data.bytes),
        };
        let start = 4 + self.model_id.len();
        let end = start
            .checked_add(N)
            .and_then(|v| v.checked_add(payload.len()))
            .ok_or(Error::Overflow)?;
        let total = end.checked_add(2).ok_or(Error::Overflow)?;
        let out = out.get_mut(..total).ok_or(Error::BufferTooSmall)?;
        out[..3].copy_from_slice(&[0xf0, ROLAND_ID, self.device_id]);
        out[3..start - 1].copy_from_slice(self.model_id);
        out[start - 1] = command;
        out[start..start + N].copy_from_slice(&address.0);
        out[start + N..end].copy_from_slice(payload);
        out[end] = checksum(&out[start..end]);
        out[end + 1] = 0xf7;
        Ok(out)
    }

    /// Validates and decodes one complete RQ1 or DT1 frame.
    pub fn decode<'b>(self, frame: &'b [u8]) -> Result<Message<'b, N>, Error> {
        let body = sysex_body(frame)?;
        let [manufacturer, device_id, rest @ ..] = body else {
            return Err(Error::Truncated);
        };
        if *manufacturer != ROLAND_ID {
            return Err(Error::Unrelated);
        }
        if *device_id != self.device_id {
            return Err(Error::WrongDevice);
        }
        let (model, rest) = rest
            .split_at_checked(self.model_id.len())
            .ok_or(Error::Truncated)?;
        if model != self.model_id {
            return Err(Error::WrongModel);
        }
        let (&command, rest) = rest.split_first().ok_or(Error::Truncated)?;
        let (&sum, covered) = rest.split_last().ok_or(Error::Truncated)?;
        let (address, payload) = covered.split_at_checked(N).ok_or(Error::Truncated)?;
        let address = Address::new(address.try_into().map_err(|_| Error::Length)?)?;
        if checksum(covered) != sum {
            return Err(Error::Checksum);
        }
        match command {
            0x11 if payload.len() == N => Ok(Message::Request(Request::new(
                address,
                decode_u7(payload)?,
            )?)),
            0x11 => Err(Error::Length),
            0x12 => Ok(Message::Data(Data::new(address, payload)?)),
            other => Err(Error::UnsupportedCommand(other)),
        }
    }
}

fn sysex_body(frame: &[u8]) -> Result<&[u8], Error> {
    if frame.len() < 3 {
        return Err(Error::Truncated);
    }
    if frame[0] != 0xf0 || frame.last() != Some(&0xf7) {
        return Err(Error::Framing);
    }
    let body = &frame[1..frame.len() - 1];
    seven_bit(body)?;
    Ok(body)
}

/// Creates a Universal Identity Request. Use `0x7f` to broadcast.
pub fn identity_request(device_id: u8) -> Result<[u8; 6], Error> {
    seven_bit(&[device_id])?;
    Ok([0xf0, 0x7e, device_id, 0x06, 0x01, 0xf7])
}

/// An Identity Reply with a one-byte Roland manufacturer identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    /// Device ID carried by the reply.
    pub device_id: u8,
    /// MIDI family code, in wire order.
    pub family: [u8; 2],
    /// MIDI family member code, in wire order.
    pub member: [u8; 2],
    /// Revision bytes, in wire order.
    pub revision: [u8; 4],
}

impl Identity {
    /// Parses a Universal Identity Reply from Roland.
    pub fn decode(frame: &[u8]) -> Result<Self, Error> {
        let body = sysex_body(frame)?;
        if !matches!(body, [0x7e, _, 0x06, 0x02, ROLAND_ID, ..]) {
            return Err(if body.len() < 5 {
                Error::Truncated
            } else {
                Error::Unrelated
            });
        }
        let [_, device_id, _, _, _, f0, f1, m0, m1, r0, r1, r2, r3] = *body else {
            return Err(if body.len() < 13 {
                Error::Truncated
            } else {
                Error::Length
            });
        };
        Ok(Self {
            device_id,
            family: [f0, f1],
            member: [m0, m1],
            revision: [r0, r1, r2, r3],
        })
    }
}
