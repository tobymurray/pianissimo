// Runs the whole practice workflow with a simulated FP-10: lesson, recording from
// the page and from the piano, comments, service restarts, the session export, and
// its analysis.
// Needs Linux with the ALSA sequencer (/dev/snd/seq), Playwright, and Python 3.
// See docs/practice-web.md for the commands that build everything it starts.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const binaries = path.resolve(root, process.env.PIANISSIMO_TEST_BINARIES
    || "target/x86_64-unknown-linux-gnu/debug");
const playwright = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : "playwright");
const engine = process.env.PIANISSIMO_BROWSER || "firefox";
const screenshots = process.env.PIANISSIMO_TEST_SCREENSHOTS;
const directory = mkdtempSync(path.join(tmpdir(), "pianissimo-workflow-"));
const recordings = path.join(directory, "recordings");
const pianoName = `Simulated FP-10 ${process.pid}`;
const env = {
    ...process.env,
    HOME: directory,
    PIANISSIMO_PORT_MATCH: pianoName,
    PIANISSIMO_HOLD_SECONDS: "0.3",
    PIANISSIMO_MIDI_LOCK: path.join(directory, "midi.lock"),
    PIANISSIMO_SOCKET: path.join(directory, "recorder.sock"),
    PIANISSIMO_REC_DIR: recordings,
    PIANISSIMO_WEB_BIND: "127.0.0.1:0",
    PIANISSIMO_WEB_SOCKET: path.join(directory, "web.sock"),
    PIANISSIMO_WEB_ASSETS: path.join(root, "target/pianissimo-web"),
    PIANISSIMO_LESSON_FILE: path.join(directory, "lesson.json"),
};

const lesson = {
    schema_version: 1,
    id: "workflow",
    title: "Workflow lesson",
    instructions: "Keep a steady pulse.",
    exercises: [
        {
            id: "chords",
            title: "Two chords",
            instructions: "One chord per bar.",
            content: { type: "chords", symbols: ["C", "F"] },
            tempo: 96,
            meter: "4/4",
            repetitions: 2,
            recording: true,
            assessment: {
                bars: 2,
                onset_tolerance_ms: 60,
                acceptable_variations: ["Rolled chords are fine."],
                events: [
                    { bar: 1, beat: 1, duration_beats: 4, hand: "left", chord: "C", pitches: [48, 52, 55],
                        pitch_match: "pitch_classes" },
                    { bar: 2, beat: 1, duration_beats: 4, hand: "left", chord: "F", pitches: [48, 53, 57],
                        pitch_match: "exact", alternative_voicings: [[53, 57, 60]] },
                ],
            },
        },
        {
            id: "pulse",
            title: "Even pulse",
            repetitions: 1,
            recording: true,
            assessment: { improvisation: {} },
        },
    ],
};

const children = new Set();
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(check, what, timeout = 10_000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const result = await check();
        if (result) return result;
        await pause(25);
    }
    throw new Error(`timed out waiting for ${what}`);
}

function start(name, args = []) {
    const child = spawn(path.join(binaries, name), args, { env, stdio: ["pipe", "pipe", "pipe"] });
    child.output = "";
    for (const stream of [child.stdout, child.stderr]) {
        stream.on("data", (data) => { child.output += data; });
    }
    children.add(child);
    child.exited = new Promise((resolve) => child.on("exit", (code) => {
        children.delete(child);
        resolve(code);
    }));
    return child;
}

async function stop(child) {
    child.kill("SIGTERM");
    const code = await Promise.race([child.exited, pause(5_000).then(() => "still running after 5 s")]);
    assert.equal(code, 0, child.output);
}

function startPiano() {
    const piano = start("examples/simulated-fp10", [pianoName]);
    let sent = [];
    piano.received = [];
    let finished;
    createInterface({ input: piano.stdout }).on("line", (line) => {
        const [kind, ...numbers] = line.split(" ");
        if (kind === "sent") sent.push(numbers.map(Number));
        if (kind === "received") piano.received.push(numbers.map(Number));
        if (kind === "metronome") piano.pressed.push(Number(numbers[0]));
        if (kind === "done") finished();
    });
    // Resolves with what the piano really sent, as [microseconds, status, data, data].
    // Its metronome presses from the same commands are left in `pressed`.
    piano.play = async (...commands) => {
        sent = [];
        piano.pressed = [];
        const done = new Promise((resolve) => { finished = resolve; });
        piano.stdin.write([...commands, "done", ""].join("\n"));
        await done;
        return sent;
    };
    piano.gesture = () => piano.play("on 21 64", "wait 400", "off 21 0", "wait 50");
    return piano;
}

async function startRecorder() {
    const recorder = start("pianissimo");
    await until(() => recorder.output.includes("connected:"), "the recorder to connect");
    return recorder;
}

async function startWeb() {
    const web = start("pianissimo-web");
    web.url = (await until(() => web.output.match(/http:\/\/127\.0\.0\.1:\d+/), "the web service"))[0];
    return web;
}

function readMidi(file) {
    const bytes = readFileSync(file);
    assert.equal(bytes.toString("latin1", 0, 4), "MThd");
    assert.equal(bytes.readUInt16BE(12), 10_000, "ticks per quarter note");
    const events = [];
    let position = 22;
    let tick = 0;
    let status = 0;
    const number = () => {
        let value = 0;
        let byte;
        do {
            byte = bytes[position++];
            value = value * 128 + (byte & 0x7f);
        } while (byte & 0x80);
        return value;
    };
    while (position < bytes.length) {
        tick += number();
        if (bytes[position] & 0x80) status = bytes[position++];
        if (status === 0xff) {
            position += 1;
            const length = number();
            position += length;
        } else {
            events.push([tick, status, bytes[position], bytes[position + 1]]);
            position += 2;
        }
    }
    return events;
}

// The recording must repeat what the piano sent, without rounding to any grid.
function assertPerformance(midiFile, metadata, sent) {
    const events = readMidi(midiFile);
    assert.deepEqual(events.map(([, ...message]) => message), sent.map(([, ...message]) => message));
    let worst = 0;
    for (const [index, [tick]] of events.entries()) {
        worst = Math.max(worst, Math.abs(tick * metadata.midi_tick_us - (sent[index][0] - sent[0][0])));
    }
    assert.ok(worst < 5_000, `a message moved by ${worst} µs`);
    return worst;
}

const readJson = (file) => JSON.parse(readFileSync(file, "utf8"));

async function exportWith(page, link) {
    const [download] = await Promise.all([page.waitForEvent("download"), link.click()]);
    const target = mkdtempSync(path.join(directory, "export-"));
    const archive = `${target}.zip`;
    await download.saveAs(archive);
    const unzip = spawnSync("python3", ["-I", "-m", "zipfile", "-e", archive, target], { encoding: "utf8" });
    assert.equal(unzip.status, 0, unzip.stderr);
    return { name: download.suggestedFilename(), archive, directory: target, session: readJson(path.join(target, "session.json")) };
}

const shot = async (page, name) => {
    if (!screenshots) return;
    mkdirSync(screenshots, { recursive: true });
    await page.screenshot({ path: path.join(screenshots, `${name}.png`), fullPage: true });
};

let recorder;
let web;
let browser;
try {
    const piano = startPiano();
    await until(() => piano.output.includes("ready"), "the simulated piano");
    recorder = await startRecorder();
    web = await startWeb();
    browser = await playwright[engine].launch({
        executablePath: process.env.PIANISSIMO_BROWSER_BIN || undefined,
    });
    const context = await browser.newContext({ viewport: { width: 1194, height: 834 }, acceptDownloads: true });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    const api = (route) => `${web.url}/api/v1${route}`;
    const state = async () => (await context.request.get(api("/state"))).json();
    const button = (name) => page.getByRole("button", { name, exact: true });
    const loaded = await context.request.put(api("/lesson"), { data: lesson });
    assert.equal(loaded.status(), 200, await loaded.text());
    await page.goto(web.url);
    await page.getByRole("heading", { name: "Two chords", level: 1 }).waitFor();
    await page.getByText("FP-10 connected").waitFor();
    assert.equal(await page.getByRole("link", { name: "Export session" }).count(), 0);

    // One tap on Record also starts the session and the practice clock.
    await button("Record").click();
    await button("Stop recording").waitFor();
    const { session_id: sessionId } = (await state()).practice;
    assert.match(sessionId, /^\d{4}-\d\d-\d\d_\d\d-\d\d-\d\d$/);
    await pause(400);
    const first = await piano.play(
        "pedal 64 41", "wait 137", "on 48 63", "wait 9", "on 52 58", "wait 14", "on 55 71", "wait 301",
        "metronome start", "pedal 64 127", "wait 1003", "off 52 30", "off 48 12", "wait 3", "off 55 99",
        "wait 41", "pedal 64 0", "wait 700", "metronome stop", "on 53 1", "wait 511", "off 53 0", "wait 900");
    const pressed = piano.pressed;
    await button("Complete repetition").click();
    await button("Start next repetition").waitFor();
    await button("Stop recording").click();
    await page.getByText("Take 1 saved", { exact: true }).waitFor();
    // Leaving the field saves the comment, and the same tap still keeps the take.
    await page.getByLabel("Comment on this take (optional)").fill("Second chord was late.");
    await shot(page, "take-review");
    await button("Keep take").click();
    await page.getByText("Take 1 saved", { exact: true }).waitFor({ state: "hidden" });

    // The piano alone can record another take of the selected exercise.
    const gestureTake = async (number, ...notes) => {
        await piano.gesture();
        await button("Stop recording").waitFor();
        const sent = await piano.play("wait 200", ...notes, "wait 200");
        await piano.gesture();
        await page.getByText(`Take ${number} saved`, { exact: true }).waitFor();
        return sent;
    };
    await gestureTake(2, "on 60 80", "wait 100", "off 60 0");
    assert.equal((await state()).practice.phase, "active", "recording resumes the practice clock");
    await button("Discard take").click();
    await page.getByText("Take 2 saved", { exact: true }).waitFor({ state: "hidden" });

    // A restarted recorder learns the session again and doesn't reuse a number.
    await stop(recorder);
    recorder = await startRecorder();
    await until(async () => (await state()).recorder.context_token, "the recorder to learn the session");
    await page.getByText("FP-10 connected").waitFor();
    const third = await gestureTake(3, "on 60 80", "wait 100", "off 60 7", "on 64 9", "wait 250", "off 64 0");

    // A key held through the stop is closed by the recorder, which says so.
    await page.getByRole("button", { name: "Next exercise" }).click();
    await page.getByRole("heading", { name: "Even pulse", level: 1 }).waitFor();
    await button("Record").click();
    await button("Stop recording").waitFor();
    await pause(450);
    await piano.play("on 67 90", "wait 200");
    await button("Stop recording").click();
    await page.getByText("Take 1 saved", { exact: true }).waitFor();
    await piano.play("off 67 0");

    // Typing a comment and exporting takes one tap after the text.
    await page.getByLabel("Comment on this exercise (optional)").fill("Easier with the metronome.");
    await shot(page, "practice");
    const live = await exportWith(page, page.getByRole("link", { name: "Export session" }));
    const { session } = live;
    const started = `${session.started_at.replace(/[-:]/g, "").split(".")[0]}Z`;
    assert.equal(live.name, `pianissimo-session-${started}-${sessionId}.zip`);
    assert.equal(session.session_id, sessionId);
    assert.equal(session.status, "in_progress");
    assert.deepEqual(session.takes.map((take) => [take.exercise_id, take.take_number, take.student_comments]), [
        ["chords", 1, "Second chord was late."], ["chords", 3, null], ["pulse", 1, null],
    ]);
    assert.equal(new Set(session.takes.map((take) => take.take_id)).size, 3);
    const [chords, pulse] = session.exercises;
    assert.equal(chords.completed_repetitions, 1);
    assert.equal(chords.completion_status, "partial");
    assert.equal(chords.takes_recorded, 3);
    assert.deepEqual([...chords.take_ids, ...pulse.take_ids], session.takes.map((take) => take.take_id));
    assert.equal(pulse.student_comments, "Easier with the metronome.");
    assert.ok(chords.active_practice_us > 3_000_000 && pulse.active_practice_us > 400_000);
    assert.ok(session.active_practice_us <= session.elapsed_us);
    assert.equal(session.ended_at, null);
    assert.deepEqual(readdirSync(live.directory).sort(), ["README.md", "lesson.json", "session.json", "takes"]);
    assert.deepEqual(readdirSync(path.join(live.directory, "takes"), { recursive: true }).sort(), [
        "chords", "pulse", ...session.takes.flatMap((take) =>
            ["json", "mid"].map((extension) => `${take.exercise_id}/${take.take_id}.${extension}`)),
    ].sort());
    const exported = readJson(path.join(live.directory, "lesson.json"));
    assert.deepEqual(exported.exercises[0], lesson.exercises[0]);
    assert.deepEqual(exported.exercises[1].assessment, { improvisation: {} });

    const metadata = session.takes.map((take) => readJson(path.join(live.directory, take.metadata_path)));
    const midi = session.takes.map((take) => path.join(live.directory, take.midi_path));
    const worst = Math.max(assertPerformance(midi[0], metadata[0], first), assertPerformance(midi[1], metadata[1], third));
    for (const [index, take] of metadata.entries()) {
        assert.equal(take.take_id, session.takes[index].take_id);
        assert.equal(take.session_id, sessionId);
        assert.equal(take.lesson_id, session.lesson_id);
        assert.equal(take.exercise.id, session.takes[index].exercise_id);
        assert.equal(take.metronome_beats_us, null);
        assert.deepEqual(take.timing, {
            midi_events: "measured", metronome_changes: "estimated", metronome_beats: "unavailable",
        });
        const { progress_at_start: before, progress_at_stop: after } = take;
        assert.ok(Math.abs(after.session_elapsed_us - before.session_elapsed_us - take.elapsed_us) < 60_000,
            "session clock and recording clock agree");
        // Date.parse drops the microseconds of both timestamps.
        const length = Date.parse(take.recording_stopped_at) - Date.parse(take.recording_started_at);
        assert.ok(Math.abs(length - take.elapsed_us / 1000) <= 1);
    }
    assert.deepEqual(metadata[0].exercise, lesson.exercises[0], "the complete prescribed exercise");
    assert.deepEqual(metadata.map((take) => take.completed_repetitions), [1, null, null]);
    assert.ok(metadata[0].midi_zero_offset_us >= 400_000);
    assert.equal(metadata[0].metronome_at_start.state.bpm, 96, "the exercise tempo was applied");
    assert.ok(metadata[0].metronome_at_start.observed_at_us <= 0);
    const changes = metadata[0].metronome_changes;
    assert.deepEqual(changes.map(({ state: s }) => s?.running), [true, false], "metronome changes made at the piano");
    // Notes and metronome share a clock, so the first note places the piano's own
    // times on it. Every press must fall between the bounds given for it.
    for (const [index, change] of changes.entries()) {
        const actual = pressed[index] - first[0][0] + metadata[0].midi_zero_offset_us;
        assert.ok(change.not_before_us <= actual && actual <= change.observed_at_us,
            `pressed at ${actual} µs, outside ${change.not_before_us}–${change.observed_at_us}`);
        assert.ok(change.observed_at_us - change.not_before_us < 2_000_000, "the bounds are useful");
    }
    assert.deepEqual(metadata[2].released_by_recorder, { notes: [67], pedals: [] });

    // The analyser reads the archive as it was downloaded.
    const analysis = spawnSync(path.join(binaries, "pianissimo-analyse"), [live.archive], { encoding: "utf8" });
    assert.equal(analysis.status, 0, analysis.stderr);
    const report = JSON.parse(analysis.stdout);
    assert.equal(report.session_id, sessionId);
    assert.deepEqual(report.exercises.map((exercise) => exercise.takes.map((take) => take.take_number)), [[1, 3], [1]]);
    const [analysed] = report.exercises[0].takes;
    assert.equal(analysed.student_comments, "Second chord was late.");
    assert.equal(analysed.playing.notes, 4);
    assert.equal(analysed.metronome.running, "changed");
    assert.equal(analysed.pedal.damper_presses, 1);
    const [c, f] = analysed.prescribed.positions;
    assert.deepEqual([c.chord, c.times_as_prescribed, c.times_expected], ["C", 1, 1]);
    assert.ok(Math.abs(c.median_spread_ms - 23) <= 2, `the C chord was spread over ${c.median_spread_ms} ms`);
    assert.deepEqual([f.chord, f.times_as_prescribed, f.missing_notes], ["F", 0, { A3: 1, C4: 1 }]);
    const [improvised] = report.exercises[1].takes;
    assert.equal(improvised.prescribed, null);
    assert.deepEqual(improvised.improvisation.note_names, { G: 1 });
    assert.equal(analysed.dynamics.chord_balance[0].loudest.highest, 1, "G was struck hardest");

    // Free playing after the session belongs to no exercise and no export.
    await button("End session").click();
    await page.getByRole("heading", { name: "Session complete" }).waitFor();
    await button("Start new session").waitFor();
    // The gesture has nothing to report to, so watch the library instead.
    await until(async () => !(await state()).practice.session_running, "the session to end");
    await pause(400);
    await piano.gesture();
    await piano.play("on 72 50", "wait 100", "off 72 0", "wait 100");
    await piano.gesture();
    const free = await until(async () => {
        const [latest] = await (await context.request.get(api("/recordings"))).json();
        return latest.take_number === undefined && latest;
    }, "the unlinked take");
    assert.equal(free.exercise, undefined);
    const freeMetadata = await (await context.request.get(api(`/recordings/${free.id}/metadata`))).json();
    assert.equal(freeMetadata.session_id, null);
    assert.equal(freeMetadata.exercise, null);

    // Finished sessions stay exportable after a restart and from the Recordings page.
    await button("Start new session").click();
    await button("Pause").waitFor();
    await pause(400);
    await stop(web);
    web = await startWeb();
    await page.goto(web.url);
    await button("Recordings").click();
    const rows = page.getByRole("region", { name: "Practice sessions" }).getByRole("listitem");
    await rows.nth(1).waitFor();
    assert.equal(await rows.count(), 2);
    assert.match(await rows.first().innerText(), /interrupted/);
    const takeComment = page.getByRole("region", { name: "Recent recordings" })
        .getByRole("listitem").filter({ hasText: "Two chords · Take 3" }).getByLabel("Comment on this take (optional)");
    await takeComment.fill("My best one.");
    await shot(page, "recordings");
    const finished = await exportWith(page, rows.nth(1).getByRole("link", { name: "Export session" }));
    assert.equal(finished.session.session_id, sessionId);
    assert.equal(finished.session.status, "finished");
    // Date.parse drops the microseconds of both timestamps.
    const length = Date.parse(finished.session.ended_at) - Date.parse(finished.session.started_at);
    assert.ok(Math.abs(length - finished.session.elapsed_us / 1000) <= 1);
    assert.deepEqual(finished.session.takes.map((take) => take.student_comments), ["Second chord was late.", "My best one.", null]);

    // Real ALSA transport, including deliberate reference-channel echo from the
    // simulated piano. A second iPad tab follows the daemon's transport state.
    const score = readFileSync(path.join(root, "tests/fixtures/reference-performance.musicxml"), "utf8");
    const playbackLesson = {
        schema_version: 1, id: "reference-workflow", title: "Reference workflow",
        exercises: [{ id: "duet", title: "Duet", recording: true, content: { type: "music_xml", xml: score } }],
    };
    await button("Practice").click();
    const replace = await context.request.put(api("/lesson"), { data: playbackLesson });
    assert.equal(replace.status(), 200, await replace.text());
    await page.getByRole("heading", { name: "Duet", level: 1 }).waitFor();
    const peer = await context.newPage();
    await peer.goto(web.url);
    await peer.getByRole("heading", { name: "Duet", level: 1 }).waitFor();
    await page.getByRole("combobox", {name: "Pianissimo plays"}).selectOption("left");
    await page.getByRole("combobox", {name: "Through measure"}).selectOption("0");
    await page.getByRole("checkbox", {name: "Count-in"}).check();
    await button("Record").click();
    await button("Stop recording").waitFor();
    piano.received.length = 0;
    await button("Play reference").click();
    await peer.locator(".reference-measure").filter({ hasText: "Count-in" }).waitFor();
    const firstLeft = await until(() => piano.received.find(([, status, pitch]) => status === 0x92 && pitch === 50),
        "the reference's left hand");
    const prelude = piano.received.filter(([, status]) => status === 0x93);
    assert.equal(prelude.length, 2, "2/4 count-in contains two attacks");
    assert.ok(Math.abs(firstLeft[0] - prelude[0][0] - 1_000_000) < 30_000, "count-in and music share one clock");
    assert.ok(Math.abs(prelude[1][0] - prelude[0][0] - 500_000) < 30_000);
    await peer.locator(".reference-measure-highlight").waitFor({ state: "attached" });
    const own = await piano.play("on 62 67", "wait 50", "off 62 12");
    await button("Pause reference").click();
    await peer.getByRole("button", { name: "Resume reference" }).waitFor();
    await until(() => piano.received.some(([, status, pitch]) => status === 0x82 && pitch === 50), "pause to release the held key");
    await until(() => piano.received.some(([, status, controller, value]) => status === 0xb2 && controller === 64 && value === 0), "pause to release sustain");
    assert.ok(!piano.received.some(([, status]) => status === 0x91), "the student supplies the right hand");
    await button("Stop").click();
    await button("Stop recording").click();
    await button("Keep take").click();
    const duet = await exportWith(page, page.getByRole("link", { name: "Export session" }));
    const [duetTake] = duet.session.takes;
    const duetMetadata = readJson(path.join(duet.directory, duetTake.metadata_path));
    assert.deepEqual(duetMetadata.reference.map((window) => [window.count_in, window.options.hands]), [[true, "left"], [false, "left"]]);
    assertPerformance(path.join(duet.directory, duetTake.midi_path), duetMetadata, own);
    const duetAnalysis = spawnSync(path.join(binaries, "pianissimo-analyse"), [duet.archive], { encoding: "utf8" });
    assert.equal(duetAnalysis.status, 0, duetAnalysis.stderr);
    const [referenceReport] = JSON.parse(duetAnalysis.stdout).exercises[0].takes;
    assert.equal(referenceReport.prescribed, null);
    assert.equal(referenceReport.reference[0].status, "unavailable");
    assert.equal(referenceReport.reference[1].status, "compared");
    assert.ok(referenceReport.reference[1].expected >= 3);
    await page.getByRole("checkbox", {name: "Count-in"}).uncheck();
    await page.getByRole("checkbox", {name: "Loop", exact: true}).check();
    await button("Play reference").click();
    await until(async () => (await state()).recorder.reference?.loop_number >= 1, "the next loop");
    await button("Stop").click();
    await peer.getByRole("button", { name: "Play reference" }).waitFor();
    await button("Play reference").click();
    await peer.getByRole("button", { name: "Pause reference" }).waitFor();
    piano.kill("SIGTERM");
    await piano.exited;
    await until(async () => (await state()).recorder.piano.status === "disconnected", "piano disconnection");
    assert.equal((await state()).recorder.reference, undefined);
    const replacementPiano = startPiano();
    await until(() => replacementPiano.received.some(([, status, controller]) => status === 0xb2 && controller === 120),
        "all sound off after reconnect");
    await until(async () => (await state()).recorder.piano.status === "ready", "piano reconnection");
    assert.equal((await state()).recorder.reference, undefined);
    assert.ok(!replacementPiano.received.some(([, status]) => (status & 0xf0) === 0x90), "no playback resumes after reconnect");
    await peer.close();

    for (const [width, height] of [[1194, 834], [834, 1194], [390, 844]]) {
        await page.setViewportSize({ width, height });
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
        assert.equal(overflow, false, `horizontal overflow at ${width}x${height}`);
    }
    assert.ok(existsSync(path.join(recordings, ".trash")), "the discarded take is recoverable");
    assert.deepEqual(errors, [], "browser errors");
    console.log(`PASS ${engine}: one-tap recording, takes from the piano, comments, discard, recorder and web `
        + `restarts, session export, analysis. Recorded messages moved by at most ${worst} µs.`);
} catch (error) {
    console.error(`recorder:\n${recorder?.output}\nweb service:\n${web?.output}`);
    throw error;
} finally {
    await browser?.close();
    for (const child of children) child.kill("SIGTERM");
    rmSync(directory, { recursive: true, force: true });
}
