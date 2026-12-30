# roland-piano

Unofficial Rust library for Roland digital piano control over MIDI SysEx.
The initial profile is the **Roland FP-10 over USB MIDI**, tested on a
Raspberry Pi. This project is unaffiliated with Roland Corporation.

The core is stable Rust, `no_std`, allocation-free and dependency-free.
It borrows DT1 data from the input and writes outbound frames into your
buffers. The `midir` examples are development targets.

## Use from another crate

Until publication, add a path dependency. From Pianissimo's workspace root,
with this crate checked out as the `roland-piano` subdirectory:

```toml
[dependencies]
roland-piano = { path = "roland-piano" }
```

First send the Universal Identity Request, decode the reply with
`Identity::decode`, and send the RQ1 from `fp10::setup_query`. Pass the
identity and resulting DT1 frame to `Fp10::identify`. It checks both
identifiers before returning the FP-10 codec.

```rust
use roland_piano::{
    Error,
    fp10,
    protocol::{Codec, Message},
};

fn running_request(out: &mut [u8]) -> Result<&[u8], Error> {
    // For an identified instrument use piano.codec().
    let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28])?;
    codec.encode(Message::Request(fp10::read_running().request()), out)
}
```

Decode incoming DT1s with the same codec. A typed `Read::response` checks
the response's address and size. `fp10::Update::decode` extracts metronome
fields carried in an unsolicited DT1 or a multi-field response.

For writes, read and save the remote gate first. Enable it when necessary,
verify it with RQ1, then send the encoded write and read back the parameter.
Restore the original gate before releasing access. To start or stop, pass
fresh running status to `RunningAction::plan`, send the optional toggle,
then pass a second read to `RunningChange::verify`.

Keep one outstanding request per instrument and serialize complete
read/write/read transactions with other controllers. Roland DT1 has no
transaction identifier or write acknowledgement. Transports supply timeouts,
message boundaries and retry policy. Read current state before retrying a
toggle after a transport failure.

## Examples

The protocol example runs without a MIDI device. The hardware example uses
`midir` and requires the system MIDI backend. On Debian-based Linux, install
`libasound2-dev` and `pkg-config` to build examples and tests.

```sh
cargo run --target x86_64-unknown-linux-gnu --example encode
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- discover
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- status
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- tempo 96
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- meter 6/8
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- volume 5
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- accent on
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- sound 1
cargo run --target x86_64-unknown-linux-gnu --example fp10 -- listen 20
```

Pass the host's target triple if it differs. The surrounding Pianissimo repo
defaults to a Raspberry Pi cross target. Set `ROLAND_MIDI_PORT` to narrow the
port name match if the host offers multiple Roland MIDI inputs or outputs.
Set `ROLAND_MIDI_TRACE=1` to print raw MIDI packets. The listener verifies
and temporarily enables dashboard notifications, then restores the original
flags on normal completion or handled errors.

On the Piano Pi, use the same lock as Pianissimo around the **entire**
diagnostic process, including restoration. Run the `exercise` command while
the instrument is idle. It temporarily changes metronome settings, verifies
them, then restores and verifies the baseline.

```sh
flock -x /tmp/roland-fp10-midi.lock env ROLAND_MIDI_TRACE=1 ./fp10 exercise
flock -x /tmp/roland-fp10-midi.lock ./fp10 status
```

See the [protocol notes](docs/protocol.md) for the capability matrix,
hardware procedure, fixtures and prior-art review.

## Verification commands

```sh
cargo fmt --all --check
cargo clippy --locked --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
cargo test --locked --target x86_64-unknown-linux-gnu
cargo check --locked --lib --target thumbv8m.main-none-eabihf
cargo check --locked --lib --target wasm32-unknown-unknown
```

The library requires Rust 1.85 or later. It is available under the MIT license.
