import "./words.js";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
import { eligibleTextOffers, offerSelectionFacts } from "./model-contract.js";

export const REMOTE_MODEL_ID = /^remote:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_.:-]{1,160}$/;

// A projection of the current Runtime reply, never a saved catalogue.
export function sharedModelOffers(payload, now = Date.now() / 1000) {
  const data = payload?.data ?? payload;
  if (!Array.isArray(data?.offers) || data.offers.length > 1024) throw new Error(say.english("marketplace.model_offers_unavailable"));
  const seen = new Set();
  return eligibleTextOffers(data).filter(offer => {
    if (!offer.remote_service || offer.operation !== "text.generate") return false;
    if (!REMOTE_MODEL_ID.test(offer.id) || seen.has(offer.id)
        || offer.id.split(":")[1] !== offer.remote_service.grant_id
        || !Number.isSafeInteger(offer.remote_service.expires_at)
        || offer.remote_service.expires_at <= now) throw new Error(say.english("marketplace.invalid_shared_model_offer"));
    seen.add(offer.id);
    return true;
  }).map(offer => ({
    id: offer.id, title: offer.title, owner: offer.remote_service.display_name || say("marketplace.provider_home"),
    expiresAt: offer.remote_service.expires_at, facts: offerSelectionFacts(offer),
  }));
}

const MODEL_FIT_LABELS = { fits: say("marketplace.fits_this_home"), insufficient: say("marketplace.needs_more_memory"), unavailable: say("marketplace.memory_not_checked") };
// Home verifies who signs its own release. The publisher of any other app is
// one the owner approved by key, and nobody verified more than that key.
export function detailPublisher(app) {
  if (app.publisherKey) {
    return `${app.publisherApproved ? say("marketplace.publisher_you_approved") : say("marketplace.publisher_no_longer_approved")} · ${app.publisherKey}`;
  }
  return app.developer ? say("marketplace.verified_publisher") : "";
}
export function rowSubtitle(app) {
  if (!app.modelCid) return detailPublisher(app);
  const fit = Object.hasOwn(MODEL_FIT_LABELS, app.modelFit) ? MODEL_FIT_LABELS[app.modelFit] : "";
  return [formatBytes(app.contentBytes), fit].filter(Boolean).join(" · ");
}
