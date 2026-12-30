const scoreDraws = new WeakMap();

export function refreshScoreTheme(container) {
    scoreDraws.get(container)?.();
}

// The validated, inline MusicXML is parsed as XML and never inserted as HTML.
export async function renderScore(container, xml) {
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
    if (!container.isConnected) return;
    let width = -1;
    let ink;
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
        }
    };
    const resize = new ResizeObserver(draw);
    draw();
    scoreDraws.set(container, draw);
    resize.observe(container);
    return () => resize.disconnect();
}
