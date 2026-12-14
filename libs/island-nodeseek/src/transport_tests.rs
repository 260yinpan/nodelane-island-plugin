use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

const DEMO: &str = "session=fixture";

fn server() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/messages", listener.local_addr().unwrap());
    (listener, url)
}

fn check_request(peer: &TcpStream, expected: &str) {
    peer.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let mut lines = BufReader::new(peer).lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), "GET /messages HTTP/1.1");
    let headers = lines
        .take_while(|line| !line.is_empty())
        .map(|line| line.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let mut auth = headers.iter().filter(|line| line.starts_with("cookie:"));
    if !expected.is_empty() {
        assert_eq!(auth.next().unwrap(), &format!("cookie: {expected}"));
    }
    assert!(auth.next().is_none());
    assert!(
        !headers
            .iter()
            .any(|line| line.starts_with("authorization:"))
    );
}

#[test]
fn two_reads_reuse_the_connection_and_do_not_adopt_response_credentials() {
    let (listener, url) = server();
    let (first_cancel, first) = channel();
    let sessions = [DEMO, "session=next"];
    let server = thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        for expected in sessions {
            check_request(&peer, expected);
            if expected == sessions[1] {
                first_cancel.cancel();
            }
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: sid=ignored; Path=/\r\n\r\n{}").unwrap();
        }
        drop(peer);
        for _ in 0..2 {
            let (mut peer, _) = listener.accept().unwrap();
            check_request(&peer, "");
            peer.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: old=fixture; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    let mut client = Client::default();
    for (session, pending) in sessions.into_iter().zip([first, channel().1]) {
        assert_eq!(
            client.request(url.clone(), session, &pending, TIMEOUT_MS),
            Ok(b"{}".to_vec())
        );
    }
    drop(client);
    // 通用 HTTP 的独占会话不能继承前次凭据，析构时也要释放最后一个回调。
    for _ in 0..2 {
        let req = Request {
            url: url.clone(),
            method: "GET".into(),
            headers: vec![],
            body: vec![],
            timeout: 5000,
            disable: 0,
            body_status: None,
        };
        let pending = channel().1;
        let reply = winhttp::Client::default().send(req, &pending, 1).unwrap();
        assert_eq!(reply.status, 200);
        pending.assert_released();
    }
    server.join().unwrap();
}

#[test]
fn timeout_closes_an_incomplete_request() {
    let (listener, url) = server();
    let server = thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        check_request(&peer, DEMO);
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n{")
            .unwrap();
        match peer.read(&mut [0]) {
            Ok(0) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) => {}
            _ => panic!("request was not closed"),
        }
    });
    assert_eq!(
        Client::default().request(url, DEMO, &channel().1, 1500),
        Err(("timeout", None))
    );
    server.join().unwrap();
}

#[test]
fn only_known_reads_and_single_line_authorizations_are_accepted() {
    let mut client = Client::default();
    for kind in [
        "login",
        "post",
        "message_open",
        "logout",
        "https://other.invalid/",
    ] {
        assert_eq!(client.get(kind, DEMO, &channel().1), Err(("invalid", None)));
    }
    let (listener, url) = server();
    for value in ["", "a\r\nX: injected", "x\0y", "x;y"] {
        assert_eq!(
            client.request(url.clone(), value, &channel().1, TIMEOUT_MS),
            Err(("unauthorized", None))
        );
    }
    let (cancel, pending) = channel();
    cancel.cancel();
    assert_eq!(
        client.request(url, DEMO, &pending, TIMEOUT_MS),
        Err(("cancelled", None))
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn authorization_and_transport_errors_are_distinct() {
    for (status, headers, reason) in [
        (200, "CF-Mitigated: challenge", "blocked"),
        (200, "Content-Type: text/html; charset=utf-8", "blocked"),
        (307, "Location: /signIn.html?next=home", "expired"),
        (429, "Retry-After: invalid", "limited"),
        (503, "", "network"),
    ] {
        let reply = Response {
            status,
            headers: format!("HTTP/1.1\r\n{headers}\r\n"),
            body: b"private".to_vec(),
        };
        assert_eq!(classify(reply, false), Err((reason, None)));
    }
    assert_eq!(retry_after("0"), Some(0));
    assert_eq!(retry_after(" 3 "), Some(3000));
    assert_eq!(retry_after("99999999999999999999999"), Some((1 << 53) - 1));
    assert_eq!(retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    assert_eq!(retry_after("3\0x"), None);
}
