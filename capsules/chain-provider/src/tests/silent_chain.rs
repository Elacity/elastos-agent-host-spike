//! One queue serves every chain, so a chain that does not answer must not hold
//! up the others: plain reads end soon, and after a silence they are refused at
//! once for a while. The steps of a payment are always tried.

use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

static CLOCK: AtomicU64 = AtomicU64::new(0);

/// A source that takes every connection. It answers what `answers` names, and
/// to everything else it says nothing and keeps the connection open.
fn source(answers: &'static [(&'static str, &'static str)]) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let Some(body) = read_http_request(&mut stream) else {
                continue;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            let rpc: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match answers.iter().find(|(method, _)| rpc["method"] == *method) {
                Some((_, result)) => {
                    let body = json!({"jsonrpc": "2.0", "id": 1, "result": result});
                    write_http_reply(&mut stream, "200 OK", "", &body.to_string());
                }
                None => held.push(stream),
            }
        }
    });
    (url, asked)
}

fn provider(networks: &[(&str, &str, &str)]) -> ChainProvider {
    let networks = networks.iter().map(|(id, kind, url)| {
        json!({"id": id, "display_name": id, "kind": kind, "chain_id": 20, "native_symbol": "ELA",
            "provider": "test", "mainnet": false, "explorer_url": null, "rpc_url": url})
    });
    let mut provider = ChainProvider::new();
    let config = json!({"networks": networks.collect::<Vec<_>>()});
    assert!(matches!(
        provider.handle(Request::Init { config }),
        Response::Ok { .. }
    ));
    provider.set_transport_timeout_for_test(Duration::from_millis(300));
    provider
}

const ADDRESS: &str = "0x0000000000000000000000000000000000000001";

fn balance(network: &str) -> Request {
    Request::Balance {
        network: network.to_string(),
        address: ADDRESS.to_string(),
        block: None,
    }
}

fn gas_price(network: &str) -> Request {
    Request::GasPrice {
        network: network.to_string(),
    }
}

fn logs(network: &str) -> Request {
    Request::Logs {
        network: network.to_string(),
        filter: json!({"fromBlock": "0x1", "toBlock": "latest"}),
    }
}

#[test]
fn a_silent_chain_does_not_hold_up_the_others() {
    const NOW: u64 = 1_000_000;
    CLOCK.store(NOW, Ordering::SeqCst);
    let (silent, asked) = source(&[]);
    let (other, _) = source(&[("eth_getBalance", "0x2a")]);
    let mut provider = provider(&[
        ("esc-local", "evm_json_rpc", &silent),
        ("base-local", "evm_json_rpc", &other),
    ]);
    provider.now_unix_seconds = || CLOCK.load(Ordering::SeqCst);
    let asked = || asked.load(Ordering::SeqCst);
    // A plain read never waits as long as the step of a payment.
    assert!(provider.plain_read_timeout <= Duration::from_secs(5));

    assert_eq!(
        error_code(provider.handle(balance("esc-local"))),
        "upstream_unreachable"
    );
    assert_eq!(asked(), 1);
    // What a page asks every few seconds is refused without asking the chain.
    for _ in 0..10 {
        for request in [
            balance("esc-local"),
            gas_price("esc-local"),
            logs("esc-local"),
        ] {
            assert_eq!(error_code(provider.handle(request)), "upstream_unreachable");
        }
    }
    assert_eq!(asked(), 1);
    assert_eq!(
        ok_data(provider.handle(balance("base-local")))["balance_hex"],
        "0x2a"
    );

    // The steps of a payment are tried all the same.
    let prepare = Request::PrepareTransaction {
        network: "esc-local".to_string(),
        from: ADDRESS.to_string(),
        to: ADDRESS.to_string(),
        value: "0x1".to_string(),
        data: None,
        with_funds: true,
    };
    assert!(matches!(provider.handle(prepare), Response::Error { .. }));
    assert_eq!(asked(), 2);
    let broadcast = Request::BroadcastTransaction {
        network: "esc-local".to_string(),
        signed_transaction: "0x02f8".to_string(),
    };
    assert!(matches!(provider.handle(broadcast), Response::Error { .. }));
    assert_eq!(asked(), 3);

    // After the pause the chain is asked again, also when the clock went back.
    for now in [NOW + 30, NOW - 3600] {
        let before = asked();
        CLOCK.store(now, Ordering::SeqCst);
        assert!(matches!(
            provider.handle(balance("esc-local")),
            Response::Error { .. }
        ));
        assert_eq!(asked(), before + 1, "at {now}");
    }
}

/// A question that takes the chain long is paused. Balances are not.
#[test]
fn a_long_question_does_not_make_the_chain_silent() {
    let (url, asked) = source(&[("eth_getBalance", "0x2a"), ("eth_gasPrice", "0x1")]);
    let mut provider = provider(&[("esc-local", "evm_json_rpc", &url)]);
    provider.now_unix_seconds = || 1_000_000;
    for _ in 0..3 {
        assert!(matches!(
            provider.handle(logs("esc-local")),
            Response::Error { .. }
        ));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(
        ok_data(provider.handle(balance("esc-local")))["balance_hex"],
        "0x2a"
    );
    ok_data(provider.handle(gas_price("esc-local")));
}

#[test]
fn a_silent_bitcoin_source_is_asked_once() {
    let (url, asked) = source(&[]);
    let mut provider = provider(&[("btc-local", "bitcoin_rest", &url)]);
    provider.now_unix_seconds = || 1_000_000;
    for _ in 0..3 {
        let request = Request::Balance {
            network: "btc-local".to_string(),
            address: "bc1q9vza2e8x573nczrlzms0wvx3gsqjx7vavgkx0l".to_string(),
            block: None,
        };
        assert!(matches!(provider.handle(request), Response::Error { .. }));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}
