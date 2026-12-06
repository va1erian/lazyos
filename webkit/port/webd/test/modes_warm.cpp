// warm and warmlight: the engine's processes started ahead of the first view (webkit/port/webd/warm.cpp). The
// warm-up launches one NetworkProcess and one prewarmed WebProcess; the first view, full (warm) or light
// (warmlight), paints its page in them, so no other process is launched; a warm-up asked for once a view
// exists is skipped and launches nothing. The run's end (main.cpp) checks that no process is left behind,
// the warmed ones included.

#include "support.h"

#include <unistd.h>

#include "warm.h"

namespace webdtest {

namespace {

std::string describe(const Processes& p)
{
    return "web launches=" + std::to_string(p.webLaunches) + ", network launches=" + std::to_string(p.networkLaunches);
}

// The warm-up, at once: both processes launched, and nothing else yet.
std::string warmUp()
{
    if (processes().webLaunches != 0 || processes().networkLaunches != 0)
        return "a process ran before the warm-up: " + describe(processes());
    webkitapp::webd::warmAfter(0);
    if (!waitSaid("WARM:WEB", 30000))
        return "the warm-up did not run (no WARM:WEB)";
    if (!waitProcesses([](const Processes& p) { return p.webLaunches >= 1 && p.networkLaunches >= 1; }, 60000))
        return "the warm-up did not launch both processes: " + describe(processes());
    note("WARM:launched:%s", describe(processes()).c_str());
    return "";
}

// After the first view painted: still one process of each kind, and a second warm-up changes nothing.
std::string tookWarmed()
{
    const Processes after = processes();
    note("WARM:after the first view:%s", describe(after).c_str());
    if (after.webLaunches != 1)
        return "the first view did not take the prewarmed web process: " + describe(after);
    if (after.networkLaunches != 1)
        return "the first view did not use the warmed network process: " + describe(after);
    webkitapp::webd::warmAfter(0);
    if (!waitSaid("WARM:SKIP:view", 30000))
        return "a warm-up with a view made was not skipped";
    // Anything it wrongly launched is counted within this (the launcher reports a fork at once).
    usleep(1000 * 1000);
    if (processes().webLaunches != 1 || processes().networkLaunches != 1)
        return "the skipped warm-up launched a process: " + describe(processes());
    return "";
}

} // namespace

std::string modeWarm()
{
    std::string why = warmUp();
    if (!why.empty())
        return why;
    setAnswers(Answers {});
    FullOptions options;
    options.memoryOnly = 1;
    options.group = 3;
    const uint64_t view = createFull(options);
    loadHtml(view, page("W", "#00f"));
    if (!waitView(view, [](const ViewFacts& f) { return shows(f, "W", 'b', 1); }, 60000))
        return "the full view did not paint its page: " + describeFull(facts(view));
    if (!(why = tookWarmed()).empty())
        return why;
    destroy(view);
    return "";
}

std::string modeWarmLight()
{
    std::string why = warmUp();
    if (!why.empty())
        return why;
    Options options;
    options.group = 4;
    options.width = 200;
    options.height = 120;
    const uint64_t view = create(options);
    loadHtml(view, page("L", "#0a0"));
    if (!waitView(view, [](const ViewFacts& f) { return shows(f, "L", 'g', 1); }, 60000))
        return "the light view did not paint its page (title '" + facts(view).title + "')";
    if (!(why = tookWarmed()).empty())
        return why;
    destroy(view);
    return "";
}

} // namespace webdtest
