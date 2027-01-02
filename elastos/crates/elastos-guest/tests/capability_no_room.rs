//! What a program beside Home hears when Home has no room for its question.
#![cfg(all(feature = "serde", unix))]

use std::io::{Read, Write};

use elastos_guest::runtime::{RuntimeClient, RuntimeRequest, RuntimeResponse};

/// Home has no room for another question. The program hears that at once, and
/// does not wait for the answer to a question that nobody was asked.
#[test]
fn a_question_that_home_has_no_room_for_is_not_waited_for() {
    let home = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // The client reads its way to Home from the environment. This is the only
    // test of this program, so nobody else reads or sets it.
    for other in [
        "ELASTOS_CARRIER_HOSTCALL",
        "ELASTOS_CARRIER_FIFOS",
        "ELASTOS_CARRIER_PATH",
    ] {
        std::env::remove_var(other);
    }
    let api = format!("http://{}", home.local_addr().unwrap());
    std::env::set_var("ELASTOS_API", api);
    std::env::set_var("ELASTOS_TOKEN", "client");
    let served = std::thread::spawn(move || {
        let (mut call, _) = home.accept().unwrap();
        let (mut asked, mut part) = (Vec::new(), [0; 1024]);
        while !asked.ends_with(b"}") {
            let read = call.read(&mut part).unwrap();
            assert_ne!(read, 0, "the call ended early");
            asked.extend_from_slice(&part[..read]);
        }
        let said = r#"{"status":"unavailable","request_id":"r-1","reason":"no room"}"#;
        write!(call, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{said}").unwrap();
    });
    let ask = RuntimeRequest::RequestCapability {
        resource: "localhost://a".to_string(),
        action: "read".to_string(),
        reason: String::new(),
    };
    let answer = RuntimeClient::new().call(ask).unwrap();
    served.join().unwrap();
    let RuntimeResponse::Error { code, message } = answer else {
        panic!("nobody gave a permission");
    };
    assert_eq!(
        (code.as_str(), message.as_str()),
        ("unavailable", "no room")
    );
}
