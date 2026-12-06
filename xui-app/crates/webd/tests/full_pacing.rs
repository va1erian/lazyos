//! `SetFrameInterval`: the app tells webd its screen's refresh interval, and the engine paints a view
//! in use at that rate (docs/perf/sweep-2026-12-06/web.md, finding 4).

#![cfg(not(feature = "host"))]

mod support;

use support::full::{browser, data_only, Fx, Via};
use support::origin;
use xui_webd::fabric::errno::*;
use xui_webd::limits::{FRAME_INTERVAL_MAX_US, FRAME_INTERVAL_MIN_US};
use xui_webd::recording::Call as EngineCall;

#[test]
fn the_frame_interval_reaches_the_engine_clamped_and_only_for_the_callers_view() {
    // Why: an app may only set the paint clock of its own views, and whatever it asks for, WebKit's
    // thread paints no faster than 120 Hz nor slower than before; 0 is the engine's default again.
    let mut fx = Fx::new("pacing");
    let (app, other) = (origin(7), origin(8));
    let (view, _) = fx.view(app, Via::Browser, browser(), 4, 4);
    let (data, _) = fx.view(app, Via::View, data_only(), 4, 4);
    fx.engine.take();
    for (asked, given) in [
        (16_667, 16_667),
        (6_944, FRAME_INTERVAL_MIN_US),
        (1, FRAME_INTERVAL_MIN_US),
        (100_000, FRAME_INTERVAL_MAX_US),
        (u32::MAX, FRAME_INTERVAL_MAX_US),
        (0, 0),
    ] {
        fx.set_frame_interval(app, view, asked).unwrap();
        assert_eq!(
            fx.engine.take(),
            vec![EngineCall::FrameInterval(view, given)],
            "{asked}"
        );
    }
    // Any scope may pace its own view.
    fx.set_frame_interval(app, data, 16_667).unwrap();
    assert_eq!(
        fx.engine.take(),
        vec![EngineCall::FrameInterval(data, 16_667)]
    );
    assert_eq!(fx.set_frame_interval(other, view, 16_667), Err(ENOENT));
    assert_eq!(fx.set_frame_interval(app, 999, 16_667), Err(ENOENT));
    assert!(fx
        .call(
            app,
            messenger_generated::os_lazy_webd_view_v1::METHOD_SETFRAMEINTERVAL,
            vec![7]
        )
        .is_err());
    assert!(
        fx.engine.take().is_empty(),
        "a refused call reached the engine"
    );
}
