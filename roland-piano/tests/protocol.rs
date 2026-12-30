use roland_piano::{
    Error,
    protocol::{Address, Codec, Data, Identity, Message, Request, checksum, decode_u7, encode_u7},
};

#[test]
fn known_request_and_data_and_short_buffer() {
    let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28]).unwrap();
    let request = Request::new(Address::new([1, 0, 1, 8]).unwrap(), 2).unwrap();
    let message = Message::Request(request);
    let wire = [
        0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x11, 1, 0, 1, 8, 0, 0, 0, 2, 0x74, 0xf7,
    ];
    assert_eq!(codec.decode(&wire), Ok(message));
    assert_eq!(codec.encode(message, &mut [0; 32]), Ok(wire.as_slice()));
    let mut short = [0xa5; 17];
    assert_eq!(
        codec.encode(message, &mut short),
        Err(Error::BufferTooSmall)
    );
    assert_eq!(short, [0xa5; 17]);
    assert_eq!(checksum(&[1, 127]), 0);
    assert_eq!(checksum(&[127, 127, 127, 127]), 4);
}

#[test]
fn different_model_and_address_widths() {
    let codec = Codec::new(0x17, &[0, 0x35]).unwrap();
    let address = Address::new([0x20, 0x7f, 0x7f]).unwrap();
    let data = Data::new(address, &[23, 42, 12]).unwrap();
    assert_eq!(
        data.field(Address::new([0x21, 0, 0]).unwrap(), 2),
        Some([42, 12].as_slice())
    );
    assert_eq!(data.field(address, usize::MAX), None);
    assert_eq!(
        data.field(Address::new([0x20, 0x7f, 0x7e]).unwrap(), 1),
        None
    );
    let mut buffer = [0; 32];
    let frame = codec.encode(Message::Data(data), &mut buffer).unwrap();
    assert_eq!(codec.decode(frame), Ok(Message::Data(data)));
    assert_eq!(
        Codec::<3>::new(0x17, &[0, 0x36]).unwrap().decode(frame),
        Err(Error::WrongModel)
    );
    assert_eq!(
        Codec::<3>::new(0x18, &[0, 0x35]).unwrap().decode(frame),
        Err(Error::WrongDevice)
    );
}

#[test]
fn seven_bit_integers_and_wrap_boundaries() {
    for (value, bytes) in [
        (0, [0, 0]),
        (127, [0, 127]),
        (128, [1, 0]),
        (16383, [127, 127]),
    ] {
        let mut out = [0; 2];
        encode_u7(value, &mut out).unwrap();
        assert_eq!(out, bytes);
        assert_eq!(decode_u7(&out), Ok(value));
    }
    let mut limit = [0; 10];
    encode_u7(u64::MAX, &mut limit).unwrap();
    assert_eq!(decode_u7(&limit), Ok(u64::MAX));
    assert_eq!(decode_u7(&[127; 10]), Err(Error::Overflow));
    assert_eq!(encode_u7(16384, &mut [0; 2]), Err(Error::Overflow));
    assert_eq!(decode_u7(&[0x80]), Err(Error::NotSevenBit));
    assert_eq!(encode_u7(0, &mut []), Err(Error::Length));
    assert_eq!(decode_u7(&[]), Err(Error::Length));
    assert_eq!(Address::new([0x80]), Err(Error::NotSevenBit));
    assert_eq!(Address::new([]), Err(Error::Length));
    let end = Address::new([127, 127]).unwrap();
    assert_eq!(end.checked_add(1), Err(Error::Overflow));
    assert_eq!(Request::new(end, 0), Err(Error::Length));
    assert_eq!(Request::new(end, 2), Err(Error::Overflow));
    assert_eq!(Data::new(end, &[0, 1]), Err(Error::Overflow));
    assert_eq!(Data::new(end, &[]), Err(Error::Length));
}

#[test]
fn malformed_and_unexpected_frames() {
    let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28]).unwrap();
    let original = [
        0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 3, 9, 1, 0x2c, 0x46, 0xf7,
    ];
    assert!(codec.decode(&original).is_ok());
    for len in 0..original.len() {
        assert!(codec.decode(&original[..len]).is_err(), "length {len}");
    }
    for (index, byte, expected) in [
        (0, 0xf1, Error::Framing),
        (1, 0x42, Error::Unrelated),
        (7, 0x13, Error::UnsupportedCommand(0x13)),
        (12, 0x81, Error::NotSevenBit),
        (14, 0x45, Error::Checksum),
        (15, 0, Error::Framing),
        (7, 0x11, Error::Length),
    ] {
        let mut corrupted = original;
        corrupted[index] = byte;
        assert_eq!(codec.decode(&corrupted), Err(expected));
    }
}

#[test]
fn parser_handles_arbitrary_midi_and_mutated_frames() {
    let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28]).unwrap();
    let valid = [
        0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 3, 9, 1, 0x2c, 0x46, 0xf7,
    ];
    let mut state = 0x8bf2_6817_u32;
    let mut frame = [0; 256];
    for len in 0..=frame.len() {
        for _ in 0..128 {
            for byte in &mut frame[..len] {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                *byte = (state >> 24) as u8;
            }
            let _ = codec.decode(&frame[..len]);
            let _ = Identity::decode(&frame[..len]);
            if len > 1 {
                frame[0] = 0xf0;
                frame[len - 1] = 0xf7;
                for byte in &mut frame[1..len - 1] {
                    *byte &= 0x7f;
                }
                let _ = codec.decode(&frame[..len]);
                let _ = Identity::decode(&frame[..len]);
            }
        }
    }
    for index in 0..valid.len() {
        for value in 0..=255 {
            let mut mutated = valid;
            mutated[index] = value;
            if let Ok(message) = codec.decode(&mutated) {
                let mut wire = [0; 32];
                assert_eq!(codec.encode(message, &mut wire), Ok(mutated.as_slice()));
            }
        }
    }
}
