// The paint clock of a view (pace.h).

#include "pace.h"

#include <time.h>

namespace webkitapp {

long long monotonicUs()
{
    timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000000LL + now.tv_nsec / 1000;
}

Pacer::Pacer(int id, void (*fire)(int))
    : m_id(id)
    , m_fire(fire)
{
    pthread_condattr_t attr;
    pthread_condattr_init(&attr);
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
    pthread_cond_init(&m_cond, &attr);
    pthread_condattr_destroy(&attr);
}

Pacer::~Pacer()
{
    if (m_started) {
        pthread_mutex_lock(&m_mutex);
        m_stopping = true;
        pthread_cond_signal(&m_cond);
        pthread_mutex_unlock(&m_mutex);
        pthread_join(m_thread, nullptr);
    }
    pthread_cond_destroy(&m_cond);
}

void* Pacer::run(void* self)
{
    Pacer& pacer = *static_cast<Pacer*>(self);
    pthread_mutex_lock(&pacer.m_mutex);
    for (;;) {
        while (pacer.m_deadlineUs < 0 && !pacer.m_stopping)
            pthread_cond_wait(&pacer.m_cond, &pacer.m_mutex);
        if (pacer.m_stopping)
            break;
        const long long due = pacer.m_deadlineUs;
        if (monotonicUs() < due) {
            // Woken early (a sooner deadline, or a spurious wake) or timed out: look again either way.
            timespec at { static_cast<time_t>(due / 1000000), static_cast<long>(due % 1000000) * 1000 };
            pthread_cond_timedwait(&pacer.m_cond, &pacer.m_mutex, &at);
            continue;
        }
        pacer.m_deadlineUs = -1;
        pthread_mutex_unlock(&pacer.m_mutex);
        pacer.m_fire(pacer.m_id);
        pthread_mutex_lock(&pacer.m_mutex);
    }
    pthread_mutex_unlock(&pacer.m_mutex);
    return nullptr;
}

bool Pacer::at(long long dueUs)
{
    if (!m_started) {
        if (pthread_create(&m_thread, nullptr, run, this) != 0)
            return false;
        m_started = true;
    }
    pthread_mutex_lock(&m_mutex);
    m_deadlineUs = dueUs;
    pthread_cond_signal(&m_cond);
    pthread_mutex_unlock(&m_mutex);
    return true;
}

void Pacer::bringForward(long long dueUs)
{
    if (!m_started)
        return;
    pthread_mutex_lock(&m_mutex);
    if (m_deadlineUs >= 0 && dueUs < m_deadlineUs) {
        m_deadlineUs = dueUs;
        pthread_cond_signal(&m_cond);
    }
    pthread_mutex_unlock(&m_mutex);
}

} // namespace webkitapp
