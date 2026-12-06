// The engine processes started ahead of the first view (docs/webd.md, "Warm start").
//
// webd opens with every session, but WebKit starts a NetworkProcess and a WebProcess only for a view: the
// first window of LazyWeb (or Mail, or Docs) waited for both programs to be loaded (about 78 MB each, read
// whole into RAM) and to come up, about 1.3 s of a 2 s start on one CPU, against 0.2 s for the start page
// itself. A few seconds after webd's run loop turns, once the session's own programs have started, this
// launches both: the NetworkProcess (one for every data store on this port) and one prewarmed WebProcess,
// which WebKit gives to the first page that needs a process (WebProcessPool::tryTakePrewarmedProcess) and
// then binds to that page's data store.
//
// What a warmed process holds is what an unwarmed one would: it is the same program under the same label
// (`app:os.lazy.webd/webprocess|networkprocess`, the manifest's [processes.*]), started by the same launcher
// with the environment webd fixed at start (fixChildrenEnvironment). The WebProcess has no page and no data
// store until a view takes it, and only one view's client ever gets it: it is never shared between clients.
// Nothing is warmed again once it is taken (WebKit's automatic prewarming stays off, engine.cpp): one idle
// WebProcess for the session's first view, not one held for ever. A view made before the delay ends makes
// the warm-up moot, and it is skipped, as it is once the host is stopping. WebKit refuses the prewarmed
// process to a page whose JavaScript feature flags are not the defaults (none of webd's views today): that
// page launches its own and the warmed one stays idle until the session ends.
//
// Markers: WARM:SKIP:<why>, or WARM:NETWORK and WARM:WEB (the launcher's PROCESS:LAUNCH lines follow).

#include <WebKit/WKContextPrivate.h>
#include <WebKit/WKWebsiteDataStoreRef.h>

#include <atomic>
#include <errno.h>
#include <pthread.h>
#include <time.h>

#include "engine.h"
#include "warm.h"

namespace webkitapp {
namespace webd {

namespace {

// Kept for the life of the process: its NetworkProcess session is what started the shared process, and a data
// store is never released on this port while its session is open (profile.cpp, keptProfiles).
WKWebsiteDataStoreRef warmStore { nullptr };
// The host is stopping (cancelWarm): set from the service's thread, read on WebKit's main thread.
std::atomic<bool> cancelled { false };

void warmNow()
{
    if (cancelled) {
        say("WARM:SKIP:quit");
        return;
    }
    // A host that serves light views only (no children's folder) decides the children's environment at its
    // first profile (profile.cpp): a process started before that would inherit the wrong one.
    if (!H.environmentFixed) {
        say("WARM:SKIP:environment");
        return;
    }
    // A view started its processes already (its own, at once): nothing left to win.
    if (H.nextView != 1) {
        say("WARM:SKIP:view");
        return;
    }
    // The shared NetworkProcess: asking a store for its id launches it (WebsiteDataStore::networkProcess). An
    // in-memory store keeps nothing and names no directory.
    warmStore = WKWebsiteDataStoreCreateNonPersistentDataStore();
    WKWebsiteDataStoreGetNetworkProcessIdentifier(warmStore);
    say("WARM:NETWORK");
    WKContextWarmInitialProcess(H.context);
    say("WARM:WEB");
}

void* waitThenWarm(void* context)
{
    const long delayMs = reinterpret_cast<long>(context);
    timespec delay { delayMs / 1000, (delayMs % 1000) * 1000000L };
    // One sleep, not a poll (a signal only shortens it to what is left): the thread ends after it.
    while (nanosleep(&delay, &delay) != 0 && errno == EINTR) { }
    onMain(warmNow);
    return nullptr;
}

} // namespace

void warmAfter(long delayMs)
{
    pthread_attr_t attributes;
    pthread_attr_init(&attributes);
    pthread_attr_setdetachstate(&attributes, PTHREAD_CREATE_DETACHED);
    // The thread only sleeps and queues a task: the smallest stack does.
    pthread_attr_setstacksize(&attributes, 64u << 10);
    pthread_t thread;
    if (pthread_create(&thread, &attributes, waitThenWarm, reinterpret_cast<void*>(delayMs)) != 0)
        say("WARM:SKIP:thread");
    pthread_attr_destroy(&attributes);
}

void cancelWarm()
{
    cancelled = true;
}

} // namespace webd
} // namespace webkitapp
