//! What a program beside Home tells it over HTTP about its waiting questions.
#![cfg(all(feature = "serde", unix))]

use std::io::{BufRead, Read, Write};

use elastos_guest::runtime::{RuntimeClient, RuntimeRequest, RuntimeResponse};

/// A program that has waited long enough tells Home, so its question does
/// not stay in front of the owner.
#[test]
fn a_question_is_taken_back_when_the_program_stops_waiting() {
    let home = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = home.local_addr().unwrap();
    // The client reads its way to Home from the environment. This is the only
    // test of this program, so nobody else reads or sets it.
    for other in [
        "ELASTOS_CARRIER_HOSTCALL",
        "ELASTOS_CARRIER_FIFOS",
        "ELASTOS_CARRIER_PATH",
    ] {
        std::env::remove_var(other);
    }
    std::env::set_var("ELASTOS_API", format!("http://{address}"));
    std::env::set_var("ELASTOS_TOKEN", "session");
    let served = std::thread::spawn(move || {
        let mut heard: Vec<String> = Vec::new();
        for call in home.incoming() {
            let mut call = call.unwrap();
            let mut reader = std::io::BufReader::new(call.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    length = value.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = r#"{"status":"pending","request_id":"r-1"}"#;
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
            call.write_all(format!("{head}{body}").as_bytes()).unwrap();
            if first.starts_with("GET /end ") {
                return heard;
            }
            heard.push(first.trim_end().to_string());
        }
        heard
    });
    let ask = RuntimeRequest::RequestCapability {
        resource: "localhost://Local/a.md".into(),
        action: "read".into(),
        reason: String::new(),
    };
    let answer = RuntimeClient::new().call(ask).unwrap();
    assert!(matches!(answer, RuntimeResponse::Error { code, .. } if code == "timeout"));
    // This call ends the Home of the test, whatever the program told it.
    let mut end = std::net::TcpStream::connect(address).unwrap();
    end.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    end.write_all(b"GET /end HTTP/1.1\r\n\r\n").unwrap();
    end.read_to_end(&mut Vec::new()).unwrap();
    let heard = served.join().unwrap();
    assert_eq!(heard[0], "POST /api/capability/request HTTP/1.1");
    assert_eq!(
        heard.last().unwrap(),
        "DELETE /api/capability/request/r-1 HTTP/1.1"
    );
}
