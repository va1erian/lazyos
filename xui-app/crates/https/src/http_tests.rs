//! The client's URL rules, without the network.

use super::*;

#[test]
fn hosts_are_named_for_messages() {
    assert_eq!(host_of("https://bsky.social/xrpc/x?a=b"), "bsky.social");
    assert_eq!(host_of("http://127.0.0.1:8080"), "127.0.0.1:8080");
}

#[test]
fn redirects_are_followed_only_to_https_or_a_path_on_the_same_server() {
    let from = "https://video.bsky.app/watch/x/thumbnail.jpg?a=1";
    let go = |status, location| redirect_target(from, status, location);
    assert_eq!(
        go(302, "https://cdn.example/t.jpg").as_deref(),
        Some("https://cdn.example/t.jpg")
    );
    assert_eq!(
        go(301, "/other/t.jpg").as_deref(),
        Some("https://video.bsky.app/other/t.jpg")
    );
    assert_eq!(go(200, "https://cdn.example/t.jpg"), None, "not a redirect");
    assert_eq!(go(302, "http://cdn.example/t.jpg"), None, "no downgrade");
    assert_eq!(go(302, "//evil.example/t.jpg"), None, "scheme-relative");
    assert_eq!(go(302, "ftp://evil.example/t"), None);
    assert_eq!(go(304, "/x"), None);
}

#[test]
fn other_schemes_are_refused_before_the_network() {
    let http = Http::new(Roots::Pem(Arc::default()), HttpOptions::default());
    let err = http.get("ftp://example.org/x", &[]).unwrap_err();
    assert!(err.contains("only http and https"), "{err}");
}

#[test]
fn only_a_failure_to_connect_forgets_the_dns_answer() {
    let io = |kind| Error::Io(io::Error::from(kind));
    assert!(connect_failed(&Error::ConnectionFailed));
    assert!(connect_failed(&Error::Timeout(ureq::Timeout::Connect)));
    assert!(connect_failed(&io(io::ErrorKind::ConnectionRefused)));
    assert!(!connect_failed(&Error::Timeout(ureq::Timeout::RecvBody)));
    assert!(!connect_failed(&io(io::ErrorKind::ConnectionReset)));
}

#[test]
fn only_a_closed_connection_is_tried_again() {
    assert!(closed_under_us(io::ErrorKind::ConnectionReset));
    assert!(closed_under_us(io::ErrorKind::UnexpectedEof));
    assert!(!closed_under_us(io::ErrorKind::ConnectionRefused));
    assert!(!closed_under_us(io::ErrorKind::TimedOut));
}
