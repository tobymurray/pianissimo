//! Standalone ALSA probe. Opens additional subscriptions without stopping the daemon.
use piano_sysex::fp10::DEFAULT_DEVICE_ID;
use piano_sysex::protocol::{identity_request, Address, Codec, Data, Message, Request};

use midir::{Ignore, MidiInput, MidiOutput};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let codec = Codec::<4>::new(DEFAULT_DEVICE_ID, &[0, 0, 0, 0x28])?;
    let mut input = MidiInput::new("fp10-probe-in")?;
    input.ignore(Ignore::None);
    let output = MidiOutput::new("fp10-probe-out")?;
    let needle = std::env::var("PIANISSIMO_PORT_MATCH").unwrap_or_else(|_| "Roland".into());
    let input_port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|n| n.contains(&needle)))
        .ok_or("piano input not found")?;
    let output_port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).is_ok_and(|n| n.contains(&needle)))
        .ok_or("piano output not found")?;
    let (tx, rx) = mpsc::channel();
    let _input = input.connect(
        &input_port,
        "fp10-probe",
        move |_, msg, _| {
            if msg.starts_with(&[0xf0]) {
                let _ = tx.send(msg.to_vec());
            }
        },
        (),
    )?;
    let mut output = output.connect(&output_port, "fp10-probe")?;
    for arg in std::env::args().skip(1) {
        let parts: Vec<_> = arg.split(':').collect();
        let hex = |s: &str| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            if !s.is_ascii() || !s.len().is_multiple_of(2) {
                return Err("expected an even number of hex digits".into());
            }
            (0..s.len())
                .step_by(2)
                .map(|i| Ok(u8::from_str_radix(&s[i..i + 2], 16)?))
                .collect()
        };
        let wait = match parts.as_slice() {
            ["listen", seconds] => Duration::from_secs(seconds.parse()?),
            _ => {
                let frame =
                    match parts.as_slice() {
                        ["id"] => identity_request(DEFAULT_DEVICE_ID)?.to_vec(),
                        ["raw", bytes] => hex(bytes)?,
                        [kind @ ("r" | "w"), addr, data] => {
                            let address = Address::new(
                                hex(addr)?
                                    .try_into()
                                    .map_err(|_| "expected four address bytes")?,
                            )?;
                            let data = hex(data)?;
                            let message = if *kind == "r" {
                                let [size] = data.as_slice() else {
                                    return Err("expected one size byte".into());
                                };
                                Message::Request(Request::new(address, u64::from(*size))?)
                            } else {
                                Message::Data(Data::new(address, &data)?)
                            };
                            let mut frame = vec![0; 14 + data.len().max(4)];
                            let len = codec.encode(message, &mut frame)?.len();
                            frame.truncate(len);
                            frame
                        }
                        _ => return Err(
                            "use id, r:ADDRESS:SIZE, w:ADDRESS:DATA, raw:BYTES or listen:SECONDS"
                                .into(),
                        ),
                    };
                if frame.len() < 3
                    || frame[0] != 0xf0
                    || *frame.last().unwrap() != 0xf7
                    || frame[1..frame.len() - 1].iter().any(|b| *b >= 0x80)
                {
                    return Err("expected one valid SysEx frame".into());
                }
                println!("> {frame:02x?}");
                output.send(&frame)?;
                Duration::from_millis(200)
            }
        };
        let until = Instant::now() + wait;
        while let Ok(frame) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if let Ok(Message::Data(data)) = codec.decode(&frame) {
                println!(
                    "< {frame:02x?} DT1 {:02x?} = {:02x?}",
                    data.address().bytes(),
                    data.bytes()
                );
            } else {
                println!("< {frame:02x?}");
            }
        }
    }
    Ok(())
}
