// The page reuses a container when one score follows another, so each holds one.
const scores = new WeakMap();

export function highlightReferenceMeasure(container, measure) {
    const current = scores.get(container);
    if (current) {
        current.measure = measure;
        current.highlight?.();
    }
}

export function refreshScoreTheme(container) {
    scores.get(container)?.draw?.();
}

// The validated, inline MusicXML is parsed as XML and never inserted as HTML.
export async function renderScore(container, xml) {
    scores.get(container)?.resize?.disconnect();
    container.replaceChildren();
    const current = {};
    scores.set(container, current);
    const document = new DOMParser().parseFromString(xml, "application/xml");
    if (document.documentElement.localName !== "score-partwise" || document.querySelector("parsererror")) {
        throw new Error("The score could not be parsed.");
    }
    const score = new window.opensheetmusicdisplay.OpenSheetMusicDisplay(container, {
        backend: "svg",
        autoResize: false,
        drawTitle: false,
        drawSubtitle: false,
        drawComposer: false,
        drawCredits: false,
        drawPartNames: false,
        drawingParameters: "compacttight",
    });
    await score.load(document);
    // Another score can take over while this one loads.
    if (!container.isConnected || scores.get(container) !== current) return;
    let width = -1;
    let ink;
    let rectangle;
    const highlight = () => {
        rectangle?.remove();
        rectangle = undefined;
        const staves = score.GraphicSheet?.MeasureList[current.measure]?.filter(Boolean);
        const svg = container.querySelector("svg");
        if (!staves?.length || !svg) return;
        // OSMD uses staff units of ten SVG units in its VexFlow backend.
        const boxes = staves.map(staff => staff.PositionAndShape);
        const left = Math.min(...boxes.map(box => box.AbsolutePosition.x + Math.min(0, box.BorderLeft)));
        const right = Math.max(...boxes.map(box => box.AbsolutePosition.x + box.BorderRight));
        const top = Math.min(...boxes.map(box => box.AbsolutePosition.y - 1));
        const bottom = Math.max(...boxes.map(box => box.AbsolutePosition.y + 5));
        if (![left, right, top, bottom].every(Number.isFinite) || right <= left || bottom <= top) return;
        const scale = 10 * score.Zoom;
        rectangle = svg.ownerDocument.createElementNS(svg.namespaceURI, "rect");
        rectangle.classList.add("reference-measure-highlight");
        rectangle.setAttribute("x", left * scale);
        rectangle.setAttribute("y", top * scale);
        rectangle.setAttribute("width", (right - left) * scale);
        rectangle.setAttribute("height", (bottom - top) * scale);
        rectangle.setAttribute("aria-hidden", "true");
        svg.prepend(rectangle);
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
            highlight();
        }
    };
    const resize = new ResizeObserver(draw);
    draw();
    Object.assign(current, { draw, resize, highlight });
    resize.observe(container);
}
