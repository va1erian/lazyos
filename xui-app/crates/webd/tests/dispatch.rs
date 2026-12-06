//! webd's interfaces on the generated dispatch (`service/serve.rs`): each refusal webd answered by hand
//! before still comes back with its errno and its text, in the same reply bytes; the scope rule holds;
//! a refused call keeps none of the objects it carried; a refused oneway call is answered (when it was a
//! call) but not noted.

#![cfg(not(feature = "host"))]

mod support;

use libmessenger::client::{remote_error, CallError};
use libmessenger::{Buffer, Encoder, Object, Parcel};
use messenger_generated::errors::ERROR_FIELD;
use messenger_generated::os_lazy_webd_browser_v1 as browser_wire;
use messenger_generated::os_lazy_webd_light_v1 as light;
use messenger_generated::os_lazy_webd_net_v1 as net_wire;
use messenger_generated::os_lazy_webd_view_v1 as wire;
use support::full::{browser, data_only, Fx, Via};
use support::{origin, parcel, SESSION};
use xui_webd::fabric::errno::{E2BIG, EACCES, EINVAL, ENOENT, ENOTSUP, ESRCH};
use xui_webd::ident::Origin;
use xui_webd::limits::{HTML_BYTES_MAX, RULES_BYTES_MAX};
use xui_webd::{Call, Note};

const UNKNOWN: &str = "unknown method";
const SCOPE_ONLY: &str = "a scope interface only makes views";
const MALFORMED: &str = "malformed request";
const NOT_GIVEN: &str = "the view was not made with that";

/// Hand a raw request to the service; the whole reply.
fn send(
    fx: &mut Fx,
    from: Origin,
    interface: u64,
    method: u32,
    body: Vec<u8>,
    objects: Vec<Object>,
) -> Parcel {
    let call = Call {
        origin: from,
        parcel: parcel(interface, method, body),
        objects,
    };
    fx.rig.service.handle(call)
}

/// The errno and text of a refused reply.
fn refused(reply: &Parcel) -> (i64, String) {
    match remote_error(reply) {
        Some(CallError::Remote { code, message, .. }) => (i64::from(code), message),
        other => panic!("not a refusal: {other:?}"),
    }
}

/// The refusals noted since the last look.
fn noted(fx: &mut Fx) -> Vec<(u32, i64, &'static str)> {
    fx.rig
        .service
        .take_notes()
        .into_iter()
        .filter_map(|note| match note {
            Note::Refused { method, code, text } => Some((method, code, text)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_refusal_has_the_bytes_webd_always_sent() {
    let mut fx = Fx::new("dispatch-bytes");
    let mut stranger = origin(7);
    stranger.session = SESSION + 1;
    let reply = send(
        &mut fx,
        stranger,
        light::INTERFACE_ID,
        light::METHOD_DESTROYVIEW,
        vec![],
        vec![],
    );
    let mut want = Encoder::new();
    want.error(
        ERROR_FIELD,
        EACCES as u32,
        "caller is in another login session",
    )
    .unwrap();
    assert_eq!(reply.body, want.finish());
    assert_eq!(
        (reply.header.interface_id, reply.header.method),
        (light::INTERFACE_ID, light::METHOD_DESTROYVIEW)
    );
}

#[test]
fn a_method_an_interface_does_not_have_is_enotsup_on_each() {
    let mut fx = Fx::new("dispatch-unknown");
    let app = origin(7);
    let cases = [
        (light::INTERFACE_ID, 4242, UNKNOWN),
        (light::INTERFACE_ID, light::METHOD_FRAME, UNKNOWN),
        (light::INTERFACE_ID, wire::METHOD_LOAD, UNKNOWN),
        (wire::INTERFACE_ID, 4242, UNKNOWN),
        (wire::INTERFACE_ID, wire::METHOD_WHEELDONE, UNKNOWN),
        (net_wire::INTERFACE_ID, wire::METHOD_DESTROYVIEW, SCOPE_ONLY),
        (net_wire::INTERFACE_ID, 4242, SCOPE_ONLY),
        (browser_wire::INTERFACE_ID, wire::METHOD_LOAD, SCOPE_ONLY),
        (browser_wire::INTERFACE_ID, wire::METHOD_MOUSE, SCOPE_ONLY),
    ];
    for (interface, method, text) in cases {
        let reply = send(&mut fx, app, interface, method, vec![], vec![]);
        assert_eq!(
            refused(&reply),
            (ENOTSUP, text.to_owned()),
            "{interface:x} {method}"
        );
    }
    let reply = send(
        &mut fx,
        app,
        0x1234,
        light::METHOD_CREATEVIEW,
        vec![],
        vec![],
    );
    assert_eq!(
        refused(&reply),
        (ENOTSUP, "not an interface of webd".to_owned())
    );
    // Each case is noted except `Mouse` through the browser scope (oneway); the unknown interface
    // adds one.
    let oneway_cases = 1;
    assert_eq!(noted(&mut fx).len(), cases.len() - oneway_cases + 1);
}

/// The ids of the methods (not events) an `.midl` file declares, and whether each is `oneway`.
fn declared_methods(midl: &str) -> Vec<(u32, bool)> {
    midl.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("method ") && !line.ends_with("event;"))
        .map(|line| {
            let tail = line
                .rsplit('=')
                .next()
                .unwrap()
                .trim_end_matches(';')
                .trim();
            let mut words = tail.split_whitespace();
            let id = words.next().unwrap().parse().unwrap();
            (id, words.next() == Some("oneway"))
        })
        .collect()
}

#[test]
fn exactly_the_idl_oneway_methods_are_refused_without_a_note() {
    let mut fx = Fx::new("dispatch-oneway-idl");
    let app = origin(7);
    let files = [
        (
            light::INTERFACE_ID,
            include_str!("../../../../idl/webd_light.midl"),
        ),
        (
            wire::INTERFACE_ID,
            include_str!("../../../../idl/webd.midl"),
        ),
    ];
    for (interface, midl) in files {
        let methods = declared_methods(midl);
        assert!(
            methods.iter().any(|(_, oneway)| *oneway),
            "no oneway method parsed"
        );
        for (method, oneway) in methods {
            let reply = send(&mut fx, app, interface, method, vec![0xff, 0xff], vec![]);
            assert_eq!(refused(&reply).0, EINVAL, "{interface:x} {method}");
            let notes = noted(&mut fx).len();
            assert_eq!(
                notes,
                usize::from(!oneway),
                "{interface:x} {method} oneway={oneway}"
            );
        }
    }
}

#[test]
fn a_body_that_does_not_decode_is_einval_and_noted() {
    let mut fx = Fx::new("dispatch-malformed");
    let app = origin(7);
    let junk = vec![0xff, 0xff, 0xff];
    for (interface, method) in [
        (light::INTERFACE_ID, light::METHOD_RESIZE),
        (light::INTERFACE_ID, light::METHOD_CREATEVIEW),
        (wire::INTERFACE_ID, wire::METHOD_LOAD),
        (wire::INTERFACE_ID, wire::METHOD_DETACHSLOTS),
        (net_wire::INTERFACE_ID, wire::METHOD_CREATEVIEW),
        (browser_wire::INTERFACE_ID, wire::METHOD_CREATEVIEW),
    ] {
        let reply = send(&mut fx, app, interface, method, junk.clone(), vec![]);
        assert_eq!(
            refused(&reply),
            (EINVAL, MALFORMED.to_owned()),
            "{interface:x} {method}"
        );
        assert_eq!(noted(&mut fx), vec![(method, EINVAL, MALFORMED)]);
    }
    // A oneway one is answered the same, and not noted.
    let reply = send(
        &mut fx,
        app,
        light::INTERFACE_ID,
        light::METHOD_MOUSE,
        junk,
        vec![],
    );
    assert_eq!(refused(&reply).0, EINVAL);
    assert!(noted(&mut fx).is_empty());
}

#[test]
fn a_refused_oneway_call_is_answered_but_not_noted() {
    let mut fx = Fx::new("dispatch-oneway");
    let (app, other) = (origin(7), origin(8));
    let (lite, _) = fx.rig.create_plain(app, 64, 64);
    let (full, _) = fx.view(app, Via::View, data_only(), 64, 64);
    let mouse = light::encode_mouse_args(&light::MouseArgs {
        view: lite,
        kind: light::MOUSE_KIND_PRESS,
        button: 0,
        x: 1,
        y: 1,
        mods: 0,
    })
    .unwrap();
    // Another client's view, and a light view named through the full interface.
    let reply = send(
        &mut fx,
        other,
        light::INTERFACE_ID,
        light::METHOD_MOUSE,
        mouse.clone(),
        vec![],
    );
    assert_eq!(refused(&reply).0, ENOENT);
    let reply = send(
        &mut fx,
        app,
        wire::INTERFACE_ID,
        wire::METHOD_MOUSE,
        mouse,
        vec![],
    );
    assert_eq!(refused(&reply).0, ENOENT);
    // A full view named through the light interface.
    let focus = light::encode_focus_args(&light::FocusArgs {
        view: full,
        focused: true,
    })
    .unwrap();
    let reply = send(
        &mut fx,
        app,
        light::INTERFACE_ID,
        light::METHOD_FOCUS,
        focus,
        vec![],
    );
    assert_eq!(refused(&reply).0, ENOENT);
    assert!(noted(&mut fx).is_empty());
    // Accepted, a oneway call answers with an empty body.
    let focus = light::encode_focus_args(&light::FocusArgs {
        view: lite,
        focused: true,
    })
    .unwrap();
    let reply = send(
        &mut fx,
        app,
        light::INTERFACE_ID,
        light::METHOD_FOCUS,
        focus,
        vec![],
    );
    assert!(reply.body.is_empty());
}

#[test]
fn an_object_on_a_call_that_takes_none_is_refused_and_closed() {
    let mut fx = Fx::new("dispatch-stray");
    let app = origin(7);
    let (view, _) = fx.rig.create_plain(app, 64, 64);
    let before = fx.fabric.open_handles();
    let stray = Object::Buffer(fx.fabric.new_buffer(16).0);
    let body = light::encode_destroy_view_args(&light::DestroyViewArgs { view }).unwrap();
    let reply = send(
        &mut fx,
        app,
        light::INTERFACE_ID,
        light::METHOD_DESTROYVIEW,
        body,
        vec![stray],
    );
    assert_eq!(refused(&reply).0, EINVAL);
    assert_eq!(
        fx.fabric.open_handles(),
        before,
        "the stray buffer was kept"
    );
    assert_eq!(fx.service.view_count(), 1, "the view was destroyed");
}

#[test]
fn a_refused_call_keeps_none_of_its_objects() {
    let mut fx = Fx::new("dispatch-objects");
    let (app, other) = (origin(7), origin(8));
    let (lite, _) = fx.rig.create_plain(app, 64, 64);
    let blocking = wire::ViewConfig {
        blocking: true,
        ..browser()
    };
    let (full, _) = fx.view(app, Via::Browser, blocking, 64, 64);
    let before = fx.fabric.open_handles();

    // Another client's view: the slot buffer is not kept.
    let (handle, _) = fx.fabric.new_buffer(64 * 64 * 4);
    assert_eq!(
        fx.rig.attach_handle(other, lite, 0, handle, 64 * 64 * 4),
        Err(ENOENT)
    );
    // A page over the limit, and a rule list over it.
    let (handle, _) = fx.fabric.new_buffer(16);
    let html = Buffer {
        handle,
        offset: 0,
        len: HTML_BYTES_MAX + 1,
    };
    assert_eq!(fx.rig.load_buffer(app, lite, html, ""), Err(E2BIG));
    let (handle, _) = fx.fabric.new_buffer(16);
    let rules = Buffer {
        handle,
        offset: 0,
        len: RULES_BYTES_MAX + 1,
    };
    assert_eq!(
        fx.blocking_compile_buffer(app, full, "ads", rules),
        Err(E2BIG)
    );
    // A view of a bad size, through each interface that makes views: the event channel is closed.
    assert_eq!(
        fx.rig.create(app, light::LightConfig::default(), 0, 64),
        Err(EINVAL)
    );
    for via in [Via::View, Via::Net, Via::Browser] {
        assert_eq!(
            fx.create_view(app, via, data_only(), 0, 64),
            Err(EINVAL),
            "{via:?}"
        );
    }
    // Another login session.
    let mut stranger = app;
    stranger.session = SESSION + 1;
    assert_eq!(
        fx.create_view(stranger, Via::View, data_only(), 64, 64),
        Err(EACCES)
    );
    assert_eq!(
        fx.fabric.open_handles(),
        before,
        "a refused request kept a handle"
    );
}

#[test]
fn the_per_view_rules_refuse_with_their_errno() {
    let mut fx = Fx::new("dispatch-rules");
    let app = origin(7);
    let (view, _) = fx.view(app, Via::Browser, browser(), 64, 64);
    let reply = {
        let body = wire::encode_download_args(&wire::DownloadArgs {
            view,
            url: "https://example.com/a".into(),
        })
        .unwrap();
        send(
            &mut fx,
            app,
            wire::INTERFACE_ID,
            wire::METHOD_DOWNLOAD,
            body,
            vec![],
        )
    };
    assert_eq!(refused(&reply), (EACCES, NOT_GIVEN.to_owned()));
    assert_eq!(fx.nav_answer(app, view, 99, true), Err(ESRCH));
    assert_eq!(fx.set_blocking(app, view, true, &[]), Err(EACCES));
    assert_eq!(fx.load_url(app, view, "file:///etc/passwd"), Err(EACCES));
    assert_eq!(fx.load_url(app, view, "a\0b"), Err(EINVAL));
    // Another client's full view is no view at all.
    assert_eq!(fx.stop(origin(8), view), Err(ENOENT));
    // An accepted call with a reply body still carries it.
    let body = fx.detach_slots(app, view).unwrap();
    assert_eq!(wire::decode_detach_slots_reply(&body).unwrap().seq, 0);
}
