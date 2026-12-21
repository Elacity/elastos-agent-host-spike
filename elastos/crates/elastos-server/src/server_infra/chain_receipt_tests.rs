// Replay receipt reads through the library proxy (managed_spend_tests).
// A mined transaction needs another receipt read, never an automatic second mint.
#[tokio::test]
async fn chain_creator_mint_across_resolver_change() {
    use elastos_server::managed::ChainOpen;
    use managed::Endpoint;
    use managed_tests::{HOME, LIMIT, RUNTIME};
    use provider::{Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse};
    use serde_json::{json, Value};
    use std::os::unix::net::UnixStream;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::time::timeout;

    struct Receipts(AtomicUsize);

    #[async_trait::async_trait]
    impl Provider for Receipts {
        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }
        fn name(&self) -> &'static str {
            "chain"
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            assert_eq!(request["op"], "resolve_protected_content_mint_receipt");
            assert_eq!(request["hash"], "0x1234");
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Err(ProviderError::Provider("chain_resolver_changed".into())),
                2 => Err(ProviderError::Provider("private fixture detail".into())),
                3 => {
                    Ok(json!({"status":"error","code":"invalid_receipt","message":"wrong creator"}))
                }
                4 => Ok(json!({"status":"ok","data":{"minted":true}})),
                _ => panic!("request replayed"),
            }
        }
    }
    let (stream, peer) = UnixStream::pair().unwrap();
    let close = stream.try_clone().unwrap();
    let client = Endpoint {
        peer: RUNTIME,
        stream,
    };
    let mut wire = Endpoint {
        peer: HOME,
        stream: peer,
    }
    .chain_stream()
    .unwrap();
    let home = Arc::new(ProviderRegistry::new());
    let runtime = ProviderRegistry::new();
    let provider = Arc::new(Receipts(AtomicUsize::new(0)));
    runtime
        .register_sub_provider("chain", provider.clone())
        .await
        .unwrap();
    let serve = async {
        let ChainOpen::Chain { home } =
            serde_json::from_slice(&managed::proxy::line(&mut wire).await.unwrap()).unwrap();
        assert_eq!(home, HOME);
        managed::proxy::relay_chain(&mut wire, HOME, RUNTIME, &runtime)
            .await
            .unwrap_err();
    };
    let caller = async {
        while home.sub_provider_schemes().await.is_empty() {
            tokio::task::yield_now().await;
        }
        let op = "resolve_protected_content_mint_receipt";
        let receipt = json!({"op":op,"network":"base","hash":"0x1234","creator":"a","ledger":"b","token_uri":"ipfs://token","op_type_code":1});
        managed_tests::assert_mint_receipts(home.clone(), receipt).await;
        assert_eq!(provider.0.load(Ordering::SeqCst), 5);
        close.shutdown(std::net::Shutdown::Both).unwrap();
    };
    let ((), result, ()) = timeout(LIMIT, async {
        tokio::join!(serve, client.follow_chain(HOME, &home), caller)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(home.sub_provider_schemes().await.is_empty());
}
