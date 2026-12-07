//! Idle connection reuse against a local plain-HTTP server: a kept
//! connection carries the next GET, and a GET that meets a kept connection
//! the server closed under it is sent again on a fresh one.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use lazyhttps::{Http, HttpOptions, Roots};

/// Read one request head (the tests send no bodies).
fn read_head(stream: &mut TcpStream) -> bool {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return false,
        }
    }
    true
}

fn answer(stream: &mut TcpStream, body: &str) {
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).unwrap();
}

fn client() -> Http {
    Http::new(Roots::Pem(Arc::new(Vec::new())), HttpOptions::default())
}

#[test]
fn a_kept_connection_carries_the_next_get() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        for body in ["one", "two"] {
            assert!(read_head(&mut conn));
            answer(&mut conn, body);
        }
    });
    let http = client();
    assert_eq!(http.get(&url, &[]).unwrap().body, b"one");
    assert_eq!(http.get(&url, &[]).unwrap().body, b"two");
    server.join().unwrap();
}

#[test]
fn a_get_on_a_connection_closed_under_it_is_sent_again() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut kept, _) = listener.accept().unwrap();
        assert!(read_head(&mut kept));
        answer(&mut kept, "first");
        // The next request arrives on the kept connection and the server
        // closes it without an answer, as one whose keep-alive just ran out.
        assert!(read_head(&mut kept));
        drop(kept);
        let (mut fresh, _) = listener.accept().unwrap();
        assert!(read_head(&mut fresh));
        answer(&mut fresh, "again");
    });
    let http = client();
    assert_eq!(http.get(&url, &[]).unwrap().body, b"first");
    let second = http
        .get(&url, &[])
        .expect("sent again on a fresh connection");
    assert_eq!(second.body, b"again");
    server.join().unwrap();
}
