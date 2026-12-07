//! Which URLs a client may request.

use ureq::http;

/// Starts the message of a request the [`Policy`] refused, so a caller can
/// tell a refusal from a network failure.
pub const REFUSED: &str = "refused: ";

/// Which URLs a client may request. The default is LazySky's: any host,
/// `http` or `https`. LazyAgent's is [`Policy::https_hosts`].
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// `None` allows every host. An entry is a bare host (port 443 only) or
    /// `host:port` (that port only).
    hosts: Option<Vec<String>>,
}

impl Policy {
    /// `https` only, to the listed hosts only.
    pub fn https_hosts(hosts: &[&str]) -> Policy {
        Policy {
            hosts: Some(hosts.iter().map(|h| h.to_ascii_lowercase()).collect()),
        }
    }

    /// Whether `url` may be requested. A refusal says why, in words.
    pub fn check(&self, url: &str) -> Result<(), String> {
        let uri: http::Uri = url
            .parse()
            .map_err(|_| format!("not a usable URL: {url}"))?;
        let scheme = uri.scheme_str().unwrap_or("").to_ascii_lowercase();
        let Some(allowed) = &self.hosts else {
            return match scheme.as_str() {
                "http" | "https" => Ok(()),
                _ => Err(format!("cannot fetch {url} (only http and https)")),
            };
        };
        let authority = uri
            .authority()
            .ok_or_else(|| format!("not a usable URL: {url}"))?;
        let shown = authority.as_str().rsplit('@').next().unwrap_or("");
        if scheme != "https" {
            return Err(format!("{REFUSED}{shown}: only https is allowed"));
        }
        if authority.as_str().contains('@') {
            return Err(format!(
                "{REFUSED}{shown}: a URL with a user name is refused"
            ));
        }
        let host = authority.host().to_ascii_lowercase();
        let port = authority.port_u16().unwrap_or(443);
        let ok = allowed.iter().any(|entry| match entry.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                h == host && p.parse() == Ok(port)
            }
            _ => *entry == host && port == 443,
        });
        if ok {
            Ok(())
        } else {
            Err(format!(
                "{REFUSED}{shown}: this host is not on the allowed list"
            ))
        }
    }
}
