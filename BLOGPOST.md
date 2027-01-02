# Pianissimo: recording the piano with no screen and no buttons

A while back I [wired my piano up to a Raspberry Pi](https://technicallyrural.ca/2024/01/02/midi-from-android-phone-to-raspberry-pi/)
so I could record practice sessions, and then spent two posts
[trimming the silence](https://technicallyrural.ca/2024/01/05/trimming-silence-from-a-midi-file/)
off the ends of the files. That all worked. The problem was never the recording.
The problem was me.

To record a take I had to walk to the Pi, ssh in, run `arecordmidi`, play, and
then go back and stop it. By the time I'd done all that I'd forgotten what I
wanted to play. And if I just left it running, I got an hour-long MIDI file with
four minutes of music and fifty-six minutes of me sighing.

What I actually wanted was for the piano to record itself. No laptop, no phone,
no screen, no getting up off the bench. So I wrote a little Rust daemon that sits
on the Pi and listens, and you drive the whole thing from the keys. I called it
**pianissimo**, because it's quiet and it's a piano and I am not above a pun.

## The idea

A digital piano talks MIDI in *both* directions. The Pi can read the notes I
play, but it can also send notes back and make the piano sound them. That second
half is the trick that makes a screenless gadget bearable: the piano can talk to
me. It just has to do it in the only language it has, which is notes.

So the whole interface is two ideas:

- **Hold a key by itself** to mean something. The lowest key (A0) toggles
  recording. The highest key (C8) deletes the take I just did.
- **The piano chirps back** so I know it heard me. A little rising arpeggio means
  recording started; a falling one means it stopped and saved.

That's it. No buttons, no display, nothing to look at. You sit down, hold the
bottom key for three seconds until it goes *ding-ding-ding* upward, and play.

## Holding a key is harder than it sounds

The obvious version of "hold the lowest key" is a disaster, because A0 is a real
note. People play it. If I treated every long press of A0 as a command, I'd
fire the recorder in the middle of a piece every time someone leaned on a low
pedal tone.

The rule I landed on is that a gesture only counts if the key is held **on its
own**. The moment any other note arrives, the pending gesture is cancelled and
that A0 becomes an ordinary note like any other. In code it's a little state
machine per gesture key — when does it go down, has anything else been played
since, has it been held long enough yet:

```rust
// Record-toggle (lowest key).
if matches!(self.low_since, Some(t) if !self.low_blocked && now - t >= self.hold) {
    self.low_since = None;
    self.low_buf = None;
    return if self.recording { self.stop(now) } else { self.start(now); Toggle::Started };
}
```

`low_blocked` is the "somebody played something else, never mind" flag. It gets
set the instant any other note comes in. So a three-second hold of A0 *with
nothing else touched* is a command, and A0 in the middle of actual playing is
just music. In practice it's impossible to trigger by accident, which is exactly
what you want from a thing that has no undo button in reach.

Except, of course, it does need an undo button. Which is the other key.

## The note that never happened

There's a subtle wrinkle. If I hold A0 to *start* recording, I don't want that
three-second held A0 to appear at the very start of the recording. The command
shouldn't be in the take.

So the toggle key gets special treatment: when A0 goes down, I don't write it to
the recording immediately. I buffer it and wait. If it turns into a gesture, I
throw the buffered note away — it was a command, not music. If instead the key is
released early (so it *wasn't* a gesture), I flush the buffered note-on and the
note-off into the recording, and it's a normal note again. The control gesture
leaves no trace in the file.

This is the same instinct as the silence-trimming from the earlier posts: the
recording should contain the music and nothing else. Back then I was shaving
dead air off the ends. This is the same idea, just for the housekeeping I'm
adding myself.

## Chirping back

Since there's no screen, the piano has to confirm things by playing. I picked a
tiny vocabulary of arpeggios:

```rust
const CHIRP_RISING:  [u8; 3] = [84, 88, 91]; // C6 E6 G6  -> started
const CHIRP_FALLING: [u8; 3] = [91, 88, 84]; // G6 E6 C6  -> stopped
const CHIRP_DELETED: [u8; 3] = [48, 43, 36]; // C3 G2 C2  -> deleted (low, falling away)
const CHIRP_NOTHING: [u8; 2] = [60, 60];     // C4 C4     -> nothing to delete
```

Rising and bright means "I'm listening now." Falling means "got it, saved." The
delete confirmation is deliberately low and gloomy, descending into the bass,
because deleting something *should* feel a little final. And if you hit delete
when there's nothing recent to delete, you get two flat middle-C thuds — the
sound of a shrug.

You learn these in about a day and then you never look at the Pi again.

## Delete, but only just barely

Delete is the dangerous one, so I made it timid on purpose. It only removes the
*most recent* recording, and only within sixty seconds of saving it. After that
the take is locked in and the delete key does nothing but shrug at you. The
idea is that delete is for "ugh, that was a false start, bin it" — a thing you
decide right away — not for housekeeping the archive. Housekeeping you can do
later, on a real computer, with a real screen, like a civilised person.

And even then it doesn't actually erase anything. It moves the file into a
`.trash/` folder:

```rust
let dest = trash.join(name);
std::fs::rename(path, &dest)?; // same filesystem -> atomic
```

A rename on the same filesystem is atomic and basically free, and it means a
fat-fingered delete is always recoverable. I don't trust myself with `rm`, and I
especially don't trust myself with `rm` triggered by *sitting on a piano key*.

## Living on the Pi

The whole thing runs as a systemd service that comes up at boot and reconnects on
its own when the piano is powered off and on again — which, with a digital piano,
is constantly. If it's killed mid-recording it flushes the in-progress take to
disk first, so pulling the plug at worst costs you the chirp, not the take.

```sh
systemctl status pianissimo      # is it alive and connected?
journalctl -u pianissimo -f      # watch the START/STOP lines scroll by
```

One thing the Pi deliberately does *not* do is turn MIDI into audio. Rendering a
nice piano sound wants the full Salamander Grand Piano soundfont, which is 1.2 GB
and which the poor Pi cannot hold in its head. So the Pi just hoards `.mid`
files, and a script on my workstation rsyncs them over and renders them to FLAC
for the archive and a 320 kbps MP3 for sending to people. The Pi records; the big
machine makes it pretty. That split has worked out nicely and means the gadget by
the piano stays dumb and reliable.

## Where it's at

It's been running for a few weeks now and I genuinely don't think about it
anymore, which is the highest compliment I can pay a piece of software. I sit
down, hold the bottom key, wait for the *ding-ding-ding*, and play. Everything I
play is sitting in a dated folder afterward. The friction is gone.

## Open questions

- Is there a gesture for "that take was good, *keep* it"? Right now everything is
  kept and I delete the duds, which is the right default, but a "star this one"
  chirp is tempting.
- The hold is three seconds. That's a long time to lean on a key while nothing
  happens. Could a short rhythm — two quick taps of the lowest key — be both
  faster and just as un-triggerable by real playing? Probably. Slightly afraid of
  the false-positive math.
- Now that the recording part is frictionless, I have run out of excuses, and the
  only remaining obstacle to getting better at piano is practising the piano.
  This was not the outcome I was hoping for.
