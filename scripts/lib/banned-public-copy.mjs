// The one public-copy ban list. The entropy check and the journey helper both
// use this expression so a wording change cannot land in only one of them.
export const BANNED_PUBLIC_COPY = new RegExp(
  "\\b(runtime mirror|permissioned runtime|projection|schema|derived facts?"
    + "|runtime facts?|capsules?|providers?|capabilit(?:y|ies)|affordances?"
    + "|authority boundary|provider boundary|gate preview|runtime-owned"
    + "|host-loaded|structured home intents?|provider operation|launch token|hostcall)\\b",
  "i",
);
