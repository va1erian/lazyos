// A view's paint clock (paint.cpp): WKRunLoop has no timer, so a thread waits for the next paint's due
// time and then runs `fire(id)` (which posts the paint to the main thread). A view has one, started the
// first time a paint has to wait and ended with the view. The wait is a timed condition on
// CLOCK_MONOTONIC, not a sleep: a paint that becomes due sooner (the person started typing or scrolling)
// moves the deadline forward and wakes it, and the kernel's deadline timer ends the wait when it is due
// instead of at the next 10 ms tick (docs/perf/sweep-2026-12-06/web.md, finding 4).

#pragma once

#include <pthread.h>

namespace webkitapp {

class Pacer {
public:
    Pacer(int id, void (*fire)(int));
    ~Pacer(); // stops and joins the thread
    Pacer(const Pacer&) = delete;
    Pacer& operator=(const Pacer&) = delete;

    // The paint is due at `dueUs` (monotonicUs's clock); false when no thread could be started (paint now).
    bool at(long long dueUs);
    // A paint waiting here is due at `dueUs` if that is sooner. A paint already handed to `fire` (none
    // waits) is left alone: moving it would paint twice.
    void bringForward(long long dueUs);

private:
    static void* run(void* self);

    const int m_id;
    void (*const m_fire)(int);
    pthread_mutex_t m_mutex = PTHREAD_MUTEX_INITIALIZER;
    pthread_cond_t m_cond;
    // When the waiting paint is due; -1: no paint waits here.
    long long m_deadlineUs { -1 };
    bool m_started { false };
    bool m_stopping { false };
    pthread_t m_thread { };
};

// CLOCK_MONOTONIC in microseconds.
long long monotonicUs();

} // namespace webkitapp
