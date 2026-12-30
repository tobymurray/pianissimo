# FP-10 USB MIDI protocol

## Wire format and identity

RQ1 (`11`) requests an address and size. DT1 (`12`) transfers address
and data. With the tested piano, the header is `F0 41 10 00 00 00 28`.
The command byte follows the four model ID bytes. The address is four
big-endian base-128 digits. The RQ1 size uses the same width. The checksum
makes the low seven bits of the sum of the address, size or data, and
checksum equal to zero. `F7` terminates the packet. The shared codec accepts
an explicit model identifier and address width.

The Universal Identity Request `F0 7E 10 06 01 F7` returned Roland family
`19 03`, member `00 00` and revision bytes `30 01 00 00`. Roland's official
implementation lists the same family and member for several instruments.
The private setup RQ1 at `01 00 00 00` returned `CP043_0001_GL` padded
with ASCII spaces to 32 bytes. The profile requires that setup identifier.
The address-map version read at `01 00 08 00` returned `01`.

The codec expects a full message from the transport. Non-SysEx MIDI, interleaved
real-time bytes, transport framing and multi-packet assembly belong to the
caller. For the typed FP-10 reads, one DT1 must match the exact requested address
and length. A same-range delayed response or notification is indistinguishable
from the current reply. Serialize transactions and resnapshot after reconnecting.

## Metronome addresses

| Address | Direction | Interpretation |
| --- | --- | --- |
| `01 00 01 07` | Read, 9 bytes | Note unit, two base-128 BPM digits, meter numerator and denominator, three sequencer fields, running flag |
| `01 00 01 08` | Read/update, 2 bytes | Piano-native BPM |
| `01 00 01 0F` | Read/update, 1 byte | Running flag, `00` or `01` |
| `01 00 02 1F` | Read, 5 bytes | Meter index, pattern, volume, sound index, accent flag |
| `01 00 02 1F` | Write, 1 byte | Meter index |
| `01 00 02 21` | Read/write, 1 byte | Volume, decimal 1–10 |
| `01 00 02 22` | Read/write, 1 byte | Sound selector. Indices 0 and 1 verified by readback |
| `01 00 02 23` | Read/write, 1 byte | Downbeat accent, `00` or `01` |
| `01 00 03 00` | Read/write, 2 bytes | Dashboard mode. `00 01` enables push notifications |
| `01 00 03 06` | Read/write, 1 byte | Global remote write gate, `00` or `01` |
| `01 00 03 09` | Write, 2 bytes | Native BPM, base 128 |
| `01 00 05 09` | Write, 1 byte | Payload `00` toggles the running state |

Meter indices 0–12 map to 2/2, 3/2, 2/4, 3/4, 4/4, 5/4, 6/4, 7/4, 3/8,
6/8, 8/8, 9/8 and 12/8. The note unit received in the playback block is
`03` half, `04` dotted quarter, `05` quarter or `07` eighth. Changing
meter can rescale and round BPM. Restore meter first and then BPM. Read
the actual note unit and number after a meter change. The published FP-10
specifications list 0/4, whose direct SysEx meter index remains unknown.

## Capability matrix

| Capability | Evidence on the FP-10 | Crate support |
| --- | --- | --- |
| USB identification, address-map selection | Identity and setup string captured before and after reconnect | Identity and setup checks |
| Remote gate, dashboard handshake | Both flags changed, read back and restored | Typed reads and writes |
| Tempo | Changed and restored. 10 and 500 BPM verified in 4/4 | Playback read, validated write |
| Running state | Start, repeated start, stop and toggle verified with each readback | State read, toggle and start/stop planning and verification |
| Meter | 12/8 ↔ 4/4 and 3/4 ↔ 4/4 verified | Meter table, typed read and write |
| Metronome volume | 1 and 10 verified and original restored | Typed read and write |
| Downbeat accent | Both values verified and original restored | Typed read and write |
| Metronome sound | Indices 0 and 1 verified by register readback and original restored. Audible mapping and other indices unverified | Selectors 0 and 1. Other indices return `UnsupportedCapability` |
| Metronome notifications | Panel start/stop and 44 → 45 → 44 BPM observed. Software meter write emitted a compound update | Partial DT1 field decoding and snapshot reads |
| Metronome pattern, individual beat phase | Pattern register present in settings block. Encoding and beat-phase notifications unverified | Outside profile |
| Tone selection | RQ1 `01 00 02 07` returned `00 00 00`. Official bank/program tone table is for standard MIDI. Private tone encoding/write effects unverified | Outside profile |
| Master volume | RQ1 `01 00 02 13` returned `24`. Scaling and write behavior unverified | Outside profile |
| Ambience and brilliance | RQ1 `01 00 02 1A` and `01 00 02 1C` returned `02` and `40`. Write behavior unverified | Outside profile |
| Key transpose and tuning | RQ1 `01 00 01 01` and `01 00 02 18` returned `40` and `02 00`. Write behavior and tuning scale unverified | Outside profile |
| Touch sensitivity | RQ1 `01 00 02 1D` returned `03`. Other values and write effects unverified | Outside profile |
| Dual and Twin Piano | Keyboard-mode RQ1 `01 00 02 00` returned `00`. Mode transitions and secondary controls unverified | Outside profile |
| Headphones | RQ1 `01 00 01 10` returned `01`. Physical insertion/removal transition unverified | Outside profile |
| Internal songs | Sequencer status RQ1 `01 00 01 03` returned `00`. Song selection and playback unverified | Outside profile |
| Other Roland models, Bluetooth MIDI | Untested by this crate | Outside supported configurations |

## Hardware procedure and findings

Testing used ALSA subscriptions on the Pi with Pianissimo running. The crate
diagnostic shared the Pi-side flock with the other development session and
Pianissimo's SysEx controls. Checks began with an idle recorder. Each
mutating exercise took a baseline, opened the write gate, verified changes
by RQ1, restored the state and verified the restored values. The final
exercise restored stopped, 12/8, 44 dotted-quarter BPM, volume 5, accent off
and sound 0. The dashboard and write gate read back as disabled.

Reads worked with both flags off. Pianissimo's independent experiment
observed that a tempo DT1 with a closed gate had no effect and opening the
gate alone permitted writes. Dashboard mode enabled push updates. With no requests in flight, the listener
received the panel start, tempo increase, tempo decrease and stop as four
individual DT1s and confirmed the same initial and final snapshot. A write
to meter could emit a five-byte DT1 starting at the playback block, whereas
panel changes can omit fields needed for a complete snapshot. Periodic
snapshots remain useful for complete state. Reconnection was observed after
the piano disappeared from ALSA and returned eight seconds later. The
diagnostic reopened its MIDI subscriptions, identified the model and read a
new baseline in a separate process.

The diagnostic waits 200 ms between outgoing messages as a firmware
pacing choice. Timeout and pacing are transport policy. The minimum safe
interval and maximum sustained request rate are unmeasured.

[USB fixtures](../tests/fixtures/fp10-usb.txt) contain representative complete
packets. To record more, build the example, run it under the shared lock
with `ROLAND_MIDI_TRACE=1`, and record the hexadecimal frames. `< queued`
marks data delivered before the next RQ1, including notifications that
followed a write. The integration tests validate fixture checksums,
decoded values and exact response correlation.

## Prior art and attribution

The Rust implementation is original. Protocol facts were compared across the
following references and tested on hardware where described above.

| Reference | Assessment |
| --- | --- |
| [Roland MIDI Implementation](https://static.roland.com/assets/media/pdf/LX_HP_KF-10_GP_DP_RP102_FP-10_MIDI_Imple_eng04_W.pdf) and [FP-10 specifications](https://www.roland.com/global/products/fp-10/specifications/) | Primary references for identity, base-128 conventions, documented metronome ranges and standard MIDI tones. The official implementation omits the private Piano Partner parameter map. |
| [Open Roland MIDI Protocol](https://github.com/open-roland/open-roland-midi-protocol) at `77a40d9` | Broad cross-model address hypotheses and both private command IDs. Its example for requesting 256 bytes encodes 128 bytes and has an incorrect checksum. For 256 bytes at `01 00 01 00`, the size is `00 00 02 00` and the checksum is `7C`. Its master-volume DT1 example has the correct checksum `38`. The FP-10 setup string was space padded. There is no license file in the reviewed snapshot. |
| [RolandPiano](https://github.com/evanraalte/RolandPiano) at `730860d` | MIT Python/mido library based on the FP-10. Useful register cross-check and request examples. Its response parser assumes an exact register start, does not check the command, and has an undefined attribute in its invalid-checksum branch. It couples requests to blocking sleeps and reports gaps in push updates. |
| [fp30remote](https://github.com/bluebrother/fp30remote) at `f2dc990` | GPL-3.0 Web MIDI/BLE FP-30 controller. Useful identity, dashboard gating and bulk-read examples. Its model-specific parser dispatches DT1 data without checking the received checksum. The FP-30 identity and meter table differ. No code was incorporated. |
| [BLEMidiMETROland](https://github.com/jcgfsantos/BLEMidiMETROland) at `83f61b8` | ESP32 BLE sketches with fixed command examples and metronome interpretation based in part on [Pianco](https://github.com/drahoslove/pianco). The implementation couples decoding to BLE offset and fixed packet layouts. There is no license file in the reviewed snapshot. |
| [integral](https://github.com/sigma/integral) at `907e46c` | MIT Rust controller for the INTEGRA-7. Its organized address, codec and service modules provide a useful design comparison. The three-byte private model identifier illustrates why model widths must vary. Its model-specific codec allocates DT1 data and targets a synthesizer address map. |
| [Pianissimo FP-10 notes](https://github.com/tobymurray/pianissimo/blob/master/docs/fp10-protocol.md) | Parallel USB hardware investigation and integration tests distinguished the gate from push mode, established the shared flock and observed physical reconnect behavior. |
