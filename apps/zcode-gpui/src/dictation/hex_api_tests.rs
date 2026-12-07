use super::hex_api::*;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpListener;

#[test]
fn endpoint_needs_port_and_token() {
    assert_eq!(
        parse_endpoint(r#"{"port":60146,"token":"t","apiVersion":"2","pid":1}"#),
        Some(Endpoint {
            port: 60146,
            token: "t".into()
        })
    );
    assert_eq!(parse_endpoint(r#"{"port":0,"token":"t"}"#), None);
    assert_eq!(parse_endpoint(r#"{"port":70000,"token":"t"}"#), None);
    assert_eq!(parse_endpoint(r#"{"port":1,"token":""}"#), None);
    assert_eq!(parse_endpoint("not json"), None);
}

fn parse(raw: &str) -> (Head, Vec<u8>) {
    let mut reader = Cursor::new(raw.as_bytes().to_vec());
    let head = read_head(&mut reader).unwrap();
    let body = read_body(&mut reader, &head).unwrap();
    (head, body)
}

#[test]
fn reads_sized_chunked_and_close_delimited_bodies() {
    let (head, body) = parse("HTTP/1.1 201 Created\r\nContent-Length: 8\r\n\r\n{\"id\":1}trailing");
    assert_eq!(head.status, 201);
    assert_eq!(body, b"{\"id\":1}");
    let (head, body) = parse(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;x=1\r\npedia\r\n0\r\n\r\n",
    );
    assert!(head.chunked);
    assert_eq!(body, b"Wikipedia");
    let (head, body) = parse("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
    assert_eq!(head.status, 204);
    assert!(body.is_empty());
}

#[test]
fn maps_statuses_to_errors() {
    assert_eq!(to_result(204, b""), Ok(serde_json::Value::Null));
    assert_eq!(to_result(401, b""), Err(HexError::Unauthorized));
    assert_eq!(
        to_result(503, br#"{"code":"model-not-loaded"}"#),
        Err(HexError::Api {
            status: 503,
            code: "model-not-loaded".into()
        })
    );
    assert!(
        HexError::Api {
            status: 409,
            code: "stream-busy".into()
        }
        .message()
        .contains("busy")
    );
}

/// Serves one request on a loopback port and returns what the client sent.
fn serve_once(reply: &'static str) -> (Endpoint, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some(v) = line.strip_prefix("Content-Length: ") {
                length = v.trim().parse().unwrap();
            }
            request.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        request.push_str(&String::from_utf8_lossy(&body));
        reader.get_mut().write_all(reply.as_bytes()).unwrap();
        request
    });
    let endpoint = Endpoint {
        port,
        token: "secret".into(),
    };
    (endpoint, server)
}

#[test]
fn call_sends_auth_stream_token_and_body() {
    let (endpoint, server) =
        serve_once("HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\n{\"text\":\"Hi\"}");
    let stream = StreamRef {
        id: 3,
        owner: "hex_owner".into(),
    };
    let reply = endpoint
        .call("POST", "/streams/3/finish", Some(&stream), "", &[])
        .unwrap();
    assert_eq!(reply["text"], "Hi");
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /streams/3/finish HTTP/1.1\r\n"));
    assert!(request.contains("Authorization: Bearer secret\r\n"));
    assert!(request.contains("X-Hex-Stream-Token: hex_owner\r\n"));
    assert!(request.contains("Content-Length: 0\r\n"));
}

#[test]
fn events_hand_back_the_open_body() {
    let (endpoint, server) = serve_once(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"ready\"}\n\n",
    );
    let stream = StreamRef {
        id: 1,
        owner: "o".into(),
    };
    let reader = endpoint.events(&stream).unwrap();
    let lines: Vec<String> = reader.lines().map_while(Result::ok).collect();
    assert_eq!(lines[0], r#"data: {"type":"ready"}"#);
    assert!(
        server
            .join()
            .unwrap()
            .starts_with("GET /streams/1/events HTTP/1.1\r\n")
    );
}

#[test]
fn refused_connection_means_hex_is_not_running() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let endpoint = Endpoint {
        port,
        token: "t".into(),
    };
    assert_eq!(
        endpoint.call("GET", "/health", None, "", &[]),
        Err(HexError::NotRunning)
    );
}
