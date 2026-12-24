// Runs inside KWin, the window manager of KDE Plasma. It only reads, and sends what it sees to
// the program that loaded it. Plasma 5 and 6 have different names for the same things.
const LISTEN = "%LISTEN%" === "yes";

function describe(w) {
    const at = w.frameGeometry;
    return {
        id: String(w.internalId), pid: w.pid, title: String(w.caption),
        app: String(w.resourceClass),
        x: Math.round(at.x), y: Math.round(at.y),
        width: Math.round(at.width), height: Math.round(at.height),
    };
}

function isOpen(w) {
    return w && w.normalWindow !== false && !w.desktopWindow && !w.dock && !w.skipTaskbar;
}

function report() {
    const front = workspace.activeWindow !== undefined
        ? workspace.activeWindow : workspace.activeClient;
    const answer = {
        active: front && !front.desktopWindow && !front.dock ? describe(front) : null,
        open: [],
    };
    if (!LISTEN) {
        // From the bottom of the stack to the top.
        const all = Array.from(workspace.stackingOrder
            || (workspace.windowList ? workspace.windowList() : workspace.clientList()));
        answer.open = all.filter(isOpen).reverse().map(describe);
    }
    callDBus("%BUS%", "/deskwing", "io.github.deskwing", "Report", JSON.stringify(answer));
}

if (LISTEN) {
    let followed = null;
    const follow = function (w) {
        if (followed) {
            try { followed.captionChanged.disconnect(report); } catch (gone) {}
        }
        followed = w || null;
        if (followed) {
            followed.captionChanged.connect(report);
        }
        report();
    };
    (workspace.windowActivated || workspace.clientActivated).connect(follow);
    follow(workspace.activeWindow !== undefined
        ? workspace.activeWindow : workspace.activeClient);
} else {
    report();
}
