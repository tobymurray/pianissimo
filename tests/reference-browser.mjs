// Run against an isolated web service with a connected simulated FP-10.
// Replaces the lesson and sends reference MIDI to the selected test instrument.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const url = process.env.PIANISSIMO_TEST_URL || "http://127.0.0.1:8765/";
const playwright = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : "playwright");
const engine = process.env.PIANISSIMO_BROWSER || "firefox";
const browser = await playwright[engine].launch({
    executablePath: process.env.PIANISSIMO_BROWSER_BIN || undefined,
});
const api = (route) => new URL(`/api/v1${route}`, url).href;
const score = readFileSync(new URL("./fixtures/reference-performance.musicxml", import.meta.url), "utf8");
const lesson = {
    schema_version: 1, id: "browser-reference", title: "Practice together",
    exercises: [
        { id: "duet", title: "Duet", recording: true, content: { type: "music_xml", xml: score } },
        { id: "next", title: "Next exercise" },
    ],
};
try {
    const context = await browser.newContext({ viewport: { width: 1194, height: 834 }, hasTouch: true });
    const state = async () => (await context.request.get(api("/state"))).json();
    const load = await context.request.put(api("/lesson"), { data: lesson });
    assert.equal(load.status(), 200, await load.text());
    const [page, peer] = await Promise.all([context.newPage(), context.newPage()]);
    const errors = [];
    for (const tab of [page, peer]) tab.on("pageerror", (error) => errors.push(error.message));
    await Promise.all([page.goto(url), peer.goto(url)]);
    const control = (name, tab = page) => tab.getByRole("button", { name, exact: true });
    const choice = (name, tab = page) => tab.getByRole("combobox", { name, exact: true });
    const flag = (name) => page.getByRole("checkbox", { name, exact: true });
    const measure = (index) => page.locator(`svg [data-measure-index="${index}"]`);
    const checkScoreLayout = async () => {
        const svg = page.locator(".notation svg").first();
        const section = svg.getByText("Intro", { exact: true });
        const direction = svg.getByText("Flowing", { exact: true }).first();
        await section.waitFor();
        const [scoreBox, sectionBox, directionBox] = await Promise.all([
            svg.boundingBox(), section.boundingBox(), direction.boundingBox(),
        ]);
        assert.ok(sectionBox.y >= scoreBox.y, "The section label must fit inside the score.");
        assert.ok(sectionBox.y + sectionBox.height < directionBox.y, "The section label must clear the direction.");
    };
    await control("Play reference", peer).waitFor();
    await checkScoreLayout();
    await choice("Pianissimo plays").selectOption("left");
    await choice("Tempo").selectOption("50");
    await flag("Loop").check();
    await flag("Count-in").check();
    await control("Play reference").click();
    await peer.locator(".reference-measure").filter({ hasText: "Count-in" }).waitFor();
    await peer.getByText("Measure 1", { exact: true }).waitFor();
    assert.equal(await choice("Pianissimo plays", peer).inputValue(), "left");
    await peer.locator(".reference-measure-highlight").waitFor({ state: "visible" });
    await control("Pause reference", peer).click();
    await control("Resume reference").waitFor();
    const paused = (await state()).recorder.reference;
    assert.equal(paused.phase, "paused");
    await measure(1).click();
    await page.getByText("Measure 2", { exact: true }).waitFor();
    await peer.getByText("Measure 2", { exact: true }).waitFor();
    assert.equal(await choice("Jump to measure").inputValue(), "1");
    assert.equal((await state()).recorder.reference.position_us, 1_000_000);
    await choice("Jump to measure").selectOption({ value: "0" });
    await peer.getByText("Measure 1", { exact: true }).waitFor();
    await choice("Jump to measure").selectOption({ value: "1" });
    await peer.getByText("Measure 2", { exact: true }).waitFor();
    assert.equal((await state()).recorder.reference.position_us, 1_000_000);
    await choice("Tempo").selectOption("75");
    await control("Apply playback settings").click();
    await peer.waitForFunction(() => document.querySelector(".reference-settings select:nth-of-type(1)")?.value === "left");
    await control("Resume reference", peer).click();
    await control("Pause reference").waitFor();
    assert.equal((await state()).recorder.reference.options.speed_percent, 75);
    await control("Stop").click();
    await control("Play reference").waitFor();
    await control("Play reference", peer).waitFor();
    assert.equal((await state()).recorder.reference, undefined);
    await measure(1).tap();
    assert.equal(await choice("From measure").inputValue(), "1");
    assert.equal(await page.locator(".reference-measure-highlight").getAttribute("x"), await measure(1).getAttribute("x"));
    await control("Play reference").click();
    await control("Pause reference", peer).waitFor();
    assert.equal((await state()).recorder.reference.options.first, 1);
    assert.equal(await peer.locator('svg [data-measure-index="0"]').evaluate((target) => getComputedStyle(target).pointerEvents), "none");
    await control("Next exercise").click();
    await peer.getByRole("heading", { name: "Next exercise", exact: true }).waitFor();
    assert.equal((await state()).recorder.reference, undefined);
    assert.deepEqual(errors, []);
    for (const [width, height] of [[834, 1194], [390, 844]]) {
        await page.setViewportSize({ width, height });
        await control("Previous exercise").click();
        await choice("Pianissimo plays").waitFor();
        await checkScoreLayout();
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false);
        await measure(1).tap();
        assert.equal(await choice("From measure").inputValue(), "1");
        await control("Next exercise").click();
    }
    await page.locator('input[type="file"]').setInputFiles({
        name: "Practice score.musicxml", mimeType: "application/xml", buffer: Buffer.from(score),
    });
    await control("Use this lesson").click();
    await page.getByRole("heading", { name: "Practice score", exact: true }).waitFor();
    await choice("Pianissimo plays").waitFor();
    console.log(`PASS ${engine}: score clicks and taps, reference controls, live settings, synchronized measure, navigation and iPad sizing`);
} finally {
    await browser.close();
}
