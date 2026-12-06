//! The test rig of `remote.rs`: a `RemoteEngine` over the fake web of `xui-webd-client`'s tests.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use xui_webd_client::SlotPlan;
use xui_webkit::engine::{Engine, NotifyAnswer};
use xui_webkit::events::Event;
use xui_webkit::mailbox::{Mailbox, PageState};
use xui_webkit_remote::{browser_config, Navigation, Options, RemoteEngine};

use super::support::full::{web, Web};
use super::support::web::{FakeWeb, BASE};
use super::support::TestTransport;

pub type Remote = RemoteEngine<TestTransport<FakeWeb>>;

pub struct Rig {
    pub web: Web,
    pub mailbox: Arc<Mailbox>,
    pub engine: Remote,
    pub asked: Rc<RefCell<Vec<Navigation>>>,
    pub channels: Rc<RefCell<Vec<Option<u64>>>>,
}

pub fn rig_with(permissions: Vec<(String, NotifyAnswer)>) -> Rig {
    let web = web();
    let mailbox = Arc::new(Mailbox::default());
    let asked = Rc::new(RefCell::new(Vec::new()));
    let channels = Rc::new(RefCell::new(Vec::new()));
    let options = Options {
        config: browser_config(false),
        slots: SlotPlan::default(),
        navigator: {
            let asked = Rc::clone(&asked);
            Box::new(move |navigation: &Navigation| {
                asked.borrow_mut().push(navigation.clone());
                Some(Event::Launch {
                    url: navigation.url.clone(),
                    by_user: false,
                })
            })
        },
        permissions,
        watch: {
            let channels = Rc::clone(&channels);
            Box::new(move |channel| channels.borrow_mut().push(channel))
        },
        wake: Box::new(|| {}),
        frame_interval_us: 16_667,
    };
    let transport = TestTransport::full(&web.world, 7);
    let engine = RemoteEngine::new(transport, Arc::clone(&mailbox), options);
    Rig {
        web,
        mailbox,
        engine,
        asked,
        channels,
    }
}

pub fn rig() -> Rig {
    rig_with(Vec::new())
}

pub fn url(path: &str) -> String {
    format!("{BASE}{path}")
}

impl Rig {
    pub fn pump(&self) {
        for _ in 0..4 {
            self.engine.pump();
        }
    }

    pub fn state(&self) -> PageState {
        self.mailbox.take_state().expect("a state was posted")
    }

    pub fn open(&self, path: &str) -> PageState {
        self.engine.load(&url(path));
        self.pump();
        self.state()
    }

    pub fn view(&self) -> u64 {
        self.web.web.web_view()
    }
}

/// The fake web's newest view (the engine makes one at a time).
pub trait NewestView {
    fn web_view(&self) -> u64;
}

impl NewestView for FakeWeb {
    fn web_view(&self) -> u64 {
        (1..64).rev().find(|v| self.size(*v) != (0, 0)).unwrap_or(0)
    }
}
