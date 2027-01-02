// Run against an isolated build with PIANISSIMO_TEST_URL and Playwright.
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const target = process.env.PIANISSIMO_TEST_URL || "http://127.0.0.1:8765/";
const playwright = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : "playwright");
const browser = await playwright[process.env.PIANISSIMO_BROWSER || "firefox"].launch({
    executablePath: process.env.PIANISSIMO_BROWSER_BIN || undefined,
});

try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    await page.goto(target);
    await page.getByRole("button", { name: "Competencies", exact: true }).click();
    await page.getByRole("button", { name: "ABRSM", exact: true }).click();
    await page.getByRole("table", { name: "ABRSM Initial Grade scale checklist" }).waitFor();
    await page.getByLabel("Syllabus level").selectOption("8");
    await page.getByRole("table", { name: "ABRSM Grade 8 scale checklist" }).waitFor();
    await page.getByText("Double sixths", { exact: false }).first().waitFor();
    await page.getByLabel("Syllabus level").selectOption("1");
    await page.getByRole("table", { name: "ABRSM Grade 1 scale checklist" }).waitFor();
    await page.getByRole("button", { name: "RCM", exact: true }).click();
    await page.getByLabel("Syllabus level").selectOption("1");
    await page.getByRole("table", { name: "RCM Level 1 scale checklist" }).waitFor();
    await page.getByText("69 BPM", { exact: true }).first().waitFor();
    await page.getByRole("button", { name: "Skills", exact: true }).click();
    const table = (category) => page.getByRole("table", { name: `${category} competency matrix` });
    await table("Scales").getByRole("row").nth(12).waitFor();
    assert.equal(await table("Scales").getByRole("row").count(), 13);
    await page.getByLabel("Scale type").selectOption("scale-blues");
    await page.getByLabel("Range").selectOption("2");
    await page.getByRole("button", { name: /C Blues · left hand · 2 octaves/ }).click();
    await page.getByRole("heading", { name: "C Blues · left hand · 2 octaves", exact: true }).waitFor();

    await page.getByRole("button", { name: "Chords", exact: true }).click();
    await page.getByLabel("Chord quality").selectOption("chord-dominant-7");
    await table("Chords").getByRole("columnheader", { name: "3rd inversion" }).waitFor();
    await page.getByRole("button", { name: "Musicianship", exact: true }).click();
    await page.getByRole("button", { name: /Ear training/ }).click();
    await page.getByRole("heading", { name: "Ear training", exact: true }).waitFor();
    assert.equal(await page.getByRole("table").count(), 0);

    await page.getByText("Import instructor assessment", { exact: true }).click();
    await page.getByLabel("Assessment JSON").fill(JSON.stringify({
        schema_version: 1, id: "dashboard-ear-check", skill_id: "musicianship-ear", revision: 1,
        purpose: "guided", assessor: "Studio instructor", performed_at: Math.floor(Date.now() / 1000),
        context: "Unfamiliar call and response", rationale: "Preserved the contour and rhythm.",
        source: { type: "observation", reference: "Lesson notebook" }, rubric_met: [true, true],
    }));
    await page.getByRole("button", { name: "Import", exact: true }).click();
    await page.getByText("Assessment imported", { exact: true }).waitFor();
    await page.getByText(/Instructor · Studio instructor/).waitFor();

    await page.getByRole("button", { name: "Scales", exact: true }).click();
    await page.getByRole("button", { name: /C Major · right hand · 2 octaves/ }).click();
    await page.getByRole("listitem").filter({ hasText: "Independent" })
        .getByRole("button", { name: "Launch check-in" }).click();
    await page.getByRole("heading", { name: "C Major · right hand · 2 octaves", exact: true }).waitFor();
    await page.getByText("Practice ceiling · 1:30", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Competencies", exact: true }).click();
    await page.getByRole("button", { name: "ABRSM", exact: true }).click();
    const fifth = page.getByRole("row").filter({ hasText: "C Major" })
        .filter({ hasText: "Both hands · To the fifth · Contrary motion from a shared starting key" });
    await fifth.getByRole("button", { name: "Open Major skill" }).click();
    await page.getByRole("heading", { name: "C Major · contrary motion · to the fifth", exact: true }).waitFor();
    assert.equal(await page.getByRole("combobox", { name: /^Motion/ }).inputValue(), "contrary");
    assert.equal(await page.getByLabel("Range").inputValue(), "0");
    await page.getByLabel("Range").selectOption("2");
    await page.getByRole("button", { name: /C Major · contrary motion · 2 octaves/ }).click();
    await page.getByRole("listitem").filter({ hasText: "Independent" })
        .getByRole("button", { name: "Launch check-in" }).click();
    await page.getByRole("heading", { name: "C Major · contrary motion · 2 octaves", exact: true }).waitFor();
    await page.getByText("Start together on C4.", { exact: true }).waitFor();
    console.log("PASS: competency matrices, instructor import, and contrary-motion syllabus and check-in flows");
} finally {
    await browser.close();
}
