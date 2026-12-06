// The engine processes started ahead of the first view (warm.cpp).
#pragma once

namespace webkitapp {
namespace webd {

// From any thread, once, after the host has started: in `delayMs`, on WebKit's main thread, start the
// NetworkProcess and one prewarmed WebProcess unless a view has started them already.
void warmAfter(long delayMs);

// From any thread: a warm-up that has not run yet will not (the host is stopping).
void cancelWarm();

} // namespace webd
} // namespace webkitapp
