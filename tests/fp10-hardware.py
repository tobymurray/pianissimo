#!/usr/bin/env python3
"""Run on the Pi with the FP-10 connected, aplaymidi installed, and the piano idle."""

import io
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
import urllib.request
import zipfile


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


def run(binary, directory, web_binary=None, assets=None):
    socket = directory / "metro.sock"
    recordings = directory / "recordings"
    log = directory / "daemon.log"
    env = dict(os.environ, PIANISSIMO_SOCKET=str(socket),
               PIANISSIMO_MIDI_LOCK=str(directory / "isolated.lock"),
               PIANISSIMO_REC_DIR=str(recordings), PIANISSIMO_HOLD_SECONDS="0.2",
               PIANISSIMO_WEB_BIND="127.0.0.1:0",
               PIANISSIMO_WEB_SOCKET=str(directory / "web.sock"),
               PIANISSIMO_LESSON_FILE=str(directory / "lesson.json"))

    # Start the legacy recorder regression with no exercise tempo selected.
    (directory / "lesson.json").write_text('{"lesson":null,"exercise_index":0}')
    web = None
    url = None

    def start_web():
        nonlocal web, url
        web_log = directory / "web.log"
        with web_log.open("w") as output:
            web = subprocess.Popen([web_binary], env=dict(env, PIANISSIMO_WEB_ASSETS=assets),
                                   stdout=output, stderr=output)
        address = wait_for(lambda: re.search(r"http://127\.0\.0\.1:\d+", web_log.read_text()))
        url = address[0] + "/api/v1"
        wait_for(lambda: api("/state")["recorder"]["piano"]["status"] == "ready")

    def api(path, body=None, method=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(url + path, data=data, method=method,
                                     headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=10) as response:
            return json.load(response) if response.status != 204 else None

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
        if web_binary:
            start_web()
            assert api("/state")["recorder"]["recording"]
            api("/metronome", {"command": "tempo", "bpm": 86})
            assert cli("status")["bpm"] == 86
            api("/metronome", {"command": "tempo", "bpm": 85})
            stop(web)
            play(port, "web-down", [(0, b"\x90\x3e\x50"), (15, b"\x80\x3e\x00")])
            assert daemon.poll() is None
            start_web()
            assert api("/state")["recorder"]["recording"]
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
        if web_binary:
            assert b"\x90\x3e\x50" in contents
            take = api("/recordings")[0]
            assert take["has_metadata"] and take["metronome_at_start"]["bpm"] == 85
            with urllib.request.urlopen(f"{url}/recordings/{take['id']}/midi", timeout=5) as response:
                assert response.read() == contents
            print("PASS: real metronome over HTTP, continuous recording while web server stopped, "
                  "recording state after web restart, MIDI download and practice metadata")
        sidecar = json.loads(midi.with_suffix(".json").read_text())
        assert sidecar["schema_version"] == 3 and sidecar["take_id"] == midi.stem
        assert sidecar["session_id"] is None and sidecar["exercise"] is None  # No lesson is loaded.
        before = sidecar["metronome_at_start"]
        assert before["observed_at_us"] <= 0
        assert before["state"]["bpm"] == 85 and before["state"]["running"] is False
        assert sidecar["metronome_beats_us"] is None
        assert sidecar["timing"]["metronome_beats"] == "unavailable"
        assert all(change["not_before_us"] < change["observed_at_us"] <= sidecar["elapsed_us"]
                   for change in sidecar["metronome_changes"])
        changes = [change["state"] for change in sidecar["metronome_changes"]]
        assert any(state["running"] and state["bpm"] == 90 for state in changes if state)
        assert any(state["running"] is False and state["bpm"] == 85 for state in changes if state)
        assert 0 <= sidecar["midi_zero_offset_us"] < sidecar["elapsed_us"]
        time.sleep(0.45)  # Let the save chirp finish before the delete gesture.
        play(port, "delete", [(0, b"\x90\x6c\x50"), (30, b"\x80\x6c\x00")])
        wait_for(lambda: (recordings / ".trash" / midi.name).exists())
        assert (recordings / ".trash" / midi.with_suffix(".json").name).exists()
        assert not midi.exists() and not midi.with_suffix(".json").exists()
        if web_binary:
            lesson = {"schema_version": 1, "title": "Hardware test", "id": "hardware-test",
                      "exercises": [{"title": "Even pulse", "id": "even-pulse",
                                     "tempo": 76, "recording": True}]}
            api("/lesson", lesson, method="PUT")
            wait_for(lambda: api("/state")["recorder"]["piano"].get("metronome", {}).get("bpm") == 76)
            assert cli("status")["bpm"] == 76
            assert cli("tempo", "85")["bpm"] == 85
            capture_url = "/recordings/capture"
            exercise = {"lesson_id": "hardware-test", "exercise_id": "even-pulse",
                        "lesson_title": "Hardware test", "exercise_title": "Even pulse"}

            def record_exercise():
                api(capture_url, {"action": "start", "exercise": exercise})
                assert api("/state")["recorder"]["exercise_capture"]["status"] == "recording"
                play(port, "exercise", [(0, b"\x90\x40\x50"), (28, b"\x80\x40\x00")])
                api(capture_url, {"action": "stop", "exercise": exercise})
                saved = api("/state")["recorder"]["exercise_capture"]
                assert saved["status"] == "saved" and saved["exercise"] == exercise
                assert saved["id"].endswith("__hardware-test__even-pulse")
                metadata = api(f"/recordings/{saved['id']}/metadata")
                assert metadata["take_number"] == saved["take_number"]
                assert metadata["session_id"] == api("/state")["practice"]["session_id"]
                assert metadata["exercise"]["id"] == "even-pulse"
                assert metadata["exercise"]["tempo"] == 76
                return saved["id"]

            kept_by_default = record_exercise()
            stop(web)
            start_web()
            assert api("/state")["recorder"]["exercise_capture"]["id"] == kept_by_default
            discarded = record_exercise()
            api(capture_url, {"action": "discard", "id": discarded})
            assert (recordings / ".trash" / f"{discarded}.mid").exists()
            assert (recordings / ".trash" / f"{discarded}.json").exists()
            explicitly_kept = record_exercise()
            api(capture_url, {"action": "keep", "id": explicitly_kept})
            assert "exercise_capture" not in api("/state")["recorder"]
            api(capture_url, {"action": "comment", "id": explicitly_kept, "comment": "Even."})
            takes = {take["id"]: take for take in api("/recordings")}
            assert takes.keys() == {kept_by_default, explicitly_kept}
            assert takes[explicitly_kept]["comment"] == "Even."
            # The web restart ended the first session, so numbering started again.
            assert takes[kept_by_default]["take_number"] == 1
            assert takes[explicitly_kept]["take_number"] == 2
            session = takes[explicitly_kept]["session_id"]
            with urllib.request.urlopen(f"{url}/sessions/{session}/export", timeout=10) as response:
                with zipfile.ZipFile(io.BytesIO(response.read())) as archive:
                    exported = json.loads(archive.read("session.json"))
                    [take] = exported["takes"]
                    assert take["midi_path"] == f"takes/even-pulse/{explicitly_kept}.mid"
                    assert {take["midi_path"], take["metadata_path"]} <= set(archive.namelist())
            assert take["take_id"] == explicitly_kept
            api("/lesson", method="DELETE")
            cli("tempo", "85")
            print("PASS: exercise tempo readback, linked capture, default keep, review after web restart, "
                  "explicit keep, paired discard, comment, session export")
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
            if web is not None and web.poll() is None:
                stop(web)
            if daemon.poll() is None:
                stop(daemon)
            print(log.read_text(), end="")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pianissimo-hardware-") as name:
        if len(sys.argv) not in (2, 4):
            raise SystemExit("Usage: fp10-hardware.py RECORDER [WEB_BINARY WEB_ASSETS]")
        run(str(Path(sys.argv[1]).resolve()), Path(name),
            *(str(Path(path).resolve()) for path in sys.argv[2:]))
