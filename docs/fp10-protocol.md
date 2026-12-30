# FP-10 metronome over USB MIDI

Pianissimo probes the Roland identity before using the metronome address map.
The tested FP-10 returned family/model bytes `19 03 00 00` in its Universal
Identity Reply (reported revision bytes `30 01 00 00`). The address-map
identifier at `01 00 00 00` began with `CP043_0001_GL` on this unit. The
FP-30 has a different identity and its meter table differs.

## Framing

Use `F0 41 10 00 00 00 28`, followed by `11` for RQ1 (read) or `12`
for DT1 (data). Both have a four-byte address. RQ1 takes a four-byte size,
and DT1 takes the data bytes. The checksum is the negated sum of address
and size/data modulo 128. Terminate the packet with `F7`. A deliberately
incorrect DT1 checksum left the tempo unchanged on the test piano.

| Purpose | Address | Data |
| --- | --- | --- |
| Playback snapshot (read, 9 bytes) | `01 00 01 07` | Note unit, BPM high and low (base 128), numerator, denominator, three unused bytes, running flag |
| Settings snapshot (read, 5 bytes) | `01 00 02 1F` | Meter index, unused byte, volume, unused byte, downbeat-accent flag |
| Toggle running (write) | `01 00 05 09` | `00` to toggle. Read running state before writing and verify afterward. |
| Set tempo (write) | `01 00 03 09` | Two base-128 digits. For example, 172 BPM is `01 2C`. |
| Set meter (write) | `01 00 02 1F` | One index from the ordered list below |
| Set volume (write) | `01 00 02 21` | One byte, 1–10 |
| Remote write gate (read/write) | `01 00 03 06` | `01` enables writes and `00` disables them |

Indices 0 through 12 correspond to 2/2, 3/2, 2/4, 3/4, 4/4, 5/4, 6/4,
7/4, 3/8, 6/8, 8/8, 9/8, and 12/8. The meter index and the playback
numerator/denominator were checked against each other. The piano converts BPM
when a meter change selects a different tempo unit. For example, quarter
notes in 4/4 become eighth notes in 3/8 or dotted quarters in 6/8. A command
reports the resulting piano-native BPM and unit. The displayed number can
round or clamp during a meter conversion.

The tested piano answered reads without opening the write gate. A valid tempo
write with the gate closed left the tempo unchanged. Opening the gate was
sufficient for writes, without the dashboard handshake. The first command that
needs a write opens the gate and leaves it enabled on the piano. Repeatedly
closing and reopening the gate made successive writes unreliable on this unit.
Closing it can also re-convert the tempo and lose precision in compound meter.
The daemon checks the gate when a write is needed and reopens it after a reset.
USB SysEx sends are paced at 200 ms, the spacing used in the passing hardware test.

The dashboard flag at `01 00 03 00` accepts `00 01` to enable
notifications. During the panel test the piano emitted individual DT1s
for running, tempo, accent, and volume. A fresh read was needed to recover
the full meter after a physical beat selection. A software meter write can
emit a compound DT1 containing the new notation, tempo, and meter. Pianissimo
reads both blocks roughly twice a second to detect changes without a complete
notification, and leaves the dashboard flag alone. Both blocks must agree on
the meter. Observation timestamps are the times of successful reads and can
lag physical changes, so take metadata also gives the start of the read before. Changes that occur and reverse between reads may be
missed. The daemon does not record a metronome beat phase.

Roland's MIDI implementation chart for the FP-10 lists System Real Time clock
and start/stop commands as neither transmitted nor received, and the panel test
showed no message per beat while the metronome ran. Beat times are therefore
not observable over USB MIDI, and take metadata reports them as unavailable.

## USB diagnostics

Cross-compile the standalone probe with `./build.sh --bin fp10-probe` and
copy it to the Pi. Keep the recorder running and use additional ALSA
subscriptions, for example:

```sh
flock -x /tmp/roland-fp10-midi.lock ./fp10-probe id r:01000107:09 r:0100021f:05 r:01000306:01
flock -x /tmp/roland-fp10-midi.lock ./fp10-probe listen:10
```

The probe prints raw frames and checksum-validated DT1 data. It accepts
`w:ADDRESS:DATA` and `raw:BYTES` for experiments. Before sending writes,
confirm the recorder is idle and snapshot running, meter, accent, tempo,
volume, and both handshake flags. Restore the meter before the tempo since
a meter write can change the tempo unit and number. Hold the lock through
restoration so the daemon pauses its SysEx polling while still recording.

The two upstream references were starting points. The address map and behavior
above were checked over USB MIDI on the connected FP-10.
[fp30remote](https://github.com/bluebrother/fp30remote)
[BLEMidiMETROland](https://github.com/jcgfsantos/BLEMidiMETROland)
[Pianco Roland map](https://github.com/drahoslove/pianco/blob/master/js/roland.js)

## Integration test

On the Pi, while the instrument is idle, run the hardware test with the
cross-compiled daemon binary. The script uses an isolated daemon and
recording directory under the outer hardware lock. It exercises readback,
recording through metronome changes, sidecars, trash, and daemon restart.
It restores the observed metronome state. See the write-gate note above
when restoring the handshake flags separately.

```sh
flock -x /tmp/roland-fp10-midi.lock python3 fp10-hardware.py ./pianissimo
```

For a physical reconnect check, power the piano off for several seconds and
verify that `metronome status` reports disconnection. After powering it on,
the daemon should report the piano's current settings and accept commands again.

On the installed daemon, the physical power-cycle test on December 30, 2026
logged the piano disappearing and returning eight seconds later within the same
daemon process. The subsequent status command read the new state from the
piano over USB.
