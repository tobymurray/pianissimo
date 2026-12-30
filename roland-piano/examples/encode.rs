//! Construct and parse an FP-10 RQ1 without a MIDI backend.
use roland_piano::{
    Error,
    protocol::{Address, Codec, Message, Request, identity_request},
};

fn main() -> Result<(), Error> {
    let identity = identity_request(0x10)?;
    println!("Identity request: {identity:02x?}");

    let codec = Codec::new(0x10, &[0, 0, 0, 0x28])?;
    let request = Request::new(Address::new([1, 0, 1, 0x0f])?, 1)?;
    let mut buffer = [0; 32];
    let packet = codec.encode(Message::Request(request), &mut buffer)?;
    assert_eq!(codec.decode(packet)?, Message::Request(request));
    println!("Running-state request: {packet:02x?}");
    Ok(())
}
