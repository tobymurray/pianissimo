// Run against an isolated web service. This replaces its current lesson.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const target = new URL(process.env.PIANISSIMO_TEST_URL || "http://127.0.0.1:8765/");
const playwright = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : "playwright");
const engine = process.env.PIANISSIMO_BROWSER || "firefox";
const browser = await playwright[engine].launch({
    executablePath: process.env.PIANISSIMO_BROWSER_BIN || undefined,
});
const quarter = "<note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><type>quarter</type></note>";
const lesson = {
    schema_version: 1,
    title: "Browser fixture",
    instructions: "Notes for the whole lesson.",
    exercises: [
        { id: "g-major-scale", title: "G major scale", instructions: "Play up and down.",
            content: { type: "scale", key: "G", mode: "major", octaves: 2, hands: "both" },
            tempo: 80, meter: "4/4", repetitions: 5, recording: true },
        { id: "four-steady-beats", title: "Four steady beats", tempo: 60, meter: "4/4",
            repetitions: 3, recording: true,
            content: { type: "music_xml", xml: `<score-partwise version="4.0">
                <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
                <part id="P1"><measure number="1"><attributes><divisions>1</divisions>
                <time><beats>4</beats><beat-type>4</beat-type></time><clef><sign>G</sign><line>2</line></clef>
                </attributes>${quarter.repeat(4)}</measure></part></score-partwise>` } },
    ],
};
const context = await browser.newContext({ viewport: { width: 1194, height: 834 }, hasTouch: true });
const unexpected = [];
await context.route("**/*", (route) => {
    if (new URL(route.request().url()).origin === target.origin) return route.continue();
    unexpected.push(route.request().url());
    return route.abort();
});
const page = await context.newPage();
if (process.env.PIANISSIMO_BROWSER_VERBOSE) {
    page.on("console", (message) => console.log(message.type(), message.text()));
    page.on("pageerror", (error) => console.log(error));
    page.on("requestfailed", (request) => console.log("Request failed", request.url(), request.failure()));
}
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));
const api = (path) => new URL(`/api/v1${path}`, target).href;
let websocket;
let online = true;
await page.routeWebSocket("**/api/v1/events", (socket) => {
    if (online) {
        websocket = socket;
        socket.connectToServer();
    } else {
        socket.close();
    }
});
const submit = async (payload) => {
    const response = await context.request.put(api("/lesson"), { data: payload });
    assert.equal(response.status(), 200, await response.text());
};
const cli = (args, input) => {
    const params = process.env.PIANISSIMO_TEST_SSH
        ? [...(process.env.SSH_CONFIG ? ["-F", process.env.SSH_CONFIG] : []),
           "-o", "BatchMode=yes", process.env.PIANISSIMO_TEST_SSH, "~/.local/bin/pianissimo", ...args]
        : args;
    const binary = process.env.PIANISSIMO_TEST_SSH ? "ssh" : process.env.PIANISSIMO_TEST_CLI;
    const result = spawnSync(binary, params, { input, encoding: "utf8", timeout: 10_000 });
    assert.equal(result.status, 0, result.stderr || String(result.error));
    return JSON.parse(result.stdout);
};
const useCli = process.env.PIANISSIMO_TEST_SSH || process.env.PIANISSIMO_TEST_CLI;
async function hardwareReadback() {
    assert.ok(useCli, "hardware verification needs the SSH or local CLI");
    const original = cli(["metronome", "status"]);
    const testBpm = original.bpm === 86 ? 87 : 86;
    const testMeter = original.beat === "4/4" ? "3/4" : "4/4";
    const testVolume = original.volume === 6 ? "5" : "6";
    const metro = (...args) => cli(["metronome", ...args]);
    const confirmed = async (property, value) => {
        await page.getByText("Waiting for the piano…", { exact: true }).waitFor({ state: "hidden" });
        assert.equal(metro("status")[property], value);
    };
    try {
        await page.getByLabel("Time signature", { exact: true }).selectOption(testMeter);
        await confirmed("beat", testMeter);
        await page.getByLabel("Set tempo", { exact: true }).fill(String(testBpm));
        await page.getByRole("button", { name: "Set", exact: true }).click();
        await confirmed("bpm", testBpm);
        await page.waitForFunction((bpm) => document.querySelector(".bpm").textContent === String(bpm), testBpm);
        await page.getByLabel("Volume", { exact: true }).selectOption(testVolume);
        await confirmed("volume", Number(testVolume));
        const change = original.running ? "Stop metronome" : "Start metronome";
        await page.getByRole("button", { name: change, exact: true }).click();
        await confirmed("running", !original.running);
        const external = testBpm + 1;
        metro("tempo", String(external));
        await page.waitForFunction((bpm) => document.querySelector(".bpm").textContent === String(bpm), external);
        console.log("PASS: browser tempo, meter, volume and start/stop verified by FP-10 readback; external CLI change pushed to browser");
    } finally {
        metro("beat", original.beat);
        metro("tempo", String(original.bpm));
        metro("volume", String(original.volume));
        assert.deepEqual(metro(original.running ? "start" : "stop"), original);
    }
}

async function assertTheme(theme) {
    await page.waitForFunction((expected) => {
        const root = document.documentElement;
        return root.dataset.theme === expected && getComputedStyle(root).colorScheme === expected;
    }, theme);
}

async function assertScoreInk(hex) {
    await page.waitForFunction((color) => {
        const score = document.querySelector(".notation svg");
        return score?.querySelector(`[stroke="${color}"], [fill="${color}"]`);
    }, hex, { timeout: 5_000 });
}

async function oneScoreAtATime() {
    const four = lesson.exercises.find((exercise) => exercise.content.type === "music_xml");
    const two = structuredClone(four);
    const note = /<note>.*?<\/note>/gs;
    const notes = four.content.xml.match(note);
    let seen = 0;
    two.title = "Two notes";
    two.content.xml = four.content.xml.replace(note, (text) => seen++ < 2 ? text : "");
    delete two.id;
    delete two.assessment;
    await submit({ schema_version: 1, title: "Scores", exercises: [four, two] });
    const shows = (count) => page.waitForFunction((count) => document.querySelectorAll(".notation svg").length === 1
        && document.querySelectorAll(".notation svg .vf-stavenote").length === count, count, { timeout: 5_000 });
    const next = page.getByRole("button", { name: "Next exercise" });
    const previous = page.getByRole("button", { name: "Previous exercise" });
    await page.setViewportSize({ width: 1194, height: 834 });
    await page.getByRole("button", { name: "Practice", exact: true }).click();
    await shows(notes.length);
    await next.click();
    await page.getByRole("heading", { name: two.title }).waitFor();
    await shows(2);
    // A resize draws again, and must not bring the previous score back.
    await page.setViewportSize({ width: 834, height: 1194 });
    await page.waitForTimeout(300);
    await shows(2);
    await previous.click();
    await page.getByRole("heading", { name: four.title }).waitFor();
    await shows(notes.length);
    // The page can also open on a score.
    await page.reload();
    await shows(notes.length);
    // Leaving a score before it has loaded doesn't stop the page.
    for (const direction of ["next", "previous", "next", "previous"]) {
        await context.request.post(api("/lesson/navigation"), { data: { direction } });
    }
    await shows(notes.length);
    assert.deepEqual(errors, [], "browser errors");
}

// Starts from the first of the two scores.
async function endOfLesson() {
    const button = (name) => page.getByRole("button", { name, exact: true });
    const heading = (name) => page.getByRole("heading", { name }).waitFor();
    const rows = page.getByRole("list", { name: "Exercises" }).getByRole("listitem");
    const practice = async () => (await context.request.get(api("/practice"))).json();
    const shows = (text) => page.waitForFunction((text) =>
        [...document.querySelectorAll(".lesson-summary li")].map((row) => row.lastElementChild.textContent.split(" ·")[0]).join() === text,
    text, { timeout: 5_000 });

    // Nothing to finish before anything was played.
    await button("Next exercise").click();
    await button("Finish").click();
    await heading("End of the lesson");
    await shows("Not played,Not played");
    assert.equal(await button("Finish session").count(), 0);
    await button("← Back to the exercises").click();
    await heading("Two notes");

    // Opening the end pauses the session without marking an exercise as played
    // when the browser test did not send any student MIDI.
    await button("Start practice").click();
    await button("Pause").waitFor();
    const paused = page.waitForResponse((response) => response.url() === api("/practice")
        && response.request().method() === "POST" && response.request().postDataJSON()?.action === "pause");
    await button("Finish").click();
    await paused;
    await shows("Not played,Not played");
    assert.equal((await practice()).phase, "paused");
    assert.equal((await practice()).session_running, true);
    assert.equal(await rows.count(), 2);
    await button("← Back to the exercises").click();
    await button("Resume").waitFor();
    await button("Finish").click();
    await button("Finish session").click();
    await heading("Session complete");
    assert.equal((await practice()).session_finished, true);
    const href = await page.getByRole("link", { name: "Export session" }).getAttribute("href");
    assert.equal((await context.request.get(new URL(href, target).href)).status(), 200);
    await page.reload();
    await heading("Session complete");
    await shows("Not played,Not played");

    // Going back to look around doesn't start anything.
    await button("← Back to the exercises").click();
    await button("Previous exercise").click();
    await heading("Four steady beats");
    assert.equal((await practice()).session_running, false);

    // Ending early gets there as well, and a new session leaves it.
    await button("Start new session").click();
    await button("End session").click();
    await heading("Session complete");
    await shows("Not played,Not played");
    await button("Start new session").click();
    await heading("Four steady beats");
    await button("Pause").waitFor();
}

// Starts in a running session with the lesson of two scores.
async function loadLesson() {
    const button = (name) => page.getByRole("button", { name, exact: true });
    const heading = (name) => page.getByRole("heading", { name, exact: true }).waitFor();
    const get = async (path) => (await context.request.get(api(path))).json();
    const choose = async (name, content) => {
        const chooser = page.waitForEvent("filechooser");
        await button("Load lesson").click();
        const text = typeof content === "string" ? content : JSON.stringify(content);
        await (await chooser).setFiles({ name, mimeType: "application/json", buffer: Buffer.from(text) });
    };
    const next = { schema_version: 1, title: "Next lesson", instructions: "Take your time.", exercises: [
        { title: "Long notes", tempo: 66, recording: true }, { title: "Short notes" }] };
    const session = (await get("/practice")).session_id;
    await button("Next exercise").click();
    await button("Finish").click();
    await heading("End of the lesson");

    // A file that can't be used says why, and changes nothing.
    for (const [name, content, problem] of [
        ["cut.json", JSON.stringify(next).slice(0, 60), "cut.json isn't valid JSON: EOF while parsing"],
        ["typo.json", { ...next, titel: "x" }, "typo.json isn't a Pianissimo lesson: unknown field `titel`"],
        ["empty.json", { ...next, exercises: [] }, "empty.json can't be used. A lesson must contain 1–64 exercises."],
        ["tempo.json", { ...next, exercises: [{ title: "Fast", tempo: 9999 }] }, "tempo.json can't be used. Exercise 1:"],
        ["huge.json", " ".repeat(600_000), "huge.json is too large for a lesson."],
    ]) {
        await choose(name, content);
        await page.locator(".practice-feedback", { hasText: problem }).waitFor();
        await heading("End of the lesson");
    }

    // The lesson shows first, and only replaces the current one when confirmed.
    await choose("next.json", next);
    await heading("Next lesson");
    assert.equal(await page.locator(".practice-feedback").first().textContent(), "");
    assert.deepEqual(await page.getByRole("listitem").allInnerTexts(), ["Long notes\n66 BPM · Recorded", "Short notes"]);
    await page.getByText("1 recorded exercise has no assessment targets").waitFor();
    await page.getByText("Your current session is still open.").waitFor();
    assert.equal((await get("/lesson")).lesson.title, "Scores");
    await button("Cancel").click();
    await heading("End of the lesson");
    await choose("next.json", next);
    await heading("Next lesson");
    // Choosing a file can suspend the page, so the choice outlasts a lost connection.
    online = false;
    await websocket.close();
    await page.getByText("Reconnecting", { exact: true }).waitFor();
    assert.ok(await button("Use this lesson").isDisabled());
    online = true;
    await page.getByText("Reconnecting", { exact: true }).waitFor({ state: "hidden" });
    await heading("Next lesson");
    await button("Use this lesson").click();
    await heading("Long notes");
    assert.equal((await get("/lesson")).lesson.title, "Next lesson");
    assert.equal((await get("/practice")).session_running, false);
    for (let i = 0; i < 50 && (await get("/sessions")).find((s) => s.session_id === session).status !== "finished"; ++i) {
        await page.waitForTimeout(50);
    }
    assert.equal((await get("/sessions")).find((s) => s.session_id === session).status, "finished");

    // Without a lesson, and with the same lesson again.
    await context.request.delete(api("/lesson"));
    await heading("No lesson loaded");
    const single = { schema_version: 1, title: "Single", exercises: [{ title: "Only one" }] };
    await choose("single.json", single);
    await heading("Single");
    assert.equal(await page.getByText("Your current session is still open.").count(), 0);
    assert.equal(await page.getByText("no assessment targets").count(), 0);
    await button("Use this lesson").click();
    await heading("Only one");
    await button("Finish").click();
    await choose("single.json", single);
    await button("Use this lesson").click();
    await heading("Only one");
}

async function exerciseCaptureUi() {
    const actions = [];
    const capturePath = api("/recordings/capture");
    let capture;
    let revision = 100;
    const emit = (event, data) => websocket.send(JSON.stringify({ revision: revision++, event, data }));
    emit("piano", { status: "ready", metronome: {
        bpm: 80, tempo_unit: "quarter", beat: "4/4", volume: 5, running: false, accented: false,
    } });
    await page.route(capturePath, async (route) => {
        const command = route.request().postDataJSON();
        actions.push(command);
        if (command.action === "start") {
            capture = { status: "recording", exercise: command.exercise };
        } else if (command.action === "stop") {
            const { lesson_id, exercise_id } = command.exercise;
            capture = { status: "saved", exercise: command.exercise, session_id: "2026-12-30_10-15-00", take_number: 1,
                id: `2026-12-30_10-20-00__${lesson_id}__${exercise_id}` };
        } else {
            assert.equal(command.id, capture.id);
            capture = null;
        }
        emit("recording", { active: capture?.status === "recording", revision, exercise_capture: capture });
        await route.fulfill({ status: 204 });
    });
    try {
        await page.getByRole("button", { name: "Record", exact: true }).click();
        await page.getByRole("button", { name: "Stop recording", exact: true }).waitFor();
        await page.getByRole("button", { name: "Previous exercise" }).click();
        await page.locator(".capture-context").getByText("Four steady beats").waitFor();
        await page.getByRole("button", { name: "Stop recording", exact: true }).click();
        await page.getByText("Take 1 saved", { exact: true }).waitFor();
        await page.getByRole("button", { name: "Keep take", exact: true }).click();
        await page.getByText("Take 1 saved", { exact: true }).waitFor({ state: "hidden" });
        await page.getByRole("button", { name: "Record", exact: true }).click();
        await page.getByRole("button", { name: "Stop recording", exact: true }).click();
        await page.getByRole("button", { name: "Discard take", exact: true }).click();
        await page.getByText("Take 1 saved", { exact: true }).waitFor({ state: "hidden" });
        assert.deepEqual(actions.map((command) => command.action),
            ["start", "stop", "keep", "start", "stop", "discard"]);
        assert.equal(actions[1].exercise.exercise_id, "four-steady-beats");
        assert.equal(actions[4].exercise.exercise_id, "g-major-scale");
        await page.getByRole("button", { name: "Next exercise" }).click();
        await page.getByRole("heading", { name: "Four steady beats" }).waitFor();
    } finally {
        await page.unroute(capturePath);
        emit("piano", { status: "offline" });
    }
}

let initialLesson;
try {
    initialLesson = await (await context.request.get(api("/lesson"))).json();
    await page.goto(target.href);
    await page.locator(".practice-workspace h1").waitFor();
    await assertTheme("dark");
    await page.getByRole("button", { name: "Switch to light theme" }).click();
    await assertTheme("light");
    await Promise.all([
        page.waitForEvent("domcontentloaded"),
        page.getByRole("button", { name: "Refresh", exact: true }).click(),
    ]);
    assert.equal(await page.evaluate(() => performance.getEntriesByType("navigation")[0].type), "reload");
    await assertTheme("light");
    await page.getByRole("button", { name: "Switch to dark theme" }).click();
    await assertTheme("dark");
    await page.locator(".instrument-status").getByText(/Recorder offline|FP-10 connected|Piano disconnected/).waitFor();
    lesson.title = "Agent-submitted lesson";
    lesson.exercises[0].title = "Agent scale <b>literal</b>";
    if (useCli) {
        assert.equal(cli(["lesson", "load", "-"], JSON.stringify(lesson)).lesson.title, lesson.title);
    } else {
        await submit(lesson);
    }
    await page.getByRole("heading", { name: lesson.exercises[0].title, level: 1 }).waitFor();
    const lessonNotes = page.getByText(lesson.instructions, { exact: true });
    assert.equal(await lessonNotes.isVisible(), false);
    await page.getByText("Lesson notes", { exact: true }).click();
    await lessonNotes.waitFor();
    await page.getByText("Lesson notes", { exact: true }).click();
    assert.equal(await page.locator(".exercise h1 b").count(), 0);
    assert.equal(await page.getByRole("heading", { name: "Practice", exact: true }).count(), 0);
    const settings = page.getByRole("button", { name: "Metronome settings", exact: true });
    const toolbar = page.locator(".metronome.compact .tempo-controls");
    const panel = page.locator(".practice-workspace");
    assert.ok((await toolbar.boundingBox()).height <= 60);
    assert.ok(Math.abs((await toolbar.boundingBox()).width - (await panel.boundingBox()).width) < 2);
    assert.equal(await settings.getAttribute("aria-expanded"), "false");
    assert.equal(await page.getByLabel("Set tempo", { exact: true }).isVisible(), false);
    await settings.click();
    await page.getByLabel("Set tempo", { exact: true }).waitFor();
    assert.equal(await settings.getAttribute("aria-expanded"), "true");
    await settings.click();
    assert.equal(await page.getByLabel("Set tempo", { exact: true }).isVisible(), false);
    await page.getByRole("spinbutton", { name: "Repetitions" }).fill("2");
    await page.getByRole("spinbutton", { name: "Repetitions" }).press("Tab");
    await page.waitForFunction(() => document.querySelector("#repetitions").value === "2");

    const clocks = page.locator(".practice-clocks dd");
    assert.deepEqual(await clocks.allTextContents(), ["00:00", "00:00"]);
    assert.equal(await page.getByRole("button", { name: "Complete repetition" }).count(), 0);
    await page.getByRole("button", { name: "Start practice" }).click();
    await page.waitForFunction(() => document.querySelector(".practice-clocks dd").textContent !== "00:00");
    assert.equal(await clocks.nth(1).textContent(), "00:00");
    await page.getByRole("button", { name: "Pause", exact: true }).click();
    await page.getByRole("button", { name: "Resume", exact: true }).waitFor();
    const paused = await (await context.request.get(api("/practice"))).json();
    assert.equal(paused.phase, "paused");
    const [pausedSession, pausedActive] = await clocks.allTextContents();
    await page.waitForFunction((previous) => document.querySelector(".practice-clocks dd").textContent !== previous, pausedSession);
    assert.equal(await clocks.nth(1).textContent(), pausedActive);
    if (useCli) assert.equal(cli(["practice", "status"]).phase, "paused");
    await page.getByRole("button", { name: "Complete repetition" }).click();
    await page.getByRole("button", { name: "Start next repetition" }).click();
    await page.getByRole("button", { name: "Pause", exact: true }).waitFor();
    await page.getByRole("button", { name: "Next exercise" }).click();
    await page.getByRole("heading", { name: "Four steady beats" }).waitFor();
    await page.locator(".notation svg").first().waitFor();
    assert.equal(await lessonNotes.count(), 0);
    assert.equal(await page.getByText("This score could not be displayed.").count(), 0);
    await assertScoreInk("#eaf2eb");
    await page.getByRole("button", { name: "Switch to light theme" }).click();
    await assertScoreInk("#161c18");
    await page.getByRole("button", { name: "Switch to dark theme" }).click();
    await assertScoreInk("#eaf2eb");
    const currentPiano = (await (await context.request.get(api("/state"))).json()).recorder.piano;
    if (currentPiano.status === "offline") await exerciseCaptureUi();
    await page.getByRole("button", { name: "Previous exercise" }).click();
    await page.getByRole("button", { name: "Resume", exact: true }).waitFor();

    for (const [width, height] of [[1194, 834], [834, 1194], [1024, 768], [390, 844]]) {
        await page.setViewportSize({ width, height });
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
        assert.equal(overflow, false, `horizontal overflow at ${width}x${height}`);
        for (const name of ["Resume", "Metronome"]) {
            const button = page.getByRole("button", { name, exact: true });
            assert.ok((await button.boundingBox()).height >= 44);
        }
    }

    online = false;
    websocket.close();
    await page.getByText("Reconnecting", { exact: true }).waitFor();
    lesson.exercises[0].title = "Updated during reconnect";
    await submit(lesson);
    online = true;
    await page.getByRole("heading", { name: "Updated during reconnect" }).waitFor();
    await page.getByRole("button", { name: "Recordings", exact: true }).click();
    await page.getByRole("heading", { name: "Recordings" }).waitFor();
    await page.waitForFunction(() =>
        document.querySelector(".recording") || document.querySelector(".recordings p")?.textContent === "No recordings yet.");
    await page.getByRole("button", { name: "Metronome", exact: true }).click();
    await page.getByRole("heading", { name: "Metronome" }).waitFor();
    const recorder = (await (await context.request.get(api("/state"))).json()).recorder;
    if (recorder.piano.status !== "ready") {
        assert.ok(await page.getByRole("button", { name: "Start metronome" }).isDisabled());
    }
    if (process.env.PIANISSIMO_TEST_HARDWARE) await hardwareReadback();
    await oneScoreAtATime();
    await endOfLesson();
    await loadLesson();
    assert.deepEqual(unexpected, [], "the UI requested resources from another origin");
    assert.deepEqual(errors, [], "browser errors");
    console.log(`PASS ${engine}: live lesson, input as text, practice controls, MusicXML, one score at a time, end of the lesson, loading a lesson, reconnect, recordings, four viewports, persistent themes, exercise capture controls, local assets`);
} finally {
    if (initialLesson?.lesson) {
        await submit(initialLesson.lesson);
        for (let i = 0; i < initialLesson.exercise_index; ++i) {
            await context.request.post(api("/lesson/navigation"), { data: { direction: "next" } });
        }
    } else if (initialLesson) {
        await context.request.delete(api("/lesson"));
    }
    await browser.close();
}
