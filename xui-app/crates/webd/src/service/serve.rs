//! The generated dispatch of webd's four interfaces (`idl/webd_light.midl`, `idl/webd.midl`) over
//! the service. Each request goes to its interface's generated `dispatch`, which decodes it and calls
//! one method of the [`Served`] adapter; the adapter turns the kernel-stamped `Caller` into the
//! [`ClientKey`] the view table knows, calls the service's own function for the method, and keeps
//! that function's answer, so [`Service::handle`] can say what happened even where the generated
//! framing cannot:
//!
//! * a `oneway` method's handler returns nothing, but webd still answers a refused one with its
//!   errno when the message was a call (the reply is dropped for a plain send);
//! * a request no handler took (a body that does not decode, a method the interface does not have)
//!   is refused with webd's own errnos: `EINVAL`, and `ENOTSUP` where the generated code says
//!   `ENOSYS`.
//!
//! Objects: the generated decoders hand a request's channel or buffer to a handler by value, but the
//! handle stays in `pending` until the handler takes it over (`claim`), and [`Service::handle`]
//! closes whatever is left. A refused or malformed request therefore keeps nothing, as before.

use libmessenger::client::{remote_error, CallError, Errno};
use libmessenger::server::{Caller, Fault, Incoming};
use libmessenger::{Buffer, Object, Parcel};
use messenger_generated::os_lazy_webd_browser_v1 as browser_wire;
use messenger_generated::os_lazy_webd_light_v1 as light;
use messenger_generated::os_lazy_webd_net_v1 as net_wire;
use messenger_generated::os_lazy_webd_view_v1 as view_wire;

use super::calls::MALFORMED;
use super::{Api, Service};
use crate::config::Refusal;
use crate::engine::Engine;
use crate::fabric::{errno, Fabric};
use crate::fullconfig::Scope;
use crate::ident::{ClientKey, Origin};

/// A received request, as the generated `dispatch` reads it. The decoders see a copy of the object
/// list; the objects themselves stay in the caller's `pending` list until a handler claims one.
struct Message<'a> {
    origin: Origin,
    parcel: &'a Parcel,
    objects: Vec<Object>,
}

impl Incoming for Message<'_> {
    fn interface_id(&self) -> u64 {
        self.parcel.header.interface_id
    }

    fn method(&self) -> u32 {
        self.parcel.header.method
    }

    fn caller(&self) -> Caller {
        Caller {
            uid: self.origin.uid,
            label_id: self.origin.label,
            session: self.origin.session,
            sender: self.origin.sender,
            ..Caller::default()
        }
    }

    fn decode<T>(
        &self,
        decoder: impl FnOnce(&[u8], &[Object]) -> Result<T, libmessenger::Error>,
    ) -> Result<T, libmessenger::Error> {
        decoder(&self.parcel.body, &self.objects)
    }
}

/// Who a request came from, as the view table keys it.
pub(super) fn client(cx: &Caller) -> ClientKey {
    Origin {
        uid: cx.uid,
        label: cx.label_id,
        session: cx.session,
        sender: cx.sender,
    }
    .client()
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Fault {
        Fault::new(refusal.code.unsigned_abs() as u32, refusal.text)
    }
}

/// The service for one request: what the generated `Server` traits are implemented on.
pub(super) struct Served<'s, E: Engine, F: Fabric> {
    pub(super) service: &'s mut Service<E, F>,
    /// The request's objects nobody has taken over yet.
    pub(super) pending: &'s mut Vec<Object>,
    /// What the handler answered; `None` while no handler ran.
    outcome: Option<Result<(), Refusal>>,
}

impl<E: Engine, F: Fabric> Served<'_, E, F> {
    /// Keep a handler's answer and give it to the generated framing.
    pub(super) fn settle<T>(&mut self, result: Result<T, Refusal>) -> Result<T, Fault> {
        self.outcome = Some(result.as_ref().map(|_| ()).map_err(|refusal| *refusal));
        result.map_err(Fault::from)
    }
}

impl<E: Engine, F: Fabric> Service<E, F> {
    /// Answer a request of `api` from `origin` (already in webd's session) through the generated
    /// dispatch: the generated reply when the handler accepted it, else why it was refused.
    pub(super) fn serve(
        &mut self,
        api: Api,
        origin: Origin,
        parcel: &Parcel,
        pending: &mut Vec<Object>,
    ) -> Result<Parcel, Refusal> {
        let message = Message {
            origin,
            parcel,
            objects: pending.clone(),
        };
        let mut served = Served {
            service: self,
            pending,
            outcome: None,
        };
        let reply = match api {
            Api::Light => light::dispatch(&mut served, &message),
            Api::Full(Scope::View) => view_wire::dispatch(&mut served, &message),
            Api::Full(Scope::Net) => net_wire::dispatch(&mut served, &message),
            Api::Full(Scope::Browser) => browser_wire::dispatch(&mut served, &message),
        };
        match served.outcome {
            Some(Ok(())) => Ok(reply),
            Some(Err(refusal)) => Err(refusal),
            None => Err(unhandled(api, &reply)),
        }
    }
}

/// Why the generated dispatch refused a request before any handler saw it: a method the interface
/// does not have is `ENOTSUP` (the generated code says `ENOSYS`), anything else a malformed request.
fn unhandled(api: Api, reply: &Parcel) -> Refusal {
    let unknown = Errno::NOSYS.number().unsigned_abs();
    match remote_error(reply) {
        Some(CallError::Remote { code, .. }) if u64::from(code) == unknown => match api {
            Api::Full(Scope::Net | Scope::Browser) => {
                Refusal::new(errno::ENOTSUP, "a scope interface only makes views")
            }
            _ => Refusal::new(errno::ENOTSUP, "unknown method"),
        },
        _ => MALFORMED,
    }
}

/// The methods the light and the full interface share: one wire shape, one service function each;
/// `$full` says which kind of view they may touch.
macro_rules! shared_calls {
    ($full:expr) => {
        fn destroy_view(&mut self, cx: &Caller, view: u64) -> Result<(), Fault> {
            let result = self.service.destroy_view(client(cx), $full, view);
            self.settle(result)
        }

        fn attach_slot(
            &mut self,
            cx: &Caller,
            view: u64,
            slot: u32,
            pixels: Buffer,
        ) -> Result<(), Fault> {
            let args = light::AttachSlotArgs { view, slot, pixels };
            let result = self
                .service
                .attach_slot(client(cx), $full, args, &mut *self.pending);
            self.settle(result)
        }

        fn release_slot(&mut self, cx: &Caller, view: u64, slot: u32) {
            let result = self.service.release_slot(client(cx), $full, view, slot);
            let _ = self.settle(result);
        }

        fn resize(&mut self, cx: &Caller, view: u64, width: u32, height: u32) -> Result<(), Fault> {
            let args = light::ResizeArgs {
                view,
                width,
                height,
            };
            let result = self.service.resize(client(cx), $full, args);
            self.settle(result)
        }

        fn set_visible(&mut self, cx: &Caller, view: u64, visible: bool) {
            let args = light::SetVisibleArgs { view, visible };
            let result = self.service.set_visible(client(cx), $full, args);
            let _ = self.settle(result);
        }

        fn refresh(&mut self, cx: &Caller, view: u64) {
            let result = self.service.refresh(client(cx), $full, view);
            let _ = self.settle(result);
        }

        fn load_html(
            &mut self,
            cx: &Caller,
            view: u64,
            html: Buffer,
            base_url: String,
        ) -> Result<(), Fault> {
            let args = light::LoadHtmlArgs {
                view,
                html,
                base_url,
            };
            let result = self
                .service
                .load_html(client(cx), $full, args, &mut *self.pending);
            self.settle(result)
        }

        fn mouse(
            &mut self,
            cx: &Caller,
            view: u64,
            kind: u32,
            button: i32,
            x: i32,
            y: i32,
            mods: u32,
        ) {
            let args = light::MouseArgs {
                view,
                kind,
                button,
                x,
                y,
                mods,
            };
            let result = self.service.mouse(client(cx), $full, args);
            let _ = self.settle(result);
        }

        #[allow(clippy::too_many_arguments)]
        fn wheel(
            &mut self,
            cx: &Caller,
            view: u64,
            x: i32,
            y: i32,
            ticks_x: i32,
            ticks_y: i32,
            mods: u32,
            seq: u64,
        ) {
            let args = light::WheelArgs {
                view,
                x,
                y,
                ticks_x,
                ticks_y,
                mods,
                seq,
            };
            let result = self.service.wheel(client(cx), $full, args);
            let _ = self.settle(result);
        }

        fn key(
            &mut self,
            cx: &Caller,
            view: u64,
            press: bool,
            keysym: u32,
            text: String,
            mods: u32,
        ) {
            let args = light::KeyArgs {
                view,
                press,
                keysym,
                text,
                mods,
            };
            let result = self.service.key(client(cx), $full, args);
            let _ = self.settle(result);
        }

        fn focus(&mut self, cx: &Caller, view: u64, focused: bool) {
            let result = self.service.focus(client(cx), $full, view, focused);
            let _ = self.settle(result);
        }
    };
}
pub(super) use shared_calls;

impl<E: Engine, F: Fabric> light::Server for Served<'_, E, F> {
    fn create_view(
        &mut self,
        cx: &Caller,
        config: light::LightConfig,
        width: u32,
        height: u32,
        events: u64,
    ) -> Result<u64, Fault> {
        let args = light::CreateViewArgs {
            config,
            width,
            height,
            events,
        };
        let result = self
            .service
            .create_view(client(cx), args, &mut *self.pending);
        self.settle(result)
    }

    shared_calls!(false);
}

impl<E: Engine, F: Fabric> Served<'_, E, F> {
    /// `CreateView` through a scope interface. Its `ViewConfig` is the full interface's, field for
    /// field (`tools/webd/test_idl.py`): it is carried over through the generated codec.
    fn create_scoped(
        &mut self,
        cx: &Caller,
        scope: Scope,
        config: Result<view_wire::ViewConfig, libmessenger::Error>,
        size: (u32, u32),
        events: u64,
    ) -> Result<u64, Fault> {
        let result = config.map_err(|_| MALFORMED).and_then(|config| {
            let args = view_wire::CreateViewArgs {
                config,
                width: size.0,
                height: size.1,
                events,
            };
            self.service
                .create_full_view(client(cx), scope, args, &mut *self.pending)
        });
        self.settle(result)
    }
}

impl<E: Engine, F: Fabric> net_wire::Server for Served<'_, E, F> {
    fn create_view(
        &mut self,
        cx: &Caller,
        config: net_wire::ViewConfig,
        width: u32,
        height: u32,
        events: u64,
    ) -> Result<u64, Fault> {
        let config = net_wire::encode_view_config(&config)
            .and_then(|bytes| view_wire::decode_view_config(&bytes));
        self.create_scoped(cx, Scope::Net, config, (width, height), events)
    }
}

impl<E: Engine, F: Fabric> browser_wire::Server for Served<'_, E, F> {
    fn create_view(
        &mut self,
        cx: &Caller,
        config: browser_wire::ViewConfig,
        width: u32,
        height: u32,
        events: u64,
    ) -> Result<u64, Fault> {
        let config = browser_wire::encode_view_config(&config)
            .and_then(|bytes| view_wire::decode_view_config(&bytes));
        self.create_scoped(cx, Scope::Browser, config, (width, height), events)
    }
}
