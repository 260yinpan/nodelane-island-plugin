use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

const DEMO: (&str, &str) = ("session=fixture", "fixture client/1");

fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(TIMEOUT_MS)
}

fn grant((header, agent): (&str, &str)) -> Result<session::Grant, &'static str> {
    let (name, value) = header.split_once('=').unwrap();
    session::Grant::new(name, &value.encode_utf16().collect::<Vec<_>>(), 0, agent)
}

fn server() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/messages", listener.local_addr().unwrap());
    (listener, url)
}

fn check_request(peer: &TcpStream, (expected, agent): (&str, &str)) {
    peer.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let mut lines = BufReader::new(peer).lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), "GET /messages HTTP/1.1");
    let headers = lines
        .take_while(|line| !line.is_empty())
        .map(|line| line.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let mut auth = headers.iter().filter(|line| line.starts_with("cookie:"));
    assert_eq!(auth.next().unwrap(), &format!("cookie: {expected}"));
    assert!(auth.next().is_none());
    assert!(headers.contains(&format!("user-agent: {agent}")));
    assert!(headers.contains(&"referer: https://www.nodeseek.com/notification".into()));
    assert!(headers.contains(&"accept: application/json, text/plain, */*".into()));
    assert!(headers.contains(&"x-requested-with: xmlhttprequest".into()));
    assert!(headers.contains(&"accept-language: zh-cn,zh;q=0.9,en;q=0.8".into()));
    assert!(headers.contains(&"sec-fetch-mode: cors".into()));
    assert!(
        headers
            .iter()
            .any(|h| h.starts_with("accept-encoding:") && h.contains("gzip"))
    );
    assert!(
        !headers
            .iter()
            .any(|line| line.starts_with("authorization:"))
    );
}

#[test]
fn reusable_pool_keeps_cancellation_and_credentials_per_request() {
    let (listener, url) = server();
    let url = url.replace("127.0.0.1", "www.nodeseek.com");
    let mut client = Client::default();
    let (first_cancel, first) = client.channel();
    let sessions = [DEMO, ("session=next", "fixture client/2")];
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
        for expected in sessions {
            let (mut peer, _) = listener.accept().unwrap();
            check_request(&peer, expected);
            peer.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: old=fixture; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    for (session, pending) in sessions.into_iter().zip([first, client.channel().1]) {
        assert_eq!(
            client
                .request(
                    "message",
                    &url,
                    &grant(session).unwrap(),
                    None,
                    &pending,
                    deadline()
                )
                .map(|r| r.body),
            Ok(b"{}".to_vec())
        );
    }
    drop(client);
    // 不同连接池不继承前一账号的授权。
    for session in sessions {
        let mut client = Client::default();
        assert_eq!(
            client
                .request(
                    "message",
                    &url,
                    &grant(session).unwrap(),
                    None,
                    &client.channel().1,
                    deadline()
                )
                .map(|r| r.body),
            Ok(Vec::new())
        );
    }
    server.join().unwrap();
}

#[test]
fn proxy_refusal_is_not_a_site_challenge() {
    let (listener, _) = server();
    let mut easy = request(
        "counts",
        &site::url("counts", None, None).unwrap(),
        DEMO.0,
        DEMO.1,
        Duration::from_secs(5),
    )
    .unwrap();
    easy.proxy(&format!("http://{}", listener.local_addr().unwrap()))
        .unwrap();
    easy.noproxy("").unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
        assert!(lines.next().unwrap().starts_with("CONNECT "));
        assert!(
            lines
                .take_while(|l| !l.is_empty())
                .all(|l| !l.to_ascii_lowercase().starts_with("cookie:"))
        );
        socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
    });
    let client = Client::default();
    assert_eq!(
        client
            .transfer(
                easy,
                &client.channel().1,
                Instant::now() + Duration::from_secs(5)
            )
            .err(),
        Some(NETWORK)
    );
    server.join().unwrap();
}

#[test]
fn transient_gateway_failure_recovers_but_challenge_and_retry_after_stop() {
    let (listener, url) = server();
    let server = thread::spawn(move || {
        for status in [
            "502 Bad Gateway",
            "200 OK",
            "503 Unavailable\r\ncf-mitigated: challenge",
            "503 Unavailable\r\nRetry-After: 5",
        ] {
            let (mut peer, _) = listener.accept().unwrap();
            check_request(&peer, DEMO);
            write!(
                peer,
                "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
        }
    });
    let mut client = Client::default();
    let demo = grant(DEMO).unwrap();
    let mut read = || {
        let (_cancel, pending) = client.channel();
        client
            .request("message", &url, &demo, None, &pending, deadline())
            .map(|r| r.body)
    };
    assert_eq!(read(), Ok(b"{}".to_vec()));
    assert_eq!(read(), Err(("blocked", None)));
    assert_eq!(read(), Err(("limited", Some(5000))));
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
    let mut client = Client::default();
    assert_eq!(
        client
            .request(
                "message",
                &url,
                &grant(DEMO).unwrap(),
                None,
                &client.channel().1,
                Instant::now() + Duration::from_millis(1500)
            )
            .err(),
        Some(("timeout", None))
    );
    server.join().unwrap();
}

#[test]
fn only_known_requests_and_single_line_authorizations_are_accepted() {
    let mut client = Client::default();
    let demo = grant(DEMO).unwrap();
    for kind in [
        "login",
        "post",
        "message_open",
        "sign",
        "sign_random&other=true",
        "logout",
        "https://other.invalid/",
    ] {
        assert_eq!(
            client.send(kind, &demo, &client.channel().1).err(),
            Some(("invalid", None))
        );
    }
    let (listener, url) = server();
    for value in [
        ("session=", DEMO.1),
        ("session=a\r\nX: injected", DEMO.1),
        ("session=x\0y", DEMO.1),
        ("session=x;y", DEMO.1),
        (DEMO.0, "ua\r\nX: injected"),
    ] {
        assert!(grant(value).is_err());
    }
    let (cancel, pending) = client.channel();
    cancel.cancel();
    assert_eq!(
        client
            .request("message", &url, &demo, None, &pending, deadline())
            .err(),
        Some(("cancelled", None))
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
        let mut reply = Response::default();
        reply.header(b"HTTP/1.1 100 Continue\r\n");
        reply.header(b"Content-Type: text/html\r\n");
        reply.header(format!("HTTP/2 {status}\r\n").as_bytes());
        reply.header(headers.as_bytes());
        assert_eq!(classify(&reply, false), Err((reason, None)));
    }
    assert_eq!(retry_after("0"), Some(0));
    assert_eq!(retry_after(" 3 "), Some(3000));
    assert_eq!(retry_after("99999999999999999999999"), Some((1 << 53) - 1));
    assert_eq!(retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    assert_eq!(retry_after("3\0x"), None);
}
