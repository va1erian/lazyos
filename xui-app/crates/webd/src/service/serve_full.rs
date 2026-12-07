//! `os.lazy.webd.view.v1` on the [`Served`] adapter (`service/serve.rs`): the calls it shares with
//! the light interface, on full views, and the ones only it has (`service/full.rs`, `notify.rs`,
//! `notify_client.rs`). Every call is about one of the caller's full views.

use libmessenger::server::{Caller, Fault};
use libmessenger::Buffer;
use messenger_generated::os_lazy_webd_light_v1 as light;
use messenger_generated::os_lazy_webd_view_v1 as wire;

use super::serve::{client, shared_calls, Served};
use crate::engine::Engine;
use crate::fabric::Fabric;
use crate::fullconfig::Scope;

impl<E: Engine, F: Fabric> wire::Server for Served<'_, E, F> {
    fn create_view(
        &mut self,
        cx: &Caller,
        config: wire::ViewConfig,
        width: u32,
        height: u32,
        events: u64,
    ) -> Result<u64, Fault> {
        let args = wire::CreateViewArgs {
            config,
            width,
            height,
            events,
        };
        let result =
            self.service
                .create_full_view(client(cx), Scope::View, args, &mut *self.pending);
        self.settle(result)
    }

    shared_calls!(true);

    fn load(&mut self, cx: &Caller, view: u64, url: String) -> Result<(), Fault> {
        let result = self.service.load(client(cx), view, &url);
        self.settle(result)
    }

    fn reload(&mut self, cx: &Caller, view: u64, bypass_blocking: bool) -> Result<(), Fault> {
        let result = self.service.reload(client(cx), view, bypass_blocking);
        self.settle(result)
    }

    fn stop(&mut self, cx: &Caller, view: u64) -> Result<(), Fault> {
        let result = self.service.stop(client(cx), view);
        self.settle(result)
    }

    fn back(&mut self, cx: &Caller, view: u64) -> Result<(), Fault> {
        let result = self.service.back(client(cx), view);
        self.settle(result)
    }

    fn forward(&mut self, cx: &Caller, view: u64) -> Result<(), Fault> {
        let result = self.service.forward(client(cx), view);
        self.settle(result)
    }

    fn download(&mut self, cx: &Caller, view: u64, url: String) -> Result<(), Fault> {
        let result = self.service.download(client(cx), view, &url);
        self.settle(result)
    }

    fn recover(&mut self, cx: &Caller, view: u64, reload: bool) -> Result<(), Fault> {
        let result = self.service.recover(client(cx), view, reload);
        self.settle(result)
    }

    fn dialog_reply(
        &mut self,
        cx: &Caller,
        view: u64,
        dialog: u64,
        accepted: bool,
        value: String,
    ) -> Result<(), Fault> {
        let args = wire::DialogReplyArgs {
            view,
            dialog,
            accepted,
            value,
        };
        let result = self.service.dialog_reply(client(cx), args);
        self.settle(result)
    }

    fn navigation_answer(
        &mut self,
        cx: &Caller,
        view: u64,
        request: u64,
        allow: bool,
    ) -> Result<(), Fault> {
        let args = wire::NavigationAnswerArgs {
            view,
            request,
            allow,
        };
        let result = self.service.navigation_answer(client(cx), args);
        self.settle(result)
    }

    fn notify_permission(
        &mut self,
        cx: &Caller,
        view: u64,
        origin: String,
        answer: u32,
    ) -> Result<(), Fault> {
        let args = wire::NotifyPermissionArgs {
            view,
            origin,
            answer,
        };
        let result = self.service.notify_permission_call(client(cx), args);
        self.settle(result)
    }

    fn download_cancel(&mut self, cx: &Caller, view: u64, download: u64) -> Result<(), Fault> {
        let result = self.service.download_cancel(client(cx), view, download);
        self.settle(result)
    }

    fn set_blocking(
        &mut self,
        cx: &Caller,
        view: u64,
        enabled: bool,
        exceptions: Vec<String>,
    ) -> Result<(), Fault> {
        let args = wire::SetBlockingArgs {
            view,
            enabled,
            exceptions,
        };
        let result = self.service.set_blocking(client(cx), args);
        self.settle(result)
    }

    fn blocking_compile(
        &mut self,
        cx: &Caller,
        view: u64,
        list: String,
        rules: Buffer,
    ) -> Result<(), Fault> {
        let args = wire::BlockingCompileArgs { view, list, rules };
        let result = self
            .service
            .blocking_compile(client(cx), args, &mut *self.pending);
        self.settle(result)
    }

    fn blocking_load(&mut self, cx: &Caller, view: u64, list: String) -> Result<(), Fault> {
        let result = self.service.blocking_load(client(cx), view, &list);
        self.settle(result)
    }

    fn blocking_forget(&mut self, cx: &Caller, view: u64, list: String) -> Result<(), Fault> {
        let result = self.service.blocking_forget(client(cx), view, &list);
        self.settle(result)
    }

    fn notify_forget(&mut self, cx: &Caller, view: u64, origin: String) -> Result<(), Fault> {
        let args = wire::NotifyForgetArgs { view, origin };
        let result = self.service.notify_forget_call(client(cx), args);
        self.settle(result)
    }

    fn notify_state(
        &mut self,
        cx: &Caller,
        view: u64,
        notification: u64,
        state: u32,
    ) -> Result<(), Fault> {
        let args = wire::NotifyStateArgs {
            view,
            notification,
            state,
        };
        let result = self.service.notify_state_call(client(cx), args);
        self.settle(result)
    }

    fn recover_group(&mut self, cx: &Caller, view: u64) -> Result<(), Fault> {
        let result = self.service.recover_group(client(cx), view);
        self.settle(result)
    }

    fn detach_slots(&mut self, cx: &Caller, view: u64) -> Result<u64, Fault> {
        let result = self.service.detach_slots(client(cx), view);
        self.settle(result)
    }

    fn set_user_agent(&mut self, cx: &Caller, view: u64, user_agent: String) -> Result<(), Fault> {
        let result = self.service.set_user_agent(client(cx), view, &user_agent);
        self.settle(result)
    }

    fn set_frame_interval(
        &mut self,
        cx: &Caller,
        view: u64,
        interval_us: u32,
    ) -> Result<(), Fault> {
        let result = self
            .service
            .set_frame_interval(client(cx), view, interval_us);
        self.settle(result)
    }
}
