// Painting the page into a bitmap for the view's owner (docs/webkit-port-plan.md; docs/lazyweb.md).
//
// One CPU runs the page's process, this one, the window and the compositor, so nothing here overlaps
// with anything else: every pass over the frame is paid for by whoever is scrolling
// (docs/lazyweb-performance-plan.md, H1). The classic drawing area reports what changed, so only
// that is painted, converted and handed on, and paints are spaced so that the page's process gets the
// CPU back between them.
//
// What changed comes from the page's updates (WKPageSetUpdateCallback, patch 0024): the area that
// scrolled, by how much, and the rectangles repainted. WebKit moved its backing store itself and the
// web process painted only the rows the scroll exposed; this file does not copy the rest again. The
// view's sink keeps the updates between two paints in the form a paint needs (for the window: damage.rs,
// one scroll and a few rectangles, or "all of it"), and the paint hands it the same: the owner moves
// the picture it has and lays the rectangles over it (ViewSink::frameDelta). A load, a resize, a page
// process that came back and anything the rules cannot tell as a scroll and rectangles is a whole
// frame (ViewSink::frame), as every paint used to be.
//
// WebKit paints into `paint.target`, BGRA as Skia makes it. An owner that converts where the pixels land
// (webd: straight into the client's slot, ViewSink::frameBgra and frameDeltaBgra) is handed that bitmap
// itself, so a whole frame is read once on its way to the client (docs/perf/sweep-2026-12-06/web.md,
// finding 2). Any other owner gets opaque RGBA converted into `View::pixels`, made only for such an owner;
// only the rectangles of a delta are read from it, so it need not scroll with the picture. Everything a
// view paints with lives in its PaintState, so any number of views paint independently.
//
// In an image built with the UI probe, `<profile>/paint-mode` (a file; absent means "fast:33") picks
// the path, for comparing them in one image: "legacy" paints and converts the whole view on every
// report, as this file used to, and "fast:<ms>" is the damage path with at least <ms> between the
// starts of two paints. (The profile folder is one the sandboxed NetworkProcess may write, so a
// shipped browser does not read it.)
//
// Once a second, while anything is painted (the last partial second of a burst is printed when the next
// event arrives, not before), the UI process prints
//   INFO:PAINT:mode=<m>:n=<paints>:needs=<reports>:px=<painted>:clear|wk|swz|post=<us, summed>:
//              avg|max=<us per paint>:lat=<longest us from a report to the paint that took it>:
//              wheel=<window calls>:mouse=<events>:w2d=<us, average/longest, wheel to first report;
//                not across a commit, and for turns answered without the main frame moving only a
//                report within kSettledReportUs of the answer (a box's repaint, not a caret blink)>:
//              full=<whole frames>:delta=<deltas>:scroll=<deltas that moved the picture>:
//              checks=<comparisons with a whole paint>:bad=<those that differed> (probe images):
//              wkcalls=<WKPagePaint calls>:wkmax=<the longest, us>:bands=<overscan bands handed on>
// and, next to it, INFO:WKPAINT:calls|total|wrap|endprint|area|snapshot|draw|whole=<us, summed over the second>:
// what a WKPagePaint costs inside the page's process (patches 0025 and 0026). **The `wk` above is wall
// time around the call and includes whatever else the one CPU ran meanwhile (the window, the compositor):
// the call itself was measured at about 60 us. Read CPU per frame from PERF:CPU, not from the stages.**
// (the numbers the plan's P0 asks for; the window's own time is not in it). The counters are per view.

#include <WebKit/WKGeometry.h>
#include <WebKit/WKPage.h>
#include <WebKit/WKPagePrivate.h>
#include <WebKit/WKPagePrivatePlayStation.h>
#include <WebKit/WKRunLoop.h>
#include <WebKit/WKType.h>

#include <algorithm>
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "engine.h"
#include "lazyos_ui.h"

namespace webkitapp {

namespace {

long long nowUs()
{
    timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000000LL + now.tv_nsec / 1000;
}

// ---- which path ------------------------------------------------------------------------

struct Mode {
    bool legacy { false };
    // The gap between two paints when the person is not using the view (webd's default), and whether a
    // probe image fixed it (paint-mode file): a fixed gap ignores the owner's frame interval.
    long long minIntervalUs { 33000 };
    bool fixed { false };
    // Probe images keep the picture the owner should have and compare it with a whole paint now
    // and then (see "the check" below).
    bool verify { false };
};

const Mode& mode()
{
    static const Mode chosen = [] {
        Mode m;
        m.verify = harness();
        const char* profile = getenv("LAZYOS_WEBKIT_PROFILE");
        if (!harness() || !profile || !*profile)
            return m;
        std::string path(profile);
        path += "/paint-mode";
        FILE* file = fopen(path.c_str(), "r");
        if (!file)
            return m;
        char text[32] = { 0 };
        if (fgets(text, sizeof(text), file)) {
            if (!strncmp(text, "legacy", 6)) {
                m.legacy = true;
                m.fixed = true;
                m.minIntervalUs = 0;
            } else if (!strncmp(text, "fast:", 5)) {
                m.fixed = true;
                m.minIntervalUs = std::max(0L, std::min(1000L, atol(text + 5))) * 1000LL;
            }
        }
        fclose(file);
        return m;
    }();
    return chosen;
}

// ---- damage ----------------------------------------------------------------------------

// A rectangle of the view, x0..x1 by y0..y1.
struct Damage {
    int x0 { 0 }, y0 { 0 }, x1 { 0 }, y1 { 0 };
    bool empty() const { return x1 <= x0 || y1 <= y0; }
};

// What changed is kept by the sink (ViewSink::paint*); this is only what a paint needs of its own.
struct Painting {
    long long lastStartUs { 0 };
    // When the first report since the last paint arrived (0: none is waiting).
    long long pendingSinceUs { 0 };
    // The size of both bitmaps: compared by width and height, never by byte count (1000x450 and
    // 900x500 are the same number of bytes).
    int width { 0 }, height { 0 };
    // What WebKit paints into: BGRA, premultiplied, as Skia's N32 is on this target.
    std::vector<uint8_t> target;
};

// ---- counters --------------------------------------------------------------------------

struct Stats {
    long long windowStartUs { 0 };
    long paints { 0 }, needs { 0 }, wheels { 0 }, mice { 0 };
    long fulls { 0 }, deltas { 0 }, scrolls { 0 }, checks { 0 }, bad { 0 }, wkCalls { 0 }, bands { 0 };
    long long wkMaxUs { 0 };
    long long pixels { 0 };
    long long clearUs { 0 }, paintUs { 0 }, swizzleUs { 0 }, postUs { 0 }, maxUs { 0 }, totalUs { 0 };
    // Whole frames only: from the end of WebKit's paint until the owner has the frame, the conversion and the copies on
    // WebKit's thread (the `fullus=` average; the service's own copy into the slot is `WEBD:NOTE:COPY`).
    long long fullUs { 0 };
    // The check's own work (probe images only, "the check" below): its shadow copies and whole paints.
    // Counted apart from `postUs` and the total, so the stages say what a production image pays.
    long long verifyUs { 0 };
    long long maxLatencyUs { 0 };
    long long w2dSumUs { 0 }, w2dMaxUs { 0 };
    long w2dCount { 0 };
};
// A turn of the wheel that no report has answered for this long is forgotten, not charged to whatever
// damage comes next.
constexpr long long kWheelAnswerUs = 500000;
// Turns answered without the main frame moving: a report this soon after the answer is the repaint of a
// box they scrolled; a later one is unrelated damage (wheelSettled).
constexpr long long kSettledReportUs = 100000;

// WKPagePaint's own time, as the page's process counts it (patch 0025), at the last report (the
// counters are the process's, not a view's).
unsigned long long lastWk[8];

// ---- the check -------------------------------------------------------------------------------
//
// A delta is only right if WebKit's updates mean what the owner's rules take them to mean (which way
// an offset points, that the rows a scroll exposes are among the repainted rectangles). The host tests
// hold that against a model read from WebKit's source; this holds it against the engine. In a probe
// image the paint keeps `shadow.picture`, what the owner should show: the whole frame as sent, then
// each delta applied the way the owner applies it. Every few deltas a whole paint of the view is
// taken from the backing store and the two are compared; a difference is a FAIL line (a harness
// fails on it), and the next paint is a whole one, which heals the picture. The cost is a whole
// paint now and then and is kept out of the INFO:PAINT stage times.
struct Shadow {
    std::vector<uint8_t> picture;
    std::vector<uint8_t> whole;     // a whole paint, BGRA
    std::vector<uint8_t> converted; // ... and as the owner gets it
    long deltasSinceCheck { 0 };
};
constexpr long kCheckEvery = 30;

// The main frame's scroll offset (patch 0028): the newest the page's process told, and the one in force at
// the newest update, which is the offset the backing store's pixels were painted at (the page's process
// sends the offset before the update that repaints for it, on the same connection). `atBottom`: the page
// could not scroll further down from the painted offset (WebKit's pinned state, which the page's process
// also sends before the update), so the owner must not show its picture ahead downward.
struct ScrollOffset {
    int x { 0 };
    int y { 0 };
    bool atBottom { false };
};

// WKRunLoop has no timer, so a thread waits for the paint's due time and posts it; a view has one,
// started the first time a paint has to wait, and ended when the view is destroyed (releasePaint). The
// wait is a timed condition on CLOCK_MONOTONIC, not a sleep: a paint that becomes due sooner (the person
// started typing or scrolling) moves the deadline forward and wakes it (the kernel's deadline timer
// ends the wait when due, not at the next 10 ms tick).
struct Pacer {
    Pacer()
    {
        pthread_condattr_t attr;
        pthread_condattr_init(&attr);
        pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
        pthread_cond_init(&cond, &attr);
        pthread_condattr_destroy(&attr);
    }
    ~Pacer() { pthread_cond_destroy(&cond); }
    Pacer(const Pacer&) = delete;
    Pacer& operator=(const Pacer&) = delete;

    pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
    pthread_cond_t cond;
    // When the waiting paint is due (nowUs's clock); -1: no paint waits here.
    long long deadlineUs { -1 };
    bool started { false };
    bool stopping { false };
    pthread_t thread { };
};

// Input in the last half second counts as the person using the view: paints follow the screen then.
constexpr long long kInputRecentUs = 500000;

} // namespace

// Everything a view paints with.
struct PaintState {
    explicit PaintState(int view)
        : viewId(view)
    {
    }
    ~PaintState();

    const int viewId;
    Painting paint;
    Stats stats;
    // When the wheel was last turned and no report has answered it yet (0: none); whether the main
    // frame scrolled since; and when every turn was answered without that (0: not yet), after which
    // only a report within kSettledReportUs is the answer (wheelSettled).
    long long wheelTurnedUs { 0 };
    bool wheelScrolled { false };
    long long wheelAnsweredUs { 0 };
    Shadow shadow;
    ScrollOffset latestScroll, paintedScroll;
    std::vector<uint8_t> bandPixels;
    // The owner's screen refresh interval (setFrameInterval; 0: none given) and the last key, button,
    // wheel turn or pointer move (0: none yet).
    long long frameIntervalUs { 0 };
    long long lastInputUs { 0 };
    Pacer pacer;
};

namespace {

PaintState& ps(View& v)
{
    if (!v.painting)
        v.painting = std::make_unique<PaintState>(v.id);
    return *v.painting;
}

void report(View& v, long long now)
{
    PaintState& state = ps(v);
    Stats& stats = state.stats;
    if (!stats.windowStartUs)
        stats.windowStartUs = now;
    if (now - stats.windowStartUs < 1000000)
        return;
    if (stats.paints || stats.needs || stats.wheels || stats.mice || stats.bands) {
        say("INFO:PAINT:mode=%s:n=%ld:needs=%ld:px=%lld:clear=%lld:wk=%lld:swz=%lld:post=%lld:avg=%lld:max=%lld:lat=%lld:"
            "wheel=%ld:mouse=%ld:w2d=%lld/%lld:full=%ld:delta=%ld:scroll=%ld:checks=%ld:bad=%ld:wkcalls=%ld:wkmax=%lld:bands=%ld:"
            "ver=%lld:fullus=%lld",
            mode().legacy ? "legacy" : "fast", stats.paints, stats.needs, stats.pixels, stats.clearUs, stats.paintUs,
            stats.swizzleUs, stats.postUs, stats.paints ? stats.totalUs / stats.paints : 0LL, stats.maxUs,
            stats.maxLatencyUs, stats.wheels, stats.mice, stats.w2dCount ? stats.w2dSumUs / stats.w2dCount : 0LL,
            stats.w2dMaxUs, stats.fulls, stats.deltas, stats.scrolls, stats.checks, stats.bad, stats.wkCalls, stats.wkMaxUs, stats.bands,
            stats.verifyUs, stats.fulls ? stats.fullUs / stats.fulls : 0LL);
        unsigned long long wk[8] = { 0 };
        WKPageGetPaintStats(wk, 8);
        say("INFO:WKPAINT:calls=%llu:total=%llu:wrap=%llu:endprint=%llu:area=%llu:snapshot=%llu:draw=%llu:whole=%llu", wk[0] - lastWk[0],
            wk[1] - lastWk[1], wk[2] - lastWk[2], wk[3] - lastWk[3], wk[4] - lastWk[4], wk[5] - lastWk[5], wk[6] - lastWk[6], wk[7] - lastWk[7]);
        memcpy(lastWk, wk, sizeof(wk));
    }
    stats = Stats();
    stats.windowStartUs = now;
}

// ---- conversion ------------------------------------------------------------------------

// Skia's BGRA to the owner's opaque RGBA, one 32-bit load and store per pixel (a byte at a time
// was most of the cost of a repaint). `source` and `destination` have the same stride.
void convertRect(const uint8_t* source, uint8_t* destination, int stride, const Damage& r)
{
    for (int y = r.y0; y < r.y1; ++y) {
        const uint8_t* in = source + static_cast<size_t>(y) * stride + static_cast<size_t>(r.x0) * 4;
        uint8_t* out = destination + static_cast<size_t>(y) * stride + static_cast<size_t>(r.x0) * 4;
        for (int x = 0, n = r.x1 - r.x0; x < n; ++x) {
            uint32_t v;
            memcpy(&v, in + 4 * x, 4);
            v = 0xff000000u | ((v & 0xffu) << 16) | (v & 0x0000ff00u) | ((v >> 16) & 0xffu);
            memcpy(out + 4 * x, &v, 4);
        }
    }
}

// The legacy path's conversion: every byte of the frame, one at a time.
void convertBytes(const uint8_t* source, uint8_t* destination, size_t bytes)
{
    for (size_t i = 0; i < bytes; i += 4) {
        destination[i] = source[i + 2];
        destination[i + 1] = source[i + 1];
        destination[i + 2] = source[i];
        destination[i + 3] = 0xff;
    }
}

// ---- the paint -------------------------------------------------------------------------

// Rectangles a plan may hold (damage.rs MAX_RECTS).
constexpr int kMaxRects = 8;

// The area moved by (dx, dy) as the owner moves it: what was inside goes on, what it uncovers keeps
// its old pixels.
void shadowScroll(View& v, int sx, int sy, int sw, int sh, int dx, int dy)
{
    Shadow& shadow = ps(v).shadow;
    const int x0 = std::max(sx, 0), y0 = std::max(sy, 0), x1 = std::min(sx + sw, v.width), y1 = std::min(sy + sh, v.height);
    const int tx0 = std::max(x0 + dx, x0), ty0 = std::max(y0 + dy, y0), tx1 = std::min(x1 + dx, x1), ty1 = std::min(y1 + dy, y1);
    if (tx1 <= tx0 || ty1 <= ty0)
        return;
    const size_t stride = static_cast<size_t>(v.width) * 4;
    const size_t rowBytes = static_cast<size_t>(tx1 - tx0) * 4;
    for (int i = 0; i < ty1 - ty0; ++i) {
        const int row = dy > 0 ? ty1 - ty0 - 1 - i : i;
        memmove(shadow.picture.data() + static_cast<size_t>(ty0 + row) * stride + static_cast<size_t>(tx0) * 4,
            shadow.picture.data() + static_cast<size_t>(ty0 + row - dy) * stride + static_cast<size_t>(tx0 - dx) * 4, rowBytes);
    }
}

// The rectangle as the owner got it, converted again from what WebKit painted (the owner may never have
// had an RGBA copy of it here).
void shadowRect(View& v, const Damage& r)
{
    convertRect(ps(v).paint.target.data(), ps(v).shadow.picture.data(), v.width * 4, r);
}

// The bitmap an owner without ViewSink::frameBgra gets, made the first time one needs it (white, as the
// page's uncovered parts are).
std::vector<uint8_t>& ownerPixels(View& v, size_t bytes)
{
    if (v.pixels.size() != bytes)
        v.pixels.assign(bytes, 0xff);
    return v.pixels;
}

// A whole paint against the shadow; true when they agree.
bool shadowAgrees(View& v)
{
    PaintState& state = ps(v);
    Shadow& shadow = state.shadow;
    const size_t bytes = static_cast<size_t>(v.width) * v.height * 4;
    shadow.whole.assign(bytes, 0xff);
    shadow.converted.assign(bytes, 0xff);
    WKPagePaint(v.page, shadow.whole.data(), WKSizeMake(v.width, v.height), WKRectMake(0, 0, v.width, v.height));
    convertRect(shadow.whole.data(), shadow.converted.data(), v.width * 4, Damage { 0, 0, v.width, v.height });
    ++state.stats.checks;
    if (shadow.converted == shadow.picture)
        return true;
    long differing = 0;
    int firstX = -1, firstY = -1;
    for (size_t i = 0; i < bytes; i += 4) {
        if (memcmp(shadow.converted.data() + i, shadow.picture.data() + i, 4)) {
            if (!differing) {
                firstX = static_cast<int>((i / 4) % v.width);
                firstY = static_cast<int>((i / 4) / v.width);
            }
            ++differing;
        }
    }
    ++state.stats.bad;
    say("FAIL:PAINT:MISMATCH:pixels=%ld:first=%d,%d:view=%dx%d", differing, firstX, firstY, v.width, v.height);
    return false;
}

void requestPaint(View& v, long long now);

// The run loop's task for a paint: the context is the view's id (the view may be gone by now).
void paintNow(void* context)
{
    View* viewPointer = viewById(static_cast<int>(reinterpret_cast<intptr_t>(context)));
    if (!viewPointer)
        return;
    View& v = *viewPointer;
    PaintState& state = ps(v);
    Painting& paint = state.paint;
    Stats& stats = state.stats;
    v.paintScheduled = false;
    if (!v.page || v.width <= 0 || v.height <= 0)
        return;
    const bool legacy = mode().legacy;
    const long long t0 = nowUs();
    const size_t bytes = static_cast<size_t>(v.width) * v.height * 4;

    int scroll[6] = { 0 };
    int rects[kMaxRects * 4] = { 0 };
    int count = 0;
    int plan = v.sink->paintPlan(scroll, rects, kMaxRects, &count);
    if (legacy && plan != ViewSink::kPaintNothing)
        plan = ViewSink::kPaintFull;
    if (paint.width != v.width || paint.height != v.height || paint.target.size() != bytes) {
        // A new size: the bitmap starts white (what the page does not cover is white, never
        // see-through), once and not on every paint, and the owner gets the whole of it.
        paint.target.assign(bytes, 0xff);
        std::vector<uint8_t>().swap(v.pixels);
        paint.width = v.width;
        paint.height = v.height;
        plan = ViewSink::kPaintFull;
    }
    const long long pendingSince = paint.pendingSinceUs;
    paint.pendingSinceUs = 0;
    if (plan == ViewSink::kPaintNothing)
        return;
    paint.lastStartUs = t0;
    // The offset these pixels were painted at goes with them (the owner shows the picture ahead of it).
    v.sink->scrollOffset(state.paintedScroll.x, state.paintedScroll.y, state.paintedScroll.atBottom);

    long long painted = 0;
    long long t1 = t0, t2 = t0, t3 = t0;
    long long verifyUs = 0;
    bool refused = false;
    bool verifyDue = false;
    if (plan == ViewSink::kPaintFull) {
        const Damage whole { 0, 0, v.width, v.height };
        if (legacy)
            memset(paint.target.data(), 0xff, bytes);
        t1 = nowUs();
        WKPagePaint(v.page, paint.target.data(), WKSizeMake(v.width, v.height),
            WKRectMake(0, 0, v.width, v.height));
        t2 = nowUs();
        ++stats.wkCalls;
        stats.wkMaxUs = std::max(stats.wkMaxUs, t2 - t1);
        // An owner that converts where the pixels land takes the bitmap as it is (the stage `swz` is then
        // that conversion into the client's slot, and `post` nearly nothing).
        const bool direct = v.sink->frameBgra(paint.target.data(), static_cast<size_t>(v.width) * 4, v.width, v.height);
        if (direct) {
            t3 = nowUs();
        } else {
            std::vector<uint8_t>& pixels = ownerPixels(v, bytes);
            if (legacy)
                convertBytes(paint.target.data(), pixels.data(), bytes);
            else
                convertRect(paint.target.data(), pixels.data(), v.width * 4, whole);
            t3 = nowUs();
            v.sink->frame(pixels.data(), v.width, v.height);
        }
        stats.fullUs += nowUs() - t2;
        painted = static_cast<long long>(v.width) * v.height;
        ++stats.fulls;
        if (mode().verify) {
            const long long a = nowUs();
            state.shadow.picture.resize(bytes);
            convertRect(paint.target.data(), state.shadow.picture.data(), v.width * 4, whole);
            state.shadow.deltasSinceCheck = 0;
            verifyUs += nowUs() - a;
        }
    } else {
        // The rectangles of the plan, painted from WebKit's backing store (which has already moved
        // what scrolled). An owner that converts where the pixels land reads them from that bitmap;
        // any other gets them converted into View::pixels, where they are.
        long long paintUs = 0, convertUs = 0;
        for (int i = 0; i < count; ++i) {
            const Damage r { rects[4 * i], rects[4 * i + 1], rects[4 * i] + rects[4 * i + 2], rects[4 * i + 1] + rects[4 * i + 3] };
            const long long a = nowUs();
            WKPagePaint(v.page, paint.target.data(), WKSizeMake(v.width, v.height),
                WKRectMake(r.x0, r.y0, r.x1 - r.x0, r.y1 - r.y0));
            const long long b = nowUs();
            paintUs += b - a;
            ++stats.wkCalls;
            stats.wkMaxUs = std::max(stats.wkMaxUs, b - a);
            painted += static_cast<long long>(r.x1 - r.x0) * (r.y1 - r.y0);
        }
        const bool moved = scroll[2] > 0 && scroll[3] > 0 && (scroll[4] || scroll[5]);
        const int* shift = moved ? scroll : nullptr;
        int answer = v.sink->frameDeltaBgra(paint.target.data(), static_cast<size_t>(v.width) * 4, v.width, v.height, shift, rects, count);
        if (answer < 0) {
            const long long a = nowUs();
            std::vector<uint8_t>& pixels = ownerPixels(v, bytes);
            for (int i = 0; i < count; ++i)
                convertRect(paint.target.data(), pixels.data(), v.width * 4,
                    Damage { rects[4 * i], rects[4 * i + 1], rects[4 * i] + rects[4 * i + 2], rects[4 * i + 1] + rects[4 * i + 3] });
            convertUs = nowUs() - a;
            answer = v.sink->frameDelta(pixels.data(), v.width, v.height, shift, rects, count);
        }
        t2 = t1 + paintUs;
        t3 = t2 + convertUs;
        refused = answer != 0;
        ++stats.deltas;
        if (moved)
            ++stats.scrolls;
        if (mode().verify && !refused && state.shadow.picture.size() == bytes) {
            const long long a = nowUs();
            if (moved)
                shadowScroll(v, scroll[0], scroll[1], scroll[2], scroll[3], scroll[4], scroll[5]);
            for (int i = 0; i < count; ++i)
                shadowRect(v, Damage { rects[4 * i], rects[4 * i + 1], rects[4 * i] + rects[4 * i + 2], rects[4 * i + 1] + rects[4 * i + 3] });
            verifyDue = ++state.shadow.deltasSinceCheck >= kCheckEvery || stats.checks == 0;
            verifyUs += nowUs() - a;
        }
    }
    const long long end = nowUs();
    // The stages' clock without the check's work (probe images only), which `verifyUs` counts apart.
    const long long t4 = end - verifyUs;
    if (refused) {
        // The owner has nothing to apply it to or is too far behind: the next paint is a whole one.
        v.sink->paintFull();
        requestPaint(v, end);
    }

    ++stats.paints;
    stats.pixels += painted;
    stats.clearUs += t1 - t0, stats.paintUs += t2 - t1, stats.swizzleUs += t3 - t2, stats.postUs += t4 - t3;
    stats.totalUs += t4 - t0;
    stats.verifyUs += verifyUs;
    stats.maxUs = std::max(stats.maxUs, t4 - t0);
    if (pendingSince)
        stats.maxLatencyUs = std::max(stats.maxLatencyUs, t0 - pendingSince);
    report(v, end);

    if (verifyDue) {
        state.shadow.deltasSinceCheck = 0;
        const long long a = nowUs();
        const bool agrees = shadowAgrees(v);
        stats.verifyUs += nowUs() - a;
        if (!agrees) {
            v.sink->paintFull();
            requestPaint(v, nowUs());
        }
    }

    if (v.firstPaintMs < 0 && v.committedSincePaint) {
        v.firstPaintMs = elapsedMs();
        say("INFO:TIME:firstpaint=%ld:sincecommit=%ld:sincenav=%ld", v.firstPaintMs, v.firstPaintMs - v.commitMs,
            v.firstPaintMs - v.navStartMs);
    }
}

// ---- pacing ----------------------------------------------------------------------------

void* pacerMain(void* argument)
{
    auto* state = static_cast<PaintState*>(argument);
    Pacer& pacer = state->pacer;
    pthread_mutex_lock(&pacer.mutex);
    for (;;) {
        while (pacer.deadlineUs < 0 && !pacer.stopping)
            pthread_cond_wait(&pacer.cond, &pacer.mutex);
        if (pacer.stopping)
            break;
        const long long due = pacer.deadlineUs;
        if (nowUs() < due) {
            // Woken early (a sooner deadline, or a spurious wake) or timed out: look again either way.
            timespec at { static_cast<time_t>(due / 1000000), static_cast<long>(due % 1000000) * 1000 };
            pthread_cond_timedwait(&pacer.cond, &pacer.mutex, &at);
            continue;
        }
        pacer.deadlineUs = -1;
        pthread_mutex_unlock(&pacer.mutex);
        WKRunLoopCallOnMainThread(paintNow, reinterpret_cast<void*>(static_cast<intptr_t>(state->viewId)));
        pthread_mutex_lock(&pacer.mutex);
    }
    pthread_mutex_unlock(&pacer.mutex);
    return nullptr;
}

// The paint waits in the pacer until `dueUs`; false when no thread could be started (paint now).
bool paintAt(PaintState& state, long long dueUs)
{
    Pacer& pacer = state.pacer;
    if (!pacer.started) {
        if (pthread_create(&pacer.thread, nullptr, pacerMain, &state) != 0)
            return false;
        pacer.started = true;
    }
    pthread_mutex_lock(&pacer.mutex);
    pacer.deadlineUs = dueUs;
    pthread_cond_signal(&pacer.cond);
    pthread_mutex_unlock(&pacer.mutex);
    return true;
}

// A paint waiting in the pacer is due at `dueUs` if that is sooner. A paint already posted to the run
// loop (no deadline) is left alone: moving it would paint twice.
void bringForward(PaintState& state, long long dueUs)
{
    Pacer& pacer = state.pacer;
    if (!pacer.started)
        return;
    pthread_mutex_lock(&pacer.mutex);
    if (pacer.deadlineUs >= 0 && dueUs < pacer.deadlineUs) {
        pacer.deadlineUs = dueUs;
        pthread_cond_signal(&pacer.cond);
    }
    pthread_mutex_unlock(&pacer.mutex);
}

// The gap between two paints now: the screen's refresh interval while the person uses the view, webd's
// default (33 ms) otherwise, and whatever a probe image fixed.
long long intervalUs(const PaintState& state, long long now)
{
    if (mode().fixed || !state.frameIntervalUs || !state.lastInputUs)
        return mode().minIntervalUs;
    return now - state.lastInputUs < kInputRecentUs ? state.frameIntervalUs : mode().minIntervalUs;
}

// A paint will run, now or when due; one at a time, however many reports arrive meanwhile.
void requestPaint(View& v, long long now)
{
    PaintState& state = ps(v);
    if (!state.paint.pendingSinceUs)
        state.paint.pendingSinceUs = now;
    const long long due = state.paint.lastStartUs + intervalUs(state, now);
    if (v.paintScheduled) {
        bringForward(state, due);
        return;
    }
    v.paintScheduled = true;
    if (due <= now || !paintAt(state, due))
        WKRunLoopCallOnMainThread(paintNow, reinterpret_cast<void*>(static_cast<intptr_t>(v.id)));
}

// A report arrived (a rectangle needs display, or an update): counted, and a paint is on its way.
void noteReport(View& v, long long now)
{
    PaintState& state = ps(v);
    report(v, now); // a window that ended is printed before this event is counted
    ++state.stats.needs;
    if (state.wheelTurnedUs) {
        const long long latency = now - state.wheelTurnedUs;
        const bool unrelated = state.wheelAnsweredUs && now - state.wheelAnsweredUs > kSettledReportUs;
        state.wheelTurnedUs = 0;
        state.wheelAnsweredUs = 0;
        if (latency <= kWheelAnswerUs && !unrelated) {
            state.stats.w2dSumUs += latency, ++state.stats.w2dCount;
            state.stats.w2dMaxUs = std::max(state.stats.w2dMaxUs, latency);
        }
    }
    requestPaint(v, now);
}

// WebKit keeps the three page callbacks below in process-wide statics (patches 0024, 0028 and 0030: one
// callback and one context, whichever page registered last), so none of them can name its view through
// the context: they find it by the page they are called for.
void pageScrolled(WKPageRef page, int x, int y, void*)
{
    if (View* v = viewOfPage(page)) {
        PaintState& state = ps(*v);
        if (state.latestScroll.x != x || state.latestScroll.y != y)
            state.wheelScrolled = true;
        state.latestScroll = { x, y };
    }
}

// An update from the page's process (WKPageSetUpdateCallback): what scrolled and what was repainted.
void pageUpdated(WKPageRef page, WKRect scrollRect, WKSize scrollOffset, const WKRect* updateRects, size_t count, void*)
{
    View* viewPointer = viewOfPage(page);
    if (!viewPointer)
        return;
    View& v = *viewPointer;
    PaintState& state = ps(v);
    state.paintedScroll = state.latestScroll;
    state.paintedScroll.atBottom = WKPageIsPinnedToBottomSide(page);
    int ints[64 * 4];
    int n = 0;
    for (size_t i = 0; i < count && n < 64; ++i, ++n) {
        const WKRect& r = updateRects[i];
        const int x0 = static_cast<int>(floor(r.origin.x)), y0 = static_cast<int>(floor(r.origin.y));
        const int x1 = static_cast<int>(ceil(r.origin.x + r.size.width)), y1 = static_cast<int>(ceil(r.origin.y + r.size.height));
        ints[4 * n] = x0, ints[4 * n + 1] = y0, ints[4 * n + 2] = x1 - x0, ints[4 * n + 3] = y1 - y0;
    }
    if (count > static_cast<size_t>(n)) {
        // More rectangles than a plan can hold: say all of it.
        v.sink->paintFull();
    } else {
        v.sink->paintUpdate(static_cast<int>(floor(scrollRect.origin.x)), static_cast<int>(floor(scrollRect.origin.y)),
            static_cast<int>(ceil(scrollRect.size.width)), static_cast<int>(ceil(scrollRect.size.height)),
            static_cast<int>(scrollOffset.width), static_cast<int>(scrollOffset.height), ints, n);
    }
    noteReport(v, nowUs());
}

// An overscan band (WKPageSetBandCallback, patch 0030): rows of the page outside the view, BGRA as Skia
// paints, converted and handed to the owner as they are. Only bands as wide as the view are kept, and
// none taller than the web process paints them (patch 0030 paints at most 1024 rows at a time): the
// pixels come from another process, whose word alone must not size this one's copies.
constexpr int kMaxBandRows = 1024;

void bandPainted(WKPageRef page, WKRect documentRect, const unsigned char* pixels, size_t stride, void*)
{
    View* viewPointer = viewOfPage(page);
    if (!viewPointer)
        return;
    View& v = *viewPointer;
    PaintState& state = ps(v);
    const int x = static_cast<int>(documentRect.origin.x), y = static_cast<int>(documentRect.origin.y);
    const int width = static_cast<int>(documentRect.size.width), height = static_cast<int>(documentRect.size.height);
    if (!pixels || width != v.width || height <= 0 || height > kMaxBandRows || stride < static_cast<size_t>(width) * 4)
        return;
    const size_t rowBytes = static_cast<size_t>(width) * 4;
    state.bandPixels.resize(rowBytes * height);
    for (int row = 0; row < height; ++row) {
        const uint8_t* in = pixels + static_cast<size_t>(row) * stride;
        uint8_t* out = state.bandPixels.data() + static_cast<size_t>(row) * rowBytes;
        convertRect(in, out, static_cast<int>(rowBytes), Damage { 0, 0, width, 1 });
    }
    v.sink->band(x, y, width, height, state.bandPixels.data());
    ++state.stats.bands;
}

} // namespace

PaintState::~PaintState()
{
    if (pacer.started) {
        pthread_mutex_lock(&pacer.mutex);
        pacer.stopping = true;
        pthread_cond_signal(&pacer.cond);
        pthread_mutex_unlock(&pacer.mutex);
        pthread_join(pacer.thread, nullptr);
    }
}

// Defined here, where PaintState is complete: the constructor and destructor delete one.
View::View(int id, const ViewConfig& config, ViewSink* sink)
    : id(id)
    , config(config)
    , sink(sink)
    , width(config.width)
    , height(config.height)
{
}

void releasePaint(View& v)
{
    v.painting.reset(); // ends the pacer thread
    std::vector<uint8_t>().swap(v.pixels);
}

View::~View()
{
    if (view)
        WKRelease(view);
}

void latestScroll(View& v, int& x, int& y)
{
    x = ps(v).latestScroll.x;
    y = ps(v).latestScroll.y;
}

void resetScroll(View& v)
{
    // The new document's own PageDidScroll (a restored position, an anchor) comes after the commit.
    ps(v).latestScroll = {};
    // A turn given to the old document is not answered by the new one's first paint (a load, not w2d).
    ps(v).wheelTurnedUs = 0;
    ps(v).wheelAnsweredUs = 0;
}

void wheelSettled(View& v)
{
    PaintState& state = ps(v);
    // Every turn is answered and the main frame did not move. Either the turns scrolled a box inside
    // the page, whose repaint follows at once and is the answer, or nothing moved (a short page, the
    // wheel against an edge, a cancelled event) and the next report is unrelated (a caret blink up to
    // half a second later): noteReport takes only a report that comes soon after this.
    if (state.wheelTurnedUs && !state.wheelScrolled)
        state.wheelAnsweredUs = nowUs();
}

void installPaintObserver(View& v)
{
    v.sink->paintResize(v.width, v.height);
    // Registered once for the process (see pageScrolled); the page argument is only where WebKit's
    // C API wants one. The legacy path wants WebKit's own "the whole view needs display" for any
    // update that scrolled, so it sets no update callback.
    static bool registered = false;
    if (registered)
        return;
    registered = true;
    WKPageSetScrollOffsetCallback(v.page, pageScrolled, nullptr);
    WKPageSetBandCallback(v.page, bandPainted, nullptr);
    if (!mode().legacy)
        WKPageSetUpdateCallback(v.page, pageUpdated, nullptr);
}

// A caller that names no rectangle (a load finished, the window changed size): all of it.
void schedulePaint(View& v)
{
    v.sink->paintResize(v.width, v.height);
    v.sink->paintFull();
    requestPaint(v, nowUs());
}

void viewNeedsDisplay(WKViewRef, WKRect rect, const void* clientInfo)
{
    View& v = *viewOf(clientInfo);
    PaintState& state = ps(v);
    // Without the update callback (the legacy path) this is the only notice of an update. With it, a
    // stray call between an offset message and its update must not relabel pixels that are older.
    if (mode().legacy && v.page) {
        state.paintedScroll = state.latestScroll;
        state.paintedScroll.atBottom = WKPageIsPinnedToBottomSide(v.page);
    }
    if (mode().legacy)
        v.sink->paintFull();
    else {
        const int x0 = static_cast<int>(floor(rect.origin.x)), y0 = static_cast<int>(floor(rect.origin.y));
        const int x1 = static_cast<int>(ceil(rect.origin.x + rect.size.width)), y1 = static_cast<int>(ceil(rect.origin.y + rect.size.height));
        v.sink->paintRect(x0, y0, x1 - x0, y1 - y0);
    }
    noteReport(v, nowUs());
}

void noteInput(View& v)
{
    PaintState& state = ps(v);
    const long long now = nowUs();
    state.lastInputUs = now;
    // A paint already waiting at the slower rate is due at the screen's now.
    if (v.paintScheduled)
        bringForward(state, state.paint.lastStartUs + intervalUs(state, now));
}

void setFrameInterval(View& v, int intervalUs)
{
    // webd clamped it (8.3 to 33.3 ms); anything else here is the default.
    ps(v).frameIntervalUs = intervalUs >= 1000 && intervalUs <= 1000000 ? intervalUs : 0;
}

void notePointer(View& v, bool wheel)
{
    PaintState& state = ps(v);
    const long long now = nowUs();
    report(v, now);
    noteInput(v);
    if (!wheel) {
        ++state.stats.mice;
        return;
    }
    ++state.stats.wheels;
    // The clock runs from the oldest turn not answered: a new one after the earlier turns were all
    // answered (without a move, wheelSettled) starts it again, else its answer is timed from theirs.
    if (!state.wheelTurnedUs || now - state.wheelTurnedUs > kWheelAnswerUs || state.wheelAnsweredUs) {
        state.wheelTurnedUs = now;
        state.wheelScrolled = false;
    }
    state.wheelAnsweredUs = 0;
}

// The page's process is gone: what both bitmaps hold is a page that no longer exists, and the next
// paint, whenever the new process answers, starts from white.
void invalidatePaint(View& v)
{
    PaintState& state = ps(v);
    state.paint.width = 0;
    state.paint.height = 0;
    v.sink->paintFull();
}

} // namespace webkitapp
