//! What the key keeper signs and seals: a closed list.
//!
//! Every signature that Home makes has a domain, the name of what is signed. Each
//! row says which key signs that, whom the question must name, and which format the
//! payload has. What is not here is refused, and so is a payload about another
//! person than the question names.

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::VerifyingKey;
use elastos_identity::{Person, Sealing, Signable};
use serde_json::Value;

/// Which of the kept keys signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signs {
    /// The key behind this Home's public name.
    Home,
    /// The key of a Profile or an agent.
    Seed,
    /// The key of the owner's custody pool.
    Pool,
    /// The key for the apps this Home offers.
    Publisher,
}

/// Whom the question names.
#[derive(Debug, Clone, Copy)]
enum Whom {
    /// Nobody: it is about Home.
    Home,
    /// The one in this field of the payload, or Home when the field is empty.
    Field(&'static str),
    /// Somebody. The payload does not say who.
    Anyone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Domain,
    Envelope,
    /// Both, for passes that an older app still reads.
    DomainOrEnvelope,
    Statement,
}

struct Row {
    domain: &'static str,
    form: Form,
    key: Signs,
    whom: Whom,
    /// Empty when the payload names none.
    schemas: &'static [&'static str],
}

const fn home(domain: &'static str, schemas: &'static [&'static str]) -> Row {
    Row {
        domain,
        form: Form::Domain,
        key: Signs::Home,
        whom: Whom::Home,
        schemas,
    }
}

const fn person(
    domain: &'static str,
    field: &'static str,
    schemas: &'static [&'static str],
) -> Row {
    Row {
        domain,
        form: Form::Domain,
        key: Signs::Home,
        whom: Whom::Field(field),
        schemas,
    }
}

const fn statement(domain: &'static str, key: Signs, whom: Whom) -> Row {
    Row {
        domain,
        form: Form::Statement,
        key,
        whom,
        schemas: &[],
    }
}

const ROWS: &[Row] = &[
    // Passes and approvals of a signed-in person.
    Row {
        form: Form::DomainOrEnvelope,
        ..person(
            "elastos.home.launch.v4",
            "principal_id",
            &["elastos.home.launch-token/v4"],
        )
    },
    person(
        "elastos.auth.passkey-step-up.v1",
        "principal_id",
        &["elastos.auth.passkey-step-up/v1"],
    ),
    // The record of what happened.
    person("elastos.audit.event.v1", "principal_id", &[]),
    home(
        "elastos.audit.chain-link.v1",
        &["elastos.audit.chain-link/v1"],
    ),
    home(
        "elastos.audit.chain-state.v1",
        &["elastos.audit.chain-state/v1"],
    ),
    home(
        "elastos.audit.chain-anchor.v1",
        &["elastos.audit.chain-anchor/v1"],
    ),
    home(
        "elastos.audit.chain-activation.v2",
        &["elastos.audit.chain-activation/v2"],
    ),
    home("elastos.audit.owner-list.v1", &[]),
    home("elastos.agent.records.pending.v1", &[]),
    // Between people.
    person(
        "elastos.collaboration.message.v1",
        "sender_profile_did",
        &["elastos.collaboration.message/v1"],
    ),
    home(
        "elastos.collaboration.acceptance-receipt.v1",
        &["elastos.collaboration.acceptance-receipt/v1"],
    ),
    home(
        "elastos.collaboration.transport-frame.sig/v1",
        &["elastos.collaboration.transport-frame/v1"],
    ),
    person(
        "elastos.people.contact-decision-receipt.v1",
        "recipient_profile_did",
        &["elastos.people.contact-decision-receipt/v1"],
    ),
    person(
        "elastos.commands.home-proof.v1",
        "person",
        &["elastos.commands.home-proof/v1"],
    ),
    person(
        "elastos.number.line.v1",
        "person",
        &["elastos.number.line/v1"],
    ),
    person(
        "elastos.number.card.v1",
        "person",
        &["elastos.number.card/v1"],
    ),
    person("elastos.room.invite.v1", "invited_by_profile_did", &[]),
    person("elastos.room.join-invite.v1", "invited_by_profile_did", &[]),
    person("elastos.room.accept.v1", "member_profile_did", &[]),
    Row {
        key: Signs::Seed,
        ..person("elastos.profile-document.v1", "profile_did", &[])
    },
    // A person who exchanges a stolen key: the key until now and the new one sign
    // the step, and the first one names the renewal key ahead of time.
    Row {
        key: Signs::Seed,
        ..person(
            "elastos.identity-renewal-step.v1",
            "profile_did",
            &["elastos.identity-renewal-step/v1"],
        )
    },
    Row {
        key: Signs::Seed,
        ..person(
            "elastos.identity-renewal-key.v1",
            "profile_did",
            &["elastos.identity-renewal-key/v1"],
        )
    },
    // An agent signs its own plan. The keeper opened its key under its owner's.
    Row {
        domain: "elastos.agent.plan.v1",
        form: Form::Envelope,
        key: Signs::Seed,
        whom: Whom::Anyone,
        schemas: &[],
    },
    // Between Homes.
    home("elastos.operator.request.v1", &[]),
    home("elastos.operator.response.v1", &[]),
    home("elastos.services.access-message.v1", &[]),
    Row {
        form: Form::Envelope,
        ..home("elastos.web-gateway-policy.v1", &[])
    },
    // A connection module that asks which Home loads it.
    home(
        "elastos.connection-module.home.v1",
        &["elastos.connection-module.home/v1"],
    ),
    // A person who takes everything along to another Home.
    home("elastos.person-move.head.v1", &[]),
    home("elastos.person-move.receipt.v1", &[]),
    home("elastos.person-move.cleared.v1", &[]),
    // Files that Homes keep for each other.
    home(
        "elastos.content.availability.receipt.v1",
        &["elastos.content.availability.receipt/v1"],
    ),
    home(
        "elastos.content.serve.receipt.v1",
        &["elastos.content.serve.receipt/v1"],
    ),
    home(
        "elastos.content.fetch.receipt-set.v2",
        &["elastos.content.fetch.receipt-set/v2"],
    ),
    home("elastos.content.admission.v1", &[]),
    home(
        "elastos.content.federated-quota-ledger.exchange-request.v1",
        &["elastos.content.federated-quota-ledger.exchange-request/v1"],
    ),
    home(
        "elastos.content.federated-abuse-control.exchange-request.v1",
        &["elastos.content.federated-abuse-control.exchange-request/v1"],
    ),
    home(
        "elastos.content.availability.announcement.v1",
        &["elastos.content.availability.announcement/v1"],
    ),
    home(
        "elastos.carrier.peer-attestation.exchange-request.v1",
        &["elastos.carrier.peer-attestation.exchange-request/v1"],
    ),
    // The apps this Home offers.
    Row {
        key: Signs::Publisher,
        ..home(
            "elastos.marketplace.capsule-announcement.v1",
            &["elastos.marketplace.capsule-announcement/v1"],
        )
    },
    // Paid content.
    person(
        "elastos.protected-content.play-receipt.v1",
        "viewer_did",
        &["elastos.protected-content.play-receipt/v1"],
    ),
    // A Creator's Home lends the sealed folder to the Homes that keep a share, and
    // each of them says that it has its copy.
    home("elastos.protected-content.mint-replica.v1", &[]),
    home("elastos.protected-content.mint-replica-receipt.v1", &[]),
    statement("elastos.access-proof/v1", Signs::Home, Whom::Home),
    statement("elastos.paid-witness.question/v1", Signs::Home, Whom::Home),
    statement(
        "elastos.protected-content.runtime-release-operation-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.runtime-release-operation-statement/v2",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.runtime-release-operation-statement/v2-direct",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.terminal-receipt-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.pool-mint-share-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.pool-mint-share-statement/v2",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.pool-mint-handoff-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.mint-request-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.runtime-custody-provisioning-statement/v1",
        Signs::Home,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.recipient-key-authorization-statement/v1",
        Signs::Seed,
        Whom::Anyone,
    ),
    // The owner's custody pool.
    statement(
        "elastos.protected-content.custody-epoch-statement/v1",
        Signs::Pool,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.custody-pool.statement/v1",
        Signs::Pool,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.custody-committee-authorization-statement/v1",
        Signs::Pool,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.pool-descriptor-statement/v3",
        Signs::Pool,
        Whom::Home,
    ),
    statement(
        "elastos.protected-content.pool-rollover-proposal-statement/v1",
        Signs::Pool,
        Whom::Home,
    ),
];

/// A pass may live as long as a sign-in.
const LONGEST_PASS_SECS: u64 = crate::auth::AUTH_SESSION_TTL_SECS;

/// Refuses what is not in the list. The caller signs only after this.
pub(crate) fn check(key: Signs, who: &Person, what: Signable<'_>) -> Result<()> {
    let (domain, form, payload) = match what {
        Signable::Domain { domain, payload } => (domain, Form::Domain, payload),
        Signable::Envelope { domain, payload } => (domain, Form::Envelope, payload),
        Signable::Statement(bytes) => {
            let end = bytes.iter().position(|byte| *byte == 0);
            let domain = end.and_then(|end| std::str::from_utf8(&bytes[..end]).ok());
            (domain.context(NOT_SIGNED)?, Form::Statement, bytes)
        }
        Signable::Carrier(bytes) => {
            ensure!(key == Signs::Home && *who == Person::Home, NOT_SIGNED);
            return carrier(bytes);
        }
        Signable::RelayChallenge(_) => {
            ensure!(key == Signs::Home && *who == Person::Home, NOT_SIGNED);
            return Ok(());
        }
    };
    let row = ROWS
        .iter()
        .find(|row| {
            let both =
                matches!(form, Form::Domain | Form::Envelope) && row.form == Form::DomainOrEnvelope;
            row.domain == domain && row.key == key && (row.form == form || both)
        })
        .with_context(|| format!("{NOT_SIGNED}: {}", crate::auth::printable_text(domain)))?;
    if form == Form::Statement {
        return whom(row, who, None);
    }
    let payload: Value = serde_json::from_slice(payload).context("the payload is no record")?;
    ensure!(payload.is_object(), "the payload is no record");
    if !row.schemas.is_empty() {
        let schema = payload["schema"].as_str().unwrap_or_default();
        ensure!(
            row.schemas.contains(&schema),
            "{domain} does not cover this record"
        );
    }
    whom(row, who, Some(&payload))?;
    if row.form == Form::DomainOrEnvelope {
        pass(&payload)?;
    }
    Ok(())
}

/// What letters are for. No other purpose has a key.
const LETTERS: [&str; 2] = [
    crate::sealed::call::PURPOSE,
    crate::sealed::letterbox::PURPOSE,
];

/// Refuses a seal that Home does not make: streams between Homes are sealed with
/// the key of Home, and a letter opens for the person whose key it is for.
pub(crate) fn check_seal(
    key: Signs,
    who: &Person,
    own: &VerifyingKey,
    what: Sealing<'_>,
) -> Result<()> {
    let fits = match what {
        Sealing::Call { .. } | Sealing::Answered { .. } | Sealing::Called { .. } => {
            key == Signs::Home && *who == Person::Home
        }
        Sealing::Letter { purpose, .. } => {
            let person = Person::Named(elastos_identity::encode_did_key(own)?);
            key == Signs::Seed && *who == person && LETTERS.contains(&purpose)
        }
    };
    ensure!(fits, "Home does not seal this");
    Ok(())
}

const NOT_SIGNED: &str = "Home does not sign this";
const OTHER_PERSON: &str = "the record is about somebody else than the question";

fn whom(row: &Row, who: &Person, payload: Option<&Value>) -> Result<()> {
    let named = match who {
        Person::Home => None,
        Person::Named(name) => Some(name.as_str()),
    };
    match row.whom {
        Whom::Home => ensure!(named.is_none(), OTHER_PERSON),
        Whom::Anyone => {}
        Whom::Field(field) => {
            let payload = payload.context(OTHER_PERSON)?;
            let about = payload[field].as_str().filter(|name| !name.is_empty());
            ensure!(about == named, OTHER_PERSON);
        }
    }
    Ok(())
}

/// A pass names a person and a sign-in, ends in time, and cannot be handed on.
fn pass(payload: &Value) -> Result<()> {
    let text = |field: &str| payload[field].as_str().is_some_and(|text| !text.is_empty());
    let time = |field: &str| payload[field].as_u64();
    let (Some(from), Some(until)) = (time("iat"), time("exp")) else {
        bail!("a pass needs its times");
    };
    ensure!(
        text("principal_id") && text("session_id") && text("grant_id"),
        "a pass needs its person and sign-in"
    );
    ensure!(
        until.saturating_sub(from) <= LONGEST_PASS_SECS && payload["non_delegatable"] == true,
        "a pass is only for its person and its time"
    );
    Ok(())
}

/// The three things Carrier signs without a domain of ours: its part of a TLS 1.3
/// handshake, the first half of a relay's key material, and a record of its own
/// addresses. A digest, which could stand for anything, is none of them.
fn carrier(bytes: &[u8]) -> Result<()> {
    const SPACES: [u8; 64] = [0x20; 64];
    const SIDES: [&[u8]; 2] = [
        b"TLS 1.3, server CertificateVerify\0",
        b"TLS 1.3, client CertificateVerify\0",
    ];
    let handshake = bytes.strip_prefix(&SPACES).is_some_and(|rest| {
        SIDES.iter().any(|side| {
            rest.strip_prefix(*side)
                .is_some_and(|digest| matches!(digest.len(), 32 | 48))
        })
    });
    let addresses = bytes.starts_with(b"3:seqi") && bytes.len() <= 1100;
    ensure!(
        handshake || bytes.len() == 16 || addresses,
        "{NOT_SIGNED}: Carrier"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ada() -> Person {
        Person::Named("person:local:ada".into())
    }

    fn pass_for(person: &str) -> Value {
        json!({
            "schema": "elastos.home.launch-token/v4", "principal_id": person,
            "session_id": "auth:1", "grant_id": "grant:1", "iat": 100, "exp": 160,
            "non_delegatable": true,
        })
    }

    fn domain(key: Signs, who: &Person, domain: &str, payload: &Value) -> Result<()> {
        let payload = serde_json::to_vec(payload).unwrap();
        let signed = |what| check(key, who, what);
        signed(Signable::Domain {
            domain,
            payload: &payload,
        })
    }

    #[test]
    fn a_pass_is_signed_for_its_own_person_only() {
        const PASS: &str = "elastos.home.launch.v4";
        let pass = pass_for("person:local:ada");
        domain(Signs::Home, &ada(), PASS, &pass).unwrap();
        let bytes = serde_json::to_vec(&pass).unwrap();
        let envelope = Signable::Envelope {
            domain: PASS,
            payload: &bytes,
        };
        check(Signs::Home, &ada(), envelope).unwrap();
        // The question names somebody else, or nobody, or another key.
        let ben = Person::Named("person:local:ben".into());
        for who in [&ben, &Person::Home] {
            assert!(domain(Signs::Home, who, PASS, &pass).is_err());
        }
        for key in [Signs::Seed, Signs::Pool, Signs::Publisher] {
            assert!(domain(key, &ada(), PASS, &pass).is_err());
        }
        for (field, value) in [
            ("schema", json!("elastos.home.launch-token/v5")),
            ("session_id", json!("")),
            ("grant_id", Value::Null),
            ("exp", json!(100 + LONGEST_PASS_SECS + 1)),
            ("exp", Value::Null),
            ("non_delegatable", json!(false)),
        ] {
            let mut pass = pass.clone();
            pass[field] = value;
            assert!(
                domain(Signs::Home, &ada(), PASS, &pass).is_err(),
                "{field} may not be {}",
                pass[field]
            );
        }
    }

    #[test]
    fn a_record_about_nobody_is_signed_for_home() {
        const EVENT: &str = "elastos.audit.event.v1";
        for (about, who, fits) in [
            (json!("person:local:ada"), ada(), true),
            (Value::Null, Person::Home, true),
            (json!("person:local:ada"), Person::Home, false),
            (Value::Null, ada(), false),
        ] {
            let event = json!({ "principal_id": about });
            assert_eq!(domain(Signs::Home, &who, EVENT, &event).is_ok(), fits);
        }
        // Whoever asks and whoever keeps the key read "nobody" alike.
        for name in [None, Some(""), Some("person:local:ada")] {
            let event = json!({ "principal_id": name });
            domain(Signs::Home, &Person::named(name), EVENT, &event).unwrap();
        }
    }

    #[test]
    fn nothing_outside_the_list_is_signed() {
        let record = json!({"schema": "x"});
        for name in ["elastos.release.head.v1", "", "elastos.capsule.bundle.v1"] {
            assert!(domain(Signs::Home, &Person::Home, name, &record).is_err());
        }
        // A statement is not signed as a record, nor a record as a statement.
        let proof = "elastos.access-proof/v1";
        assert!(domain(Signs::Home, &Person::Home, proof, &record).is_err());
        for (bytes, fits) in [
            (b"elastos.access-proof/v1\0rest".as_slice(), true),
            (b"elastos.access-proof/v1", false),
            (b"elastos.access-proof/v2\0rest", false),
            (b"elastos.audit.event.v1\0{}", false),
            (&[7; 32], false),
        ] {
            let what = Signable::Statement(bytes);
            assert_eq!(check(Signs::Home, &Person::Home, what).is_ok(), fits);
        }
        let epoch = b"elastos.protected-content.custody-epoch-statement/v1\0";
        let what = Signable::Statement(epoch);
        assert!(check(Signs::Pool, &Person::Home, what).is_ok());
        assert!(check(Signs::Home, &Person::Home, what).is_err());
    }

    #[test]
    fn carrier_gets_no_signature_over_a_digest() {
        let mut handshake = vec![0x20; 64];
        handshake.extend_from_slice(b"TLS 1.3, client CertificateVerify\0");
        handshake.extend_from_slice(&[9; 48]);
        let mut short = handshake.clone();
        short.pop();
        for (bytes, fits) in [
            (handshake.as_slice(), true),
            (&short, false),
            (&[1; 16], true),
            (b"3:seqi1700000000e1:v3:abc", true),
            // What every signature in a domain covers.
            (&[1; 32], false),
            (&[1; 64], false),
            (b"", false),
        ] {
            let what = Signable::Carrier(bytes);
            assert_eq!(check(Signs::Home, &Person::Home, what).is_ok(), fits);
            assert!(check(Signs::Seed, &Person::Home, what).is_err());
            assert!(check(Signs::Home, &ada(), what).is_err());
        }
    }

    /// The arguments of the call whose `(` is at `open`. `code` is `raw` without its
    /// strings, at the same places.
    fn arguments<'a>(raw: &'a str, code: &str, open: usize) -> Vec<&'a str> {
        let (mut depth, mut from, mut found) = (0, open + 1, Vec::new());
        for (at, mark) in code[open..].bytes().enumerate() {
            let at = open + at;
            match mark {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 1 => {
                    found.push(raw[from..at].trim());
                    from = at + 1;
                }
                _ => {}
            }
            if depth == 0 {
                found.push(raw[from..at].trim());
                break;
            }
        }
        found
    }

    fn quoted(text: &str) -> Option<String> {
        Some(text.split_once('"')?.1.split_once('"')?.0.to_owned())
    }

    /// What `argument` stands for, when it is a text or the name of one.
    fn domain_text(
        sources: &std::collections::BTreeMap<String, String>,
        file: &str,
        argument: &str,
    ) -> Option<String> {
        if argument.starts_with('"') {
            return quoted(argument);
        }
        let name = argument.rsplit("::").next()?;
        let upper = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
        if name.is_empty() || !name.bytes().all(upper) {
            return None;
        }
        let wanted = format!("const {name}: &str =");
        // The names that all Homes share stand in a crate of their own.
        let shared = include_str!("../../../elastos-common/src/collaboration_protocol.rs");
        let own = sources.get(file).into_iter().chain(sources.values());
        own.map(String::as_str)
            .chain([shared])
            .find_map(|text| quoted(text.split_once(&wanted)?.1))
    }

    /// Production code signs only what the list has. The files named here sign with a
    /// key that a command was given, which no Home keeps.
    #[test]
    fn every_domain_that_home_signs_is_in_the_list() {
        use crate::start_census_tests::{code_only, production_sources};
        const OTHER_KEYS: &[&str] = &[
            "elastos-server/src/app_catalog.rs",
            "elastos-server/src/audit_record.rs",
            "elastos-server/src/bundle_revocation.rs",
            "elastos-server/src/owned_copies/edition.rs",
        ];
        // These take the domain from their callers: the calls beside them, and the
        // plan of an agent, which the list has.
        const PASSED_ON: &[&str] = &[
            "elastos-server/src/agent_signing_key.rs",
            "elastos-server/src/collaboration_direct_messages/numbers.rs",
            "elastos-server/src/operator_control.rs",
            "elastos-server/src/person_move.rs",
        ];
        let sources = production_sources();
        let (mut signed, mut passed_on) = (0, 0);
        for (file, raw) in &sources {
            if !file.starts_with("elastos-server/src/") || OTHER_KEYS.contains(&file.as_str()) {
                continue;
            }
            let code = code_only(raw);
            for call in ["sign_in_domain(", "sign_envelope("] {
                for (at, _) in code.match_indices(call) {
                    let before = &code[..at];
                    if before.ends_with("fn ") || before.ends_with('_') {
                        continue;
                    }
                    let arguments = arguments(raw, &code, at + call.len() - 1);
                    let domain = arguments[1..]
                        .iter()
                        .find_map(|argument| domain_text(&sources, file, argument));
                    match domain {
                        Some(domain) => {
                            assert!(
                                ROWS.iter().any(|row| row.domain == domain),
                                "{file} signs {domain}, which the keeper would refuse"
                            );
                            signed += 1;
                        }
                        None => {
                            assert!(
                                arguments.contains(&"domain") && PASSED_ON.contains(&file.as_str()),
                                "{file} signs a domain this test cannot read: {arguments:?}"
                            );
                            passed_on += 1;
                        }
                    }
                }
            }
        }
        assert!(signed >= 34, "only {signed} signing places were found");
        assert_eq!(passed_on, PASSED_ON.len());
    }

    /// The statements of paid content that Home fills in and signs. A missing one
    /// gets a signature of zeros, and the Creator's upload stops without a reason.
    #[test]
    fn every_statement_that_home_makes_is_in_the_list() {
        use crate::start_census_tests::{code_only, sources_with};
        // The decrypt helper signs this one with the key of its own computer.
        const BY_ANOTHER_KEY: &[&str] = &["PoolRecipientAttestationStatementV2"];
        let sources = sources_with(&[
            "elastos-protected-content-contracts/src/lib.rs",
            "elastos-protected-content-runtime/src/lib.rs",
        ]);
        let of =
            |name: &'static str| (sources.iter()).filter(move |(file, _)| file.starts_with(name));
        let mut made = 0;
        for (_, raw) in of("elastos-protected-content-contracts/src/") {
            for form in raw.split("impl CanonicalBody for ").skip(1) {
                let name = form.split([' ', '{']).next().unwrap();
                let domain = form.split_once("const DOMAIN: &'static str =");
                let domain = domain.and_then(|(_, rest)| quoted(rest)).unwrap();
                let new = format!("{name}::new(");
                let mut home =
                    of("elastos-server/src/").chain(of("elastos-protected-content-runtime/src/"));
                if !name.contains("Statement")
                    || name.starts_with("Signed")
                    || BY_ANOTHER_KEY.contains(&name)
                    || !home.any(|(_, raw)| code_only(raw).contains(&new))
                {
                    continue;
                }
                let listed = |row: &Row| row.domain == domain && row.form == Form::Statement;
                assert!(
                    ROWS.iter().any(listed),
                    "Home makes {domain}, which the keeper would refuse"
                );
                made += 1;
            }
        }
        assert!(made >= 11, "only {made} statements were found");
    }

    #[test]
    fn every_row_is_its_own() {
        for (at, row) in ROWS.iter().enumerate() {
            assert!(!ROWS[at + 1..]
                .iter()
                .any(|other| other.domain == row.domain));
            assert!(row.domain.starts_with("elastos.") && row.domain.is_ascii());
        }
    }
}
