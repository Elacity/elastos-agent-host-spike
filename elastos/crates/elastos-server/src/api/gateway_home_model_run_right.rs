//! Whether a contact may ask a model here, and still have a run that they opened.

use super::*;

/// Destination authority for a remote model operation. The grant must have
/// been issued by this Runtime, stay approved and shared, and the requester
/// must still be an accepted contact whose device key matches the Carrier
/// source endpoint.
pub(crate) fn authorize_home_service_model(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    source: &iroh::PublicKey,
    grant_id: &str,
    requester_principal_id: &str,
    now: u64,
) -> anyhow::Result<super::super::ModelServiceGrant> {
    let shared = |context: &HomeLaunchTokenContext| {
        let shared = home_services_local_model_shared(data_dir, context)?
            || crate::api::any_hosted_model_shared(data_dir);
        if !shared {
            // Those two also say no when they cannot read.
            strict_services_selection_state(data_dir, context)?;
            crate::api::model_provider_config::shared_hosted_offers(data_dir)?;
        }
        Ok(shared)
    };
    let who = (source, requester_principal_id);
    model_grant_while_shared(data_dir, network, who, grant_id, now, &shared)
}

/// Whether the contact who opened this run may still have it. The function that
/// admitted the run decides this too, and here it asks for the one offer that the
/// run uses. So a file about other models that cannot be read keeps no run open.
/// An error means that Home cannot tell now.
pub(in crate::api::gateway) fn model_run_may_go_on(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    run: &super::super::gateway_model_service::RemoteModelRunRecord,
    now: u64,
) -> anyhow::Result<bool> {
    use super::super::gateway_model_service::ModelAccessRefused;
    use crate::api::model_provider_config as models;
    let source = crate::carrier::did_to_public_key(&run.source_endpoint_did)
        .ok_or_else(|| anyhow::anyhow!("model run requester identity invalid"))?;
    let hosted = match run.offer_is_hosted {
        Some(hosted) => hosted,
        // A run from before Home wrote this down.
        None => models::listed_offers_hosted(data_dir)?
            .get(&run.offer_id)
            .copied()
            .unwrap_or_else(|| models::is_hosted_offer_id(&run.offer_id)),
    };
    let shared = |owner: &HomeLaunchTokenContext| {
        if hosted {
            let offers = models::shared_hosted_offers(data_dir)?;
            return Ok(offers.iter().any(|(id, _)| *id == run.offer_id));
        }
        Ok(strict_services_selection_state(data_dir, owner)?
            .local_offer_ids
            .contains(super::super::MODEL_LOCAL_OFFER))
    };
    let who = (&source, run.requester_principal_id.as_str());
    match model_grant_while_shared(data_dir, network, who, &run.grant_id, now, &shared) {
        Ok(grant) => Ok(grant.approved_offer_ids.contains(&run.offer_id)
            && (!hosted || grant.provider_may_share_hosted)),
        Err(err) if err.is::<ModelAccessRefused>() => Ok(false),
        Err(err) => Err(err),
    }
}
