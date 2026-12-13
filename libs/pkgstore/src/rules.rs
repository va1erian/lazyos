//! Compiling a manifest's permissions into the kernel's label rules.
//!
//! A task labelled `app:<system_name>` is default-deny
//! (`docs/architecture/ipc-security.md`): it may register `app.<system_name>.*`
//! services and use `app/<system_name>/` topics, and everything else needs an
//! allow rule loaded for its label. This module is the single place a manifest
//! turns into those rules; the installer's consent screen
//! ([`crate::explain`]) lists the same manifest entries, so what a person
//! approved is what the kernel enforces.
//!
//! * **Interfaces.** `interfaces = ["os.lazy.display.v1"]` allows every method
//!   of the interface and the *resolution* of the names it is served under (the
//!   kernel checks a labelled task's `Resolve` per exact name): the interface
//!   name itself, the name without its `.vN`, the service name where it
//!   differs ([`SERVICE_NAMES`]), and for an app's own interface (one no part
//!   of LazyOS declares) the `app.` name the app serving it registers. Unknown interfaces compile the same way: the
//!   consent screen already told the person it was unknown.
//! * **Topics.** The kernel authorizes a topic one *segment* at a time, so
//!   `subscribe:system/events/open/+` allows the segments `system`, `events`,
//!   `open` and `+` for subscribing. Segment grants combine: two topics that
//!   share segments also allow the paths in between. That is the kernel's
//!   granularity, not this compiler's; the namespace `app/<system_name>/` needs
//!   no rule. Any topic permission also needs the topics broker: its name, and
//!   the methods the direction uses.
//! * **Files** are not Messenger traffic. The kernel has no file sandbox yet,
//!   so `files` is consent-only today: recorded and shown, compiled to nothing.
//! * **Network** `outbound` allows the socket interface of the network stack.
//! * **Develop** (`develop = true`, issue #529) allows spawning a child into
//!   any `dev:` label: the kernel scope `os.lazy.process.label.spawn.v1` with
//!   the wildcard method. The kernel still refuses a label `pkgd` has not
//!   loaded an approved rule set for ([`crate::develop`]).
//! * **Resident** (`[entry] resident = true`) adds the interfaces and topic
//!   [`crate::resident`] lists, compiled like the manifest's own entries.
//! * **Processes** (`[processes.<name>]`, issue #832) are not part of the
//!   app's rules: each is a child label of its own, compiled by [`children`].
//! * **Developer tools** (`[app] kind = "developer-tool"`) are the other way
//!   round: default allow, minus a reviewed deny list ([`tool`]). [`compile`]
//!   and [`installed`] choose by the manifest's kind, and [`label_of`] names
//!   the label (`tool:<system_name>` against `app:<system_name>`).
//!
//! [`installed`] is what `pkgd` loads for an installed app: the manifest's
//! rules plus the [`baseline`] every app gets without asking, telling `init`
//! why it is failing (`os.lazy.init.v1` `ReportFailure` alone, issue #549).
//! That only labels the app's own failure notice, so it needs no consent.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lazypkg::Manifest;
use messenger_generated::os_lazy_init_v1 as init;
use messenger_generated::os_lazy_messenger_names_resolve_v1 as resolve_scope;
use messenger_generated::os_lazy_messenger_policy_v1::LabelRule;
use messenger_generated::os_lazy_messenger_topics_publish_v1 as publish_scope;
use messenger_generated::os_lazy_messenger_topics_subscribe_v1 as subscribe_scope;
use messenger_generated::os_lazy_messenger_topics_v1 as topics;
use messenger_generated::os_lazy_process_label_spawn_v1 as spawn_scope;

use crate::hash::{fnv1a32, fnv1a64};
use crate::resident;

/// Most rules the kernel keeps per label (`ipc::acl::MAX_LABEL_RULES`).
pub const MAX_RULES: usize = 256;
/// The wildcard method of a rule (`0xFFFFFFFF`).
pub const ANY_METHOD: u32 = u32::MAX;

/// The topics broker's interface and the name it is registered under.
const TOPICS_INTERFACE: &str = "os.lazy.messenger.topics.v1";
const NETWORK_INTERFACE: &str = "os.lazy.net.socket.v1";
/// `init`'s interface: every installed app may call its `ReportFailure`.
const INIT_INTERFACE: &str = "os.lazy.init.v1";

/// Service names that are not the interface name minus its `.vN`:
/// `(interface, extra service name)`.
pub const SERVICE_NAMES: &[(&str, &str)] = &[
    ("os.lazy.accounts.v1", "os.lazy.accountsd"),
    // `netd` serves the socket interface on the stack's name.
    ("os.lazy.net.socket.v1", "os.lazy.net.stack"),
    // `audiod` serves its control interface on the mixer's own name (the
    // Volume tray applet, docs/tray-plan.md T3).
    ("os.lazy.audio.mixer.v1", "os.lazy.audio"),
    // The pointer scope travels on the display service's endpoint
    // (`idl/display_cursor.midl`).
    ("os.lazy.display.cursor.v1", "os.lazy.display.v1"),
    // An app serving other apps (docs/webd-plan.md section 3.1): `webd` registers the name in its
    // own `app.<system_name>.` namespace and advertises an interface of its own domain; an app that
    // lists the interface may resolve it. The server judges the caller's label on every request.
    ("os.lazy.webd.view.v1", "app.os.lazy.webd.view"),
    // The scopes of a full view (idl/webd.midl) travel on the full service's endpoint, as the
    // pointer scope travels on the display's.
    ("os.lazy.webd.net.v1", "app.os.lazy.webd.view"),
    ("os.lazy.webd.browser.v1", "app.os.lazy.webd.view"),
    // The light interface (HTML and CSS only: no network, no storage) is served on a name of its own so a
    // package that lists only it cannot resolve the full service.
    ("os.lazy.webd.light.v1", "app.os.lazy.webd.light"),
];

/// Why a manifest cannot be compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    /// More rules than the kernel stores per label.
    TooManyRules { rules: usize },
    /// A `files` entry of a process table (or the app's, beside one) that the
    /// file gate cannot compile.
    Files(crate::filerules::FileRuleError),
    /// A developer tool was asked to run as a development build (`dev:`
    /// labels are for apps being developed under their own exact permissions).
    DeveloperTool,
}

impl core::fmt::Display for CompileError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CompileError::Files(error) => write!(formatter, "{error}"),
            CompileError::DeveloperTool => formatter.write_str(
                "a developer tool cannot be run as a development build: it already runs \
                 under its own label",
            ),
            CompileError::TooManyRules { rules } => write!(
                formatter,
                "the requested permissions need {rules} policy rules, more than the {MAX_RULES} the system keeps per app"
            ),
        }
    }
}

/// The policy label of an installed app.
pub fn label(system_name: &str) -> String {
    format!("app:{system_name}")
}

/// The policy label of an installed developer tool (`tool:<system_name>`).
pub fn tool_label(system_name: &str) -> String {
    format!("{}{system_name}", devtool::TOOL_PREFIX)
}

/// The policy label `manifest` runs under: [`tool_label`] for a developer
/// tool, [`label`] otherwise.
pub fn label_of(manifest: &Manifest) -> String {
    if manifest.is_developer_tool() {
        tool_label(&manifest.app.system_name)
    } else {
        label(&manifest.app.system_name)
    }
}

/// The policy label of an installed app whose row records `kind` (the
/// `Installed::kind` of `idl/pkgd.midl`: `developer-tool`, or empty for an
/// application), when its manifest is not at hand.
pub fn label_for_kind(system_name: &str, kind: &str) -> String {
    if crate::toolgate::is_tool_kind(kind) {
        tool_label(system_name)
    } else {
        label(system_name)
    }
}

/// The label an upgrade leaves behind: the one the installed row (`kind` as
/// `Installed::kind` records it) ran under, when `new` runs under another (an
/// application that became a developer tool, or the reverse). `pkgd` revokes
/// that label's rules and ends what still runs under it, because a process
/// keeps its label and the new rules are loaded under the new name only.
pub fn label_left_behind(system_name: &str, old_kind: &str, new: &Manifest) -> Option<String> {
    let old = label_for_kind(system_name, old_kind);
    (old != label_of(new)).then_some(old)
}

/// The names `interface` is served under, interface name first.
pub fn service_names(interface: &str) -> Vec<String> {
    let mut names = Vec::new();
    names.push(String::from(interface));
    if let Some((stem, version)) = interface.rsplit_once('.') {
        if version.starts_with('v') {
            names.push(String::from(stem));
            // An app serves only interfaces of its own domain, `<id>.<name>.vN`, and only
            // under its own names, `app.<id>.<name>` (`kernel/src/ipc/policy.rs`), so an app
            // that lists an interface no part of LazyOS declares may resolve the app serving
            // it (docs/packages.md, "An app serving other apps"); the server still judges
            // each caller's label. The platform's interfaces have their names above.
            if app_domain(stem) && !is_platform_interface(interface) {
                names.push(format!("app.{stem}"));
            }
        }
    }
    for (known, extra) in SERVICE_NAMES {
        if *known == interface {
            names.push(String::from(*extra));
        }
    }
    names
}

/// Whether `stem` is `<id>.<name>` with an `<id>` an app could have: a system name has three
/// labels or more (`lazypkg`), so `x.y` names no app's domain.
fn app_domain(stem: &str) -> bool {
    stem.rsplit_once('.')
        .is_some_and(|(id, name)| !name.is_empty() && id.split('.').count() >= 3)
}

/// Whether `interface` is declared in LazyOS's `idl/` (the consent table lists each).
fn is_platform_interface(interface: &str) -> bool {
    crate::explain::INTERFACES
        .iter()
        .any(|(known, _, _)| *known == interface)
}

/// Policy scopes a service checks besides its own interface, by the interface
/// that implies them. A scope is a capability name the kernel authorizes like
/// an interface (`fnv1a64` of the name), not something an app calls, so it is
/// not in `idl/` and a manifest does not name it: asking for the clipboard is
/// asking to copy (`Offer`, the write scope) and paste (`Request`, the read
/// scope), which is what its explanation says ("Read and change what you copy
/// and paste"; `user/src/messenger/clipboard`).
const IMPLIED_SCOPES: &[(&str, &[&str])] = &[(
    "os.lazy.clipboard.v1",
    &["os.lazy.clipboard.write.v1", "os.lazy.clipboard.read.v1"],
)];

/// An ordered rule list without duplicates (a duplicate would only spend the
/// kernel's per-label budget).
#[derive(Default)]
struct RuleList {
    rules: Vec<LabelRule>,
}

impl RuleList {
    fn allow(&mut self, interface_id: u64, method: u32) {
        let rule = LabelRule {
            interface_id,
            method,
            allow: true,
        };
        if !self.rules.contains(&rule) {
            self.rules.push(rule);
        }
    }

    fn allow_resolve(&mut self, name: &str) {
        self.allow(resolve_scope::INTERFACE_ID, fnv1a32(name));
    }

    /// Allow calling `methods` of `interface` (`None`: every method) and
    /// resolving every name it is served under.
    fn allow_interface(&mut self, interface: &str, methods: Option<&[u32]>) {
        let id = fnv1a64(interface);
        match methods {
            None => self.allow(id, ANY_METHOD),
            Some(methods) => methods.iter().for_each(|method| self.allow(id, *method)),
        }
        for name in service_names(interface) {
            self.allow_resolve(&name);
        }
    }
}

/// A `publish:`/`subscribe:` entry split into its direction and pattern.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Publish,
    Subscribe,
}

fn split_topic(entry: &str) -> Option<(Direction, &str)> {
    match entry.split_once(':')? {
        ("publish", pattern) => Some((Direction::Publish, pattern)),
        ("subscribe", pattern) => Some((Direction::Subscribe, pattern)),
        _ => None,
    }
}

/// Whether `pattern` lies in the app's own `app/<system_name>/` namespace,
/// which the kernel grants implicitly.
fn own_namespace(pattern: &str, system_name: &str) -> bool {
    let mut segments = pattern.split('/');
    segments.next() == Some("app") && segments.next() == Some(system_name)
}

/// The label rules for `manifest`, in a stable order: interfaces, topics (then
/// the broker's methods), network. With the [`baseline`] rules it does not
/// already hold, at most [`MAX_RULES`]: whatever compiles also installs.
pub fn compile(manifest: &Manifest) -> Result<Vec<LabelRule>, CompileError> {
    if manifest.is_developer_tool() {
        return tool::compile(manifest);
    }
    let requested = &manifest.permissions;
    let system_name = &manifest.app.system_name;
    let mut list = RuleList::default();
    // The manifest's own entries, then those `resident` implies: the same
    // lists the consent screen shows.
    for interface in resident::interfaces(manifest) {
        list.allow_interface(interface, None);
        let implied = IMPLIED_SCOPES.iter().filter(|(name, _)| *name == interface);
        for scope in implied.flat_map(|(_, scopes)| scopes.iter()) {
            list.allow(fnv1a64(scope), ANY_METHOD);
        }
    }
    let (mut publishes, mut subscribes) = (false, false);
    for entry in resident::topics(manifest) {
        let Some((direction, pattern)) = split_topic(entry) else {
            continue;
        };
        match direction {
            Direction::Publish => publishes = true,
            Direction::Subscribe => subscribes = true,
        }
        if own_namespace(pattern, system_name) {
            continue;
        }
        let scope = match direction {
            Direction::Publish => publish_scope::INTERFACE_ID,
            Direction::Subscribe => subscribe_scope::INTERFACE_ID,
        };
        for segment in pattern.split('/') {
            list.allow(scope, fnv1a32(segment));
        }
    }
    if publishes || subscribes {
        // Reaching the broker is separate from being allowed a topic: the
        // broker's name and exactly the methods the direction needs.
        let mut methods = Vec::new();
        if publishes {
            methods.push(topics::METHOD_PUBLISH);
        }
        if subscribes {
            methods.extend([
                topics::METHOD_SUBSCRIBE,
                topics::METHOD_UNSUBSCRIBE,
                topics::METHOD_NEXTEVENT,
                // The doorbell a subscriber is woken by (`fabric::Follow`).
                topics::METHOD_BELL,
                topics::METHOD_ACK,
                topics::METHOD_STATS,
            ]);
        }
        list.allow_interface(TOPICS_INTERFACE, Some(&methods));
    }
    if requested.network.iter().any(|entry| entry == "outbound") {
        list.allow_interface(NETWORK_INTERFACE, None);
    }
    if requested.develop {
        list.allow(spawn_scope::INTERFACE_ID, ANY_METHOD);
    }
    // Count the baseline `installed` adds, so the consent screen never
    // accepts a manifest that `pkgd` then fails to install.
    let baseline = baseline()
        .iter()
        .filter(|rule| !list.rules.contains(rule))
        .count();
    let needed = list.rules.len() + baseline;
    if needed > MAX_RULES {
        return Err(CompileError::TooManyRules { rules: needed });
    }
    Ok(list.rules)
}

/// The rules every installed app gets without asking: `init.ReportFailure`
/// and resolving `init`'s names.
pub fn baseline() -> Vec<LabelRule> {
    let mut list = RuleList::default();
    list.allow_interface(INIT_INTERFACE, Some(&[init::METHOD_REPORTFAILURE]));
    list.rules
}

/// What `pkgd` loads for an installed app: [`compile`], then the
/// [`baseline`] rules it does not already hold. At most [`MAX_RULES`].
pub fn installed(manifest: &Manifest) -> Result<Vec<LabelRule>, CompileError> {
    // A tool's allow-all already covers the baseline, and it has no process
    // tables (`lazypkg` refuses them), so its rules are what it compiles to.
    if manifest.is_developer_tool() {
        return tool::compile(manifest);
    }
    let mut rules = compile(manifest)?;
    // An app with process tables holds its own `files` ids (not the confine
    // marker: the app stays unconfined), so the kernel can check that a
    // child's file rules are ones the app holds too (`acl::covered_by`).
    //
    // The ids of the children's `files` are held too: the manifest check
    // (`lazypkg`) lets a child name a path below an app directory, which the
    // kernel's exact-id coverage check can only see through them.
    if !manifest.processes.is_empty() {
        let marker = filepolicy::confine_id();
        let lists = core::iter::once(&manifest.permissions.files)
            .chain(manifest.processes.values().map(|process| &process.files));
        for list in lists {
            let files = crate::filerules::compile(list).map_err(CompileError::Files)?;
            for rule in files.into_iter().filter(|rule| rule.interface_id != marker) {
                if !rules.contains(&rule) {
                    rules.push(rule);
                }
            }
        }
    }
    for rule in baseline() {
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    if rules.len() > MAX_RULES {
        return Err(CompileError::TooManyRules { rules: rules.len() });
    }
    Ok(rules)
}

mod children;
pub mod tool;
pub use children::{children, dropped, Child};

#[cfg(test)]
mod tests;
