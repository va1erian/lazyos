//! Name lookup on the calling thread.
//!
//! ureq's default resolver moves a lookup to a helper thread whenever a
//! timeout applies. On LazyOS a thread has its own descriptor table, so the
//! resolver's socket would live in a thread nobody else can see. This one
//! asks `getaddrinfo` (through std) directly. Adapted from the fetcher of
//! LazyWeb (the Blitz browser, removed). Answers are kept for a minute (a
//! feed asks for the same few hosts over and over, and each lookup is a
//! round trip to the resolver); failures are not kept, and a connection
//! that fails drops the host's answer ([`forget`]) so a host that moved, or
//! a network that changed, is looked up again at once.

use std::collections::HashMap;
use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;
use ureq::Error;

/// ureq holds at most this many addresses per lookup.
const MAX_ADDRS: usize = 16;

/// How long an answer is reused.
const TTL: Duration = Duration::from_secs(60);
/// Most hosts kept; the oldest answer goes first.
const MAX_ENTRIES: usize = 64;

/// Answers by `host:port`, shared by every client in the process.
static CACHE: Mutex<Option<Answers>> = Mutex::new(None);

/// A small, time-bounded map from a lookup target to its addresses.
#[derive(Default)]
struct Answers {
    map: HashMap<String, (Instant, Vec<SocketAddr>)>,
}

impl Answers {
    /// The addresses for `target` if an answer younger than [`TTL`] exists.
    fn get(&self, target: &str, now: Instant) -> Option<Vec<SocketAddr>> {
        let (at, addrs) = self.map.get(target)?;
        (now.saturating_duration_since(*at) < TTL).then(|| addrs.clone())
    }

    /// Keep `addrs` for `target`, dropping expired answers and, when the map
    /// is still full, the oldest.
    fn put(&mut self, target: &str, addrs: Vec<SocketAddr>, now: Instant) {
        self.map
            .retain(|_, (at, _)| now.saturating_duration_since(*at) < TTL);
        if self.map.len() >= MAX_ENTRIES && !self.map.contains_key(target) {
            let oldest = self.map.iter().min_by_key(|(_, (at, _))| *at);
            if let Some(key) = oldest.map(|(key, _)| key.clone()) {
                self.map.remove(&key);
            }
        }
        self.map.insert(target.to_owned(), (now, addrs));
    }

    /// Drop the answers for `host`, whatever their port.
    fn forget(&mut self, host: &str) {
        self.map.retain(|target, _| name_of(target) != host);
    }
}

/// The host name of a `host:port` lookup target (a bare host stays as it is).
fn name_of(target: &str) -> &str {
    match target.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        _ => target,
    }
}

/// Forget the kept answer for `host` (`host[:port]`, any port): connecting
/// to its addresses failed, so the next request asks the resolver again.
pub(crate) fn forget(host: &str) {
    let host = host.to_ascii_lowercase();
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(answers) = guard.as_mut() {
        answers.forget(name_of(&host));
    }
}

fn cached(target: &str) -> Option<Vec<SocketAddr>> {
    let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.get(target, Instant::now())
}

fn remember(target: &str, addrs: &[SocketAddr]) {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(Answers::default)
        .put(target, addrs.to_vec(), Instant::now());
}

pub(crate) struct InlineResolver;

impl fmt::Debug for InlineResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InlineResolver")
    }
}

impl Resolver for InlineResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        let bad = || Error::BadUri(uri.to_string());
        let (scheme, authority) = uri.scheme().zip(uri.authority()).ok_or_else(bad)?;
        let target = DefaultResolver::host_and_port(scheme, authority).ok_or_else(bad)?;
        // Host names are case-insensitive: `Example.com` and `example.com`
        // share one answer.
        let key = target.to_ascii_lowercase();
        let addrs = match cached(&key) {
            Some(addrs) => addrs,
            None => {
                // IPv4 first: LazyOS has no IPv6 yet and std connects in
                // this order.
                let mut addrs: Vec<SocketAddr> = target
                    .to_socket_addrs()
                    .map_err(|_| Error::HostNotFound)?
                    .collect();
                addrs.sort_by_key(SocketAddr::is_ipv6);
                addrs.truncate(MAX_ADDRS);
                if addrs.is_empty() {
                    return Err(Error::HostNotFound);
                }
                remember(&key, &addrs);
                addrs
            }
        };
        let mut out = self.empty();
        for addr in addrs {
            out.push(addr);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(last: u8) -> Vec<SocketAddr> {
        vec![SocketAddr::from(([10, 0, 0, last], 443))]
    }

    #[test]
    fn an_answer_is_reused_until_its_ttl() {
        let mut answers = Answers::default();
        let t0 = Instant::now();
        answers.put("a:443", addr(1), t0);
        assert_eq!(
            answers.get("a:443", t0 + Duration::from_secs(59)),
            Some(addr(1))
        );
        assert_eq!(answers.get("a:443", t0 + TTL), None);
        assert_eq!(answers.get("b:443", t0), None);
    }

    #[test]
    fn the_map_stays_capped_and_drops_the_oldest() {
        let mut answers = Answers::default();
        let t0 = Instant::now();
        for i in 0..MAX_ENTRIES + 10 {
            let at = t0 + Duration::from_millis(i as u64);
            answers.put(&format!("h{i}:443"), addr(1), at);
        }
        assert_eq!(answers.map.len(), MAX_ENTRIES);
        let now = t0 + Duration::from_secs(1);
        assert_eq!(answers.get("h0:443", now), None, "oldest evicted");
        assert!(answers
            .get(&format!("h{}:443", MAX_ENTRIES + 9), now)
            .is_some());
    }

    #[test]
    fn a_failed_host_is_forgotten_on_every_port() {
        let mut answers = Answers::default();
        let t0 = Instant::now();
        answers.put("a.example:443", addr(1), t0);
        answers.put("a.example:80", addr(1), t0);
        answers.put("b.example:443", addr(2), t0);
        answers.forget(name_of("a.example:443"));
        assert_eq!(answers.get("a.example:443", t0), None);
        assert_eq!(answers.get("a.example:80", t0), None);
        assert_eq!(answers.get("b.example:443", t0), Some(addr(2)));
        assert_eq!(name_of("a.example"), "a.example");
    }

    #[test]
    fn expired_answers_are_swept_on_put() {
        let mut answers = Answers::default();
        let t0 = Instant::now();
        answers.put("old:443", addr(1), t0);
        answers.put("new:443", addr(2), t0 + TTL + Duration::from_secs(1));
        assert_eq!(answers.map.len(), 1);
    }
}
