//! What the chain says about making an item: the currencies of a price, by the
//! names that people know.
use super::*;

/// Settings that list no currencies call the chain's own coin "native". People
/// know it by the name that the same settings give the chain's coin. When that
/// cannot be read, the word stays: it is unclear and not wrong.
async fn name_native_pay_token(
    state: &GatewayState,
    source: &mut ResolvedProtectedContentCreatorMintSource,
) {
    let mut unnamed = source.pay_tokens.iter_mut().filter(|token| {
        token.symbol == "native" && token.address == RUNTIME_CUSTODY_NATIVE_PAY_TOKEN
    });
    let Some(token) = unnamed.next() else {
        return;
    };
    let chains = wallet_chain_provider_data(state, serde_json::json!({"op": "networks"})).await;
    let chains = chains.unwrap_or_default();
    let mut rows = chains["networks"].as_array().into_iter().flatten();
    let chain = rows.find(|row| row["id"] == source.network.as_str());
    if let Some(coin) = chain.and_then(|row| row["native_symbol"].as_str()) {
        token.symbol = coin.to_string();
    }
}

pub(in crate::api::gateway) async fn resolve_runtime_custody_creator_mint_source(
    state: &GatewayState,
) -> anyhow::Result<ResolvedProtectedContentCreatorMintSource> {
    let response = wallet_chain_provider_data(
        state,
        serde_json::json!({
            "op": "describe_protected_content_creator_mint_source",
        }),
    )
    .await
    .map_err(creator_mint_unavailable!())?;
    let mut source: ResolvedProtectedContentCreatorMintSource =
        serde_json::from_value(response).map_err(creator_mint_unavailable!())?;
    name_native_pay_token(state, &mut source).await;
    if source.schema != "elastos.chain.protected-content-creator-mint-source/v1"
        || source.abi != "elacity_mint_v1"
        || source.function != "mint(string,uint16,bytes,bytes)"
        || wallet_chain_namespace_network(&source.chain_namespace) != Some(source.network.as_str())
    {
        return Err(creator_mint_unavailable_missing!()());
    }
    // No channel to validate: the source describes a deployment, and a mint
    // settles on the channel its creator chose. What it does offer is the set
    // of tokens a sale may be priced in, and every one of those has to be an
    // address this Runtime can encode.
    for pay_token in &source.pay_tokens {
        validate_wallet_evm_address(&pay_token.address, "creator pay token")
            .map_err(creator_mint_unavailable!())?;
    }
    Ok(source)
}
