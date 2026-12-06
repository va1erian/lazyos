//! The calls only the full interface has: navigation, the answers to the page's questions, downloads,
//! content blocking and `Recover`, one function each, called with the arguments the generated
//! dispatch decoded (`service/serve_full.rs`). Each is about one of the caller's full views (`ENOENT` otherwise) and checks
//! what the view was made with (`EACCES` for a feature it was not given).

use libmessenger::Object;
use messenger_generated::os_lazy_webd_view_v1 as wire;

use super::calls::{live, Done, MALFORMED};
use super::{claim, Service};
use crate::config::{c_string_safe, Refusal};
use crate::engine::Engine;
use crate::events::rules::BlockSettings;
use crate::fabric::{errno, Fabric};
use crate::fullconfig::{self, Rules};
use crate::ident::ClientKey;
use crate::limits::{
    EVENT_TEXT_BYTES, EXCEPTIONS_MAX, EXCEPTION_BYTES_MAX, FRAME_INTERVAL_MAX_US,
    FRAME_INTERVAL_MIN_US, LIST_NAME_BYTES_MAX, RULES_BYTES_MAX, URL_BYTES_MAX,
};

const NOT_GIVEN: Refusal = Refusal::new(errno::EACCES, "the view was not made with that");
const MAY_NOT_LOAD: Refusal = Refusal::new(errno::EACCES, "the view may not load that address");

fn check_url(url: &str) -> Result<(), Refusal> {
    if url.len() > URL_BYTES_MAX || !c_string_safe(url) {
        return Err(Refusal::new(errno::EINVAL, "bad address"));
    }
    Ok(())
}

fn check_list(list: &str) -> Result<(), Refusal> {
    let fine = !list.is_empty()
        && list.len() <= LIST_NAME_BYTES_MAX
        && list
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    fine.then_some(())
        .ok_or(Refusal::new(errno::EINVAL, "bad list name"))
}

/// The paint interval an app asked for, within what webd paints at (0 stays 0: the default).
fn frame_interval(interval_us: u32) -> u32 {
    match interval_us {
        0 => 0,
        us => us.clamp(FRAME_INTERVAL_MIN_US, FRAME_INTERVAL_MAX_US),
    }
}

/// A blocking exception: a host name, lower case.
fn exception(host: &str) -> Result<String, Refusal> {
    let fine = !host.is_empty()
        && host.len() <= EXCEPTION_BYTES_MAX
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
    fine.then(|| host.to_ascii_lowercase()).ok_or(Refusal::new(
        errno::EINVAL,
        "an exception is not a host name",
    ))
}

impl<E: Engine, F: Fabric> Service<E, F> {
    /// The rules of the caller's live full view `id`.
    fn rules_of(&mut self, client: ClientKey, id: u64) -> Result<&mut Rules, Refusal> {
        let view = live(&mut self.views, client, true, id)?;
        // `live` with `full` found a full view.
        Ok(&mut view.full.as_mut().ok_or(MALFORMED)?.rules)
    }

    /// `Load`: the address must pass the view's scheme policy.
    pub(super) fn load(&mut self, client: ClientKey, view: u64, url: &str) -> Done {
        check_url(url)?;
        let rules = self.rules_of(client, view)?;
        if !rules.policy.client_may_load(url) {
            return Err(MAY_NOT_LOAD);
        }
        self.engine.load(view, url);
        Ok(())
    }

    pub(super) fn reload(&mut self, client: ClientKey, view: u64, bypass_blocking: bool) -> Done {
        let blocking = self.rules_of(client, view)?.blocking;
        if bypass_blocking && blocking {
            let page = self.full_of(view).map(|full| full.committed.clone());
            self.queue
                .rules()
                .bypass_blocking(view, &page.unwrap_or_default());
        }
        self.engine.reload(view);
        Ok(())
    }

    pub(super) fn stop(&mut self, client: ClientKey, view: u64) -> Done {
        self.rules_of(client, view)?;
        self.engine.stop(view);
        Ok(())
    }

    pub(super) fn back(&mut self, client: ClientKey, view: u64) -> Done {
        self.rules_of(client, view)?;
        self.engine.back(view);
        Ok(())
    }

    pub(super) fn forward(&mut self, client: ClientKey, view: u64) -> Done {
        self.rules_of(client, view)?;
        self.engine.forward(view);
        Ok(())
    }

    /// `Download`: a view made with `downloads`, of an address its policy allows.
    pub(super) fn download(&mut self, client: ClientKey, view: u64, url: &str) -> Done {
        check_url(url)?;
        let rules = self.rules_of(client, view)?;
        if rules.downloads.is_none() {
            return Err(NOT_GIVEN);
        }
        if !rules.policy.client_may_load(url) {
            return Err(MAY_NOT_LOAD);
        }
        self.engine.download(view, url);
        Ok(())
    }

    pub(super) fn recover(&mut self, client: ClientKey, view: u64, reload: bool) -> Done {
        self.rules_of(client, view)?;
        self.engine.recover(view, reload);
        Ok(())
    }

    pub(super) fn recover_group(&mut self, client: ClientKey, view: u64) -> Done {
        self.rules_of(client, view)?;
        self.engine.recover_group(view);
        Ok(())
    }

    /// `DetachSlots`: the sequence number of the last frame sent.
    pub(super) fn detach_slots(&mut self, client: ClientKey, id: u64) -> Result<u64, Refusal> {
        live(&mut self.views, client, true, id)?;
        self.take_back_canvas(id);
        let view = live(&mut self.views, client, true, id)?;
        // As `Resize` does, without a new size: the picture is whole again when the app attaches
        // slots and asks for it. Frames up to the last one sent were painted into the slots that
        // are gone, and may still be queued for the app, which is told which they are.
        view.slots.detach_all();
        view.want_frame();
        Ok(view.seq)
    }

    pub(super) fn set_user_agent(&mut self, client: ClientKey, view: u64, agent: &str) -> Done {
        fullconfig::user_agent(agent)?;
        if !self.rules_of(client, view)?.agent_settable {
            return Err(NOT_GIVEN);
        }
        self.engine.set_user_agent(view, agent);
        Ok(())
    }

    pub(super) fn set_frame_interval(&mut self, client: ClientKey, view: u64, us: u32) -> Done {
        live(&mut self.views, client, true, view)?;
        self.engine.set_frame_interval(view, frame_interval(us));
        Ok(())
    }

    pub(super) fn download_cancel(&mut self, client: ClientKey, view: u64, download: u64) -> Done {
        if self.rules_of(client, view)?.downloads.is_none() {
            return Err(NOT_GIVEN);
        }
        self.engine.download_cancel(view, download);
        Ok(())
    }

    pub(super) fn dialog_reply(&mut self, client: ClientKey, args: wire::DialogReplyArgs) -> Done {
        if args.value.len() > EVENT_TEXT_BYTES || !c_string_safe(&args.value) {
            return Err(MALFORMED);
        }
        if !self.rules_of(client, args.view)?.dialogs {
            return Err(NOT_GIVEN);
        }
        self.engine
            .dialog_reply(args.view, args.dialog, args.accepted, &args.value);
        Ok(())
    }

    pub(super) fn navigation_answer(
        &mut self,
        client: ClientKey,
        args: wire::NavigationAnswerArgs,
    ) -> Done {
        let view = live(&mut self.views, client, true, args.view)?;
        let held = view
            .full
            .as_mut()
            .and_then(|full| full.held.remove(&args.request))
            .ok_or(Refusal::new(
                errno::ESRCH,
                "no such request: answered or expired",
            ))?;
        self.engine
            .navigation_answer(args.view, args.request, args.allow && held.loadable);
        Ok(())
    }

    pub(super) fn set_blocking(&mut self, client: ClientKey, args: wire::SetBlockingArgs) -> Done {
        if args.exceptions.len() > EXCEPTIONS_MAX {
            return Err(Refusal::new(errno::EINVAL, "too many exceptions"));
        }
        let exceptions = args
            .exceptions
            .iter()
            .map(|host| exception(host))
            .collect::<Result<Vec<_>, _>>()?;
        let rules = self.rules_of(client, args.view)?;
        if !rules.blocking {
            return Err(NOT_GIVEN);
        }
        let profile = rules.profile.clone();
        self.queue.rules().set_blocking(
            profile,
            BlockSettings {
                enabled: args.enabled,
                exceptions,
            },
        );
        Ok(())
    }

    /// `BlockingCompile`: the rule list is read from the buffer the request carried.
    pub(super) fn blocking_compile(
        &mut self,
        client: ClientKey,
        args: wire::BlockingCompileArgs,
        pending: &mut Vec<Object>,
    ) -> Done {
        check_list(&args.list)?;
        if !self.rules_of(client, args.view)?.blocking {
            return Err(NOT_GIVEN);
        }
        if args.rules.len > RULES_BYTES_MAX {
            return Err(Refusal::new(errno::E2BIG, "rule list is too large"));
        }
        // `read` takes the handle over, also when it fails.
        claim(pending, Object::Buffer(args.rules.handle));
        let json = self
            .fabric
            .read(args.rules)
            .map_err(|_| Refusal::new(errno::EINVAL, "rule buffer cannot be read"))?;
        self.engine.blocking_compile(args.view, &args.list, &json);
        Ok(())
    }

    pub(super) fn blocking_load(&mut self, client: ClientKey, view: u64, list: &str) -> Done {
        check_list(list)?;
        if !self.rules_of(client, view)?.blocking {
            return Err(NOT_GIVEN);
        }
        self.engine.blocking_load(view, list);
        Ok(())
    }

    pub(super) fn blocking_forget(&mut self, client: ClientKey, view: u64, list: &str) -> Done {
        check_list(list)?;
        if !self.rules_of(client, view)?.blocking {
            return Err(NOT_GIVEN);
        }
        self.engine.blocking_forget(view, list);
        Ok(())
    }
}
