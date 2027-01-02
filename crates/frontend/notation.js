// The page reuses a container when one score follows another, so each holds one.
const scores = new WeakMap();

export function updateReferenceMeasures(container, measure, first, last) {
    const current = scores.get(container);
    if (current) {
        const rangeChanged = current.first !== first || current.last !== last;
        current.measure = measure;
        current.first = first;
        current.last = last;
        current.updateMeasures?.(rangeChanged);
    }
}

export function refreshScoreTheme(container) {
    scores.get(container)?.draw?.();
}

function reserveRehearsalSpace(score) {
    const calculator = score.GraphicSheet.GetCalculator;
    const placeRehearsals = calculator.calculateRehearsalMarks.bind(calculator);
    calculator.calculateRehearsalMarks = () => {
        placeRehearsals();
        // OSMD 1.9.2 adds the VexFlow boxes without accounting for them in its skyline.
        for (const system of calculator.musicSystems) {
            for (const staff of system.StaffLines) {
                const skyline = staff.SkyBottomLineCalculator;
                const top = Math.min(0, skyline.getSkyLineMin());
                let hasRehearsal = false;
                for (const measure of staff.Measures) {
                    const stave = measure.getVFStave?.();
                    for (const mark of stave?.getModifiers(undefined, "stavesection") ?? []) {
                        // VexFlow anchors these boxes to its top text line, in SVG units.
                        const anchor = stave.getYForTopText(3) - stave.getYForLine(0) + 19;
                        mark.setShiftY(top * 10 - anchor - 6);
                        hasRehearsal = true;
                    }
                }
                if (hasRehearsal) skyline.updateSkyLineInRange(0, staff.PositionAndShape.Size.width, top - 3);
            }
        }
    };
}

function drawMeasureTargets(container, score) {
    const pages = container.querySelectorAll("svg");
    // OSMD uses staff units of ten SVG units in its VexFlow backend.
    const scale = 10 * score.Zoom;
    return score.GraphicSheet.MeasureList.map((measures, index) => {
        const staves = measures.filter(staff => staff?.ParentStaffLine && staff.isVisible());
        const page = staves[0]?.ParentStaffLine.ParentMusicSystem.Parent.PageNumber;
        const svg = pages[page - 1];
        if (!svg) return;
        const boxes = staves.map(staff => staff.PositionAndShape);
        const left = Math.min(...boxes.map(box => box.AbsolutePosition.x + Math.min(0, box.BorderLeft)));
        const right = Math.max(...boxes.map(box => box.AbsolutePosition.x + box.BorderRight));
        const top = Math.min(...boxes.map(box => box.AbsolutePosition.y - 1));
        const bottom = Math.max(...boxes.map(box => box.AbsolutePosition.y + 5));
        if (![left, right, top, bottom].every(Number.isFinite) || right <= left || bottom <= top) return;
        const target = svg.ownerDocument.createElementNS(svg.namespaceURI, "rect");
        target.classList.add("reference-measure-target");
        target.dataset.measureIndex = index;
        target.setAttribute("x", left * scale);
        target.setAttribute("y", top * scale);
        target.setAttribute("width", (right - left) * scale);
        target.setAttribute("height", (bottom - top) * scale);
        target.setAttribute("aria-hidden", "true");
        svg.append(target);
        return target;
    });
}

// The validated, inline MusicXML is parsed as XML and never inserted as HTML.
export async function renderScore(container, xml, selectable) {
    scores.get(container)?.resize?.disconnect();
    container.replaceChildren();
    const current = {};
    scores.set(container, current);
    const document = new DOMParser().parseFromString(xml, "application/xml");
    if (document.documentElement.localName !== "score-partwise" || document.querySelector("parsererror")) {
        throw new Error("The score could not be parsed.");
    }
    // Use a bracket for sustain pedal directions in the display copy of the score.
    for (const pedal of document.querySelectorAll("direction-type > pedal")) {
        pedal.setAttribute("line", "yes");
        pedal.setAttribute("sign", "no");
    }
    const score = new window.opensheetmusicdisplay.OpenSheetMusicDisplay(container, {
        backend: "svg",
        autoResize: false,
        drawTitle: false,
        drawSubtitle: false,
        drawComposer: false,
        drawCredits: false,
        drawPartNames: false,
        drawMeasureNumbersOnlyAtSystemStart: true,
        drawingParameters: "compact",
    });
    const rules = score.EngravingRules;
    // Keep each printed measure individually selectable, including rests.
    if (selectable) rules.RenderMultipleRestMeasures = false;
    rules.MinSkyBottomDistBetweenStaves = 2;
    rules.PageLeftMargin = 2.5;
    rules.PageRightMargin = 2.5;
    await score.load(document);
    // Another score can take over while this one loads.
    if (!container.isConnected || scores.get(container) !== current) return;
    if (document.querySelector("direction-type > rehearsal")) reserveRehearsalSpace(score);
    let width = -1;
    let ink;
    let targets = [];
    let rectangle;
    const updateMeasures = (rangeChanged) => {
        if (rangeChanged) {
            targets.forEach((target, index) => {
                target?.classList.toggle("selectable", index >= current.first && index <= current.last);
            });
        }
        rectangle?.remove();
        const target = targets[current.measure];
        rectangle = target?.cloneNode();
        if (!rectangle) return;
        rectangle.setAttribute("class", "reference-measure-highlight");
        rectangle.removeAttribute("data-measure-index");
        target.ownerSVGElement.prepend(rectangle);
    };
    const draw = () => {
        if (!container.isConnected) {
            resize.disconnect();
            return;
        }
        const nextWidth = container.clientWidth;
        const nextInk = getComputedStyle(container).getPropertyValue("--score-ink").trim();
        if (nextWidth > 0 && (nextWidth !== width || nextInk !== ink)) {
            if (nextInk !== ink) {
                score.setOptions({ defaultColorMusic: nextInk, defaultColorLabel: nextInk });
            }
            width = nextWidth;
            ink = nextInk;
            score.render();
            if (selectable) {
                targets = drawMeasureTargets(container, score);
                updateMeasures(true);
            }
        }
    };
    const resize = new ResizeObserver(draw);
    draw();
    Object.assign(current, { draw, resize, updateMeasures });
    resize.observe(container);
}
