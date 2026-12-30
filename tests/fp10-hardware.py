#!/usr/bin/env python3
"""Run on the Pi with the FP-10 connected, aplaymidi installed, and the piano idle."""

import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import sys
import tempfile
import time


def wait_for(check, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("condition did not become true")


def midi_fixture(path, events):
    # 100 ticks/s, format 0, explicit status bytes.
    track = bytearray()
    for ticks, message in events:
        assert 0 <= ticks < 16384
        if ticks >= 128:
            track.append(0x80 | (ticks >> 7))
        track.append(ticks & 0x7f)
        track.extend(message)
    track.extend(b"\x00\xff\x2f\x00")
    path.write_bytes(
        b"MThd" + struct.pack(">IHHH", 6, 0, 1, 50)
        + b"MTrk" + struct.pack(">I", len(track)) + track
    )


def run(binary, directory):
    socket = directory / "metro.sock"
    recordings = directory / "recordings"
    log = directory / "daemon.log"
    env = dict(os.environ, PIANISSIMO_SOCKET=str(socket),
               PIANISSIMO_MIDI_LOCK=str(directory / "isolated.lock"),
               PIANISSIMO_REC_DIR=str(recordings), PIANISSIMO_HOLD_SECONDS="0.2")

    def cli(*words):
        result = subprocess.run([binary, "metronome", *words], env=env,
                                capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(f"{' '.join(words)}: {result.stderr.strip()}")
        return json.loads(result.stdout)

    def start():
        with log.open("a") as output:
            return subprocess.Popen([binary], env=env, stdout=output, stderr=output)

    def stop(process):
        process.send_signal(signal.SIGTERM)
        assert process.wait(timeout=5) == 0

    def status():
        try:
            return cli("status")
        except RuntimeError:
            return None

    def input_port(pid):
        clients = subprocess.check_output(["aconnect", "-l"], text=True)
        match = re.search(r"client (\d+): 'pianissimo-in'.*?pid=" + str(pid) + r"\]", clients)
        return f"{match[1]}:0" if match else None

    def play(port, name, events, background=False):
        fixture = directory / f"{name}.mid"
        midi_fixture(fixture, events)
        args = ["aplaymidi", "--delay=0", "-p", port, str(fixture)]
        if background:
            return subprocess.Popen(args)
        subprocess.run(args, check=True)
        return None

    daemon = start()
    original = None
    try:
        original = wait_for(status)
        port = wait_for(lambda: input_port(daemon.pid))
        cli("stop")
        assert cli("beat", "4/4")["beat"] == "4/4"
        assert cli("tempo", "85")["bpm"] == 85
        assert cli("volume", "5")["volume"] == 5
        # Record a single held note while multiple metronome commands complete.
        # Inject into this test daemon's ALSA port only.
        play(port, "begin", [(0, b"\x90\x15\x50"), (30, b"\x80\x15\x00")])
        wait_for(lambda: "recording STARTED" in log.read_text())
        performance = play(port, "note", [(0, b"\x90\x3c\x50"),
                                          (1200, b"\x80\x3c\x00")], background=True)
        assert cli("start")["running"]
        assert cli("start")["running"]
        assert cli("tempo", "+5")["bpm"] == 90
        assert cli("tempo", "-5")["bpm"] == 85
        assert cli("volume", "6")["volume"] == 6
        assert not cli("toggle")["running"]
        assert not cli("stop")["running"]
        assert performance.wait(timeout=5) == 0
        play(port, "end", [(0, b"\x90\x15\x50"), (30, b"\x80\x15\x00")])
        midi = wait_for(lambda: next(recordings.glob("*/*/*.mid"), None))
        contents = midi.read_bytes()
        assert contents.startswith(b"MThd") and b"\x90\x3c\x50" in contents
        assert b"\xf0" not in contents and b"\x90\x15" not in contents
        sidecar = json.loads(midi.with_suffix(".json").read_text())
        assert sidecar["version"] == 1
        assert sidecar["metronome_at_start"]["bpm"] == 85
        assert sidecar["metronome_at_start"]["running"] is False
        changes = [change["state"] for change in sidecar["metronome_changes"]]
        assert any(state["running"] and state["bpm"] == 90 for state in changes if state)
        assert any(state["running"] is False and state["bpm"] == 85 for state in changes if state)
        assert 0 <= sidecar["midi_zero_offset_us"] < sidecar["elapsed_us"]
        time.sleep(0.45)  # Let the save chirp finish before the delete gesture.
        play(port, "delete", [(0, b"\x90\x6c\x50"), (30, b"\x80\x6c\x00")])
        wait_for(lambda: (recordings / ".trash" / midi.name).exists())
        assert (recordings / ".trash" / midi.with_suffix(".json").name).exists()
        assert not midi.exists() and not midi.with_suffix(".json").exists()
        stop(daemon)
        daemon = start()
        restarted = wait_for(status)
        assert restarted["bpm"] == 85 and restarted["running"] is False
        print("PASS: FP-10 readback, idempotent start/stop, relative tempo, volume, "
              "recording and SysEx filtering, sidecar, paired trash, daemon restart")
    finally:
        try:
            if original is not None:
                wait_for(status)
                cli("beat", original["beat"])
                cli("tempo", str(original["bpm"]))
                cli("volume", str(original["volume"]))
                restored = cli("start" if original["running"] else "stop")
                assert restored == original, (original, restored)
                print("Restored", restored)
        finally:
            if daemon.poll() is None:
                stop(daemon)
            print(log.read_text(), end="")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pianissimo-hardware-") as name:
        run(str(Path(sys.argv[1]).resolve()), Path(name))
