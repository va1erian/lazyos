//! Taking a lent slot back (`service::canvas`): only a frame that was waiting in it is owed to the
//! client. An unused slot taken back for a delta, or a view hidden with a frame in its slot, must not
//! cost the page a whole repaint or lose that frame.

#![cfg(not(feature = "host"))]

mod support;

use messenger_generated::os_lazy_webd_view_v1 as wire;
use support::full::{data_only, FEv, Fx, Via};
use support::origin;
use xui_webd::engine::EngineEvents;
use xui_webd::events::Pixels;
use xui_webd::recording::Call as EngineCall;

fn deltas() -> wire::ViewConfig {
    wire::ViewConfig {
        deltas: true,
        ..data_only()
    }
}

fn frames_in(news: Vec<FEv>) -> Vec<(u32, bool)> {
    news.into_iter()
        .filter_map(|event| match event {
            FEv::Frame(frame) => Some((frame.slot, frame.whole)),
            _ => None,
        })
        .collect()
}

fn refreshes(calls: Vec<EngineCall>) -> usize {
    calls
        .iter()
        .filter(|call| matches!(call, EngineCall::Refresh(_)))
        .count()
}

#[test]
fn a_delta_that_needs_the_lent_slot_takes_it_back_without_asking_for_a_whole_frame() {
    // Why: during a scroll the client often holds two slots; the third, lent and unused, is taken
    // back for the next delta. Asking the engine for a whole frame then would repaint the page for
    // every such delta, the cost the lent slot exists to save.
    let mut fx = Fx::new("takeback-delta");
    let app = origin(7);
    let (view, events) = fx.view(app, Via::View, deltas(), 4, 4);
    fx.attach_frames(app, view, 4, 4);
    let pixels = vec![9u8; 64];
    fx.queue.frame(view, Pixels::Rgba(&pixels), 4, 4);
    fx.pump(0);
    // The whole frame went through the lent slot 0; slot 1 is lent now.
    assert_eq!(frames_in(fx.news(events)), vec![(0, true)]);
    assert_eq!(fx.queue.lent(view), Some(1));
    fx.engine.take();
    let delta = |fx: &mut Fx| {
        assert!(!fx
            .queue
            .frame_delta(view, Pixels::Rgba(&pixels), 4, 4, None, &[[0, 0, 1, 1]]));
    };
    delta(&mut fx);
    fx.pump(1);
    assert_eq!(frames_in(fx.news(events)), vec![(2, false)]);
    // The client still reads slots 0 and 2: the next delta takes the lent slot back.
    delta(&mut fx);
    fx.pump(2);
    assert_eq!(frames_in(fx.news(events)), vec![(1, false)]);
    assert_eq!(fx.queue.lent(view), None);
    // The client is done with the whole frame: a slot is free, and nothing is owed.
    fx.release_slot(app, view, 0).unwrap();
    fx.pump(3);
    assert_eq!(
        refreshes(fx.engine.take()),
        0,
        "an unused slot taken back owes no whole frame"
    );
}

#[test]
fn a_frame_painted_just_before_the_view_is_hidden_still_arrives() {
    // Why: the queued path delivered a frame painted before a hide; the lent slot must too, or the
    // client keeps an old picture while the engine, hidden, paints nothing to replace it.
    let mut fx = Fx::new("takeback-hide");
    let app = origin(7);
    let (view, events) = fx.view(app, Via::View, data_only(), 4, 4);
    fx.attach_frames(app, view, 4, 4);
    assert_eq!(fx.queue.lent(view), Some(0));
    fx.queue.frame(view, Pixels::Rgba(&[5u8; 64]), 4, 4);
    let body = wire::encode_set_visible_args(&wire::SetVisibleArgs {
        view,
        visible: false,
    })
    .unwrap();
    fx.call(app, wire::METHOD_SETVISIBLE, body).unwrap();
    fx.pump(0);
    assert_eq!(frames_in(fx.news(events)), vec![(0, true)]);
    assert_eq!(
        fx.queue.lent(view),
        None,
        "a hidden view is not lent another slot"
    );
}
