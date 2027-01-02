//! The Recovery Kit: how far it is, what it lacks and what helps.

use super::*;

impl System {
    pub(super) fn backup(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            page.section("kit", "Recovery Kit", |page| self.kit(page, home));
            page.section("files", "Your files", |page| {
                page.text(
                    "files.about",
                    "Your files are not in the kit. To back them up, open Library, select your \
                     folders and choose Download, up to 1 GB at a time. Files copied out of \
                     Home's data folder do not open elsewhere.",
                );
                page.button("library", "Open Library", Look::Plain, true);
            });
        });
    }

    fn kit(&self, page: &mut Paper, home: &Home) {
        let kit = kit_words(home);
        if !kit.badge.is_empty() {
            page.badge("kit.state", kit.badge, kit.tone);
        }
        page.text("kit.note", kit.note);
        for (at, note) in attention(&home.kit).iter().enumerate() {
            page.status(format!("kit.attention.{at}"), note, Tone::Warning);
        }
        if let Some(left) = home.kit.left.as_ref().filter(|left| left.kits > 0) {
            page.status("kit.left", &kits_left(left), Tone::Warning);
        }
        page.text(
            "kit.about",
            "One file with your Profile, the key to this Home and your Wallet keys. With it you \
             can recover your account when a device or a passkey is lost. Give it a password: \
             without one, anyone who gets the file can use it. Keep it off the computer that \
             runs Home.",
        );
        page.caption("kit.nobody", NOBODY_ASKS);
        page.caption(
            "kit.how",
            "Home itself makes and reads the kit, and asks for your passkey.",
        );
        page.row("kit.row", |page| {
            page.button("open.recovery", kit.button, Look::Primary, true);
            // Where an import is what helps, the first button says so already.
            if !matches!(home.kit.state.as_str(), "unfinished" | "lost") {
                page.button(
                    "open.recovery.import",
                    "Import a Recovery Kit",
                    Look::Plain,
                    true,
                );
            }
        });
    }
}

pub(super) struct KitWords {
    pub(super) badge: &'static str,
    pub(super) tone: Tone,
    pub(super) note: &'static str,
    pub(super) button: &'static str,
}

/// The kit in words. What Home could not check is never said to be in order.
pub(super) fn kit_words(home: &Home) -> KitWords {
    const SAVE: &str = "Save complete Recovery Kit";
    const AGAIN: &str = "Import the kit again";
    const MAKE: &str = "Create Recovery Kit";
    let (badge, tone, note, button) = match home.kit.state.as_str() {
        "saved" => (
            "",
            Tone::Neutral,
            "Your kit holds everything that belongs in it. Save a new one whenever you want.",
            "Download Recovery Kit",
        ),
        "unfinished" if home.kit.lost => (
            "Recovery not finished",
            Tone::Warning,
            "Import the same Recovery Kit again, and keep that file: it may have Wallet keys that \
             this Home does not have yet. Your Profile did not come back either. Another kit of \
             this account may have it.",
            AGAIN,
        ),
        "unfinished" => (
            "Recovery not finished",
            Tone::Warning,
            "Import the same Recovery Kit again, and keep that file: it may have Wallet keys that \
             this Home does not have yet.",
            AGAIN,
        ),
        "lost" => (
            "Profile is missing",
            Tone::Warning,
            "Your Profile did not come back from your Recovery Kit. Keep that kit. Import another \
             kit of this account that has your Profile, or the same one again. If you create a \
             new Profile, your contacts do not know that it is you.",
            "Import another kit",
        ),
        "setup" => (
            "Finish setup",
            Tone::Warning,
            "If you have a Recovery Kit, import it: with a new Profile your contacts do not know \
             that it is you. If not, confirm your Profile name, then save the complete kit \
             offline.",
            "Create Profile and save kit",
        ),
        "incomplete" => (
            "Kit is out of date",
            Tone::Warning,
            "Your last Recovery Kit was saved without a part that Home could not read. Keep the \
             kits you saved before, and save a new one when Home can read it again.",
            SAVE,
        ),
        "profile" => (
            "Profile needs backup",
            Tone::Warning,
            "Save a new kit that includes your Profile.",
            SAVE,
        ),
        "outdated" => (
            "Kit is out of date",
            Tone::Warning,
            "Save a new kit. A Wallet address was made or imported here after the last one was \
             saved.",
            SAVE,
        ),
        // Nothing is wrong with the last kit, so this is no warning.
        "unlisted" => (
            "Save a new kit",
            Tone::Accent,
            "Save a new Recovery Kit once. From now on Home knows which addresses a kit holds.",
            SAVE,
        ),
        "attention" => (
            "Needs attention",
            Tone::Warning,
            "Something keeps your files or your Wallet from being safe.",
            "Open Recovery Kit",
        ),
        "again" => (
            "Needs download",
            Tone::Warning,
            "Create a fresh Recovery Kit to enable future downloads.",
            MAKE,
        ),
        "verify" => (
            "Verify kit",
            Tone::Warning,
            "Create or import a verified Recovery Kit before allowing public guests.",
            MAKE,
        ),
        "none" => (
            "Not set",
            Tone::Warning,
            "Create a Recovery Kit before you keep funds here. Keep copies of important files \
             elsewhere: in Library, select your folders and choose Download.",
            MAKE,
        ),
        _ => (
            "Unavailable",
            Tone::Warning,
            "Home could not check your Recovery Kit. Open it to see more.",
            "Open Recovery Kit",
        ),
    };
    KitWords {
        badge,
        tone,
        note,
        button,
    }
}

fn attention(kit: &Kit) -> Vec<String> {
    let needs = &kit.attention;
    let mut notes = Vec::new();
    if needs.unfinished {
        notes.push(
            "An earlier encryption step did not finish. Restart Home. It finishes that when it \
             starts, or when you unlock it, and keeps your files."
                .to_string(),
        );
    }
    if needs.unencrypted {
        let shut = match kit.keyed {
            true => "; until they are, Home will not start again",
            false => "",
        };
        notes.push(format!(
            "Some files in your protected Home folders are not encrypted yet{shut}. Save your \
             Recovery Kit and confirm with your passkey to encrypt them. The Recovery Kit page \
             says how many go at once."
        ));
    }
    if needs.wallet_unread {
        notes.push(
            "Home cannot read its list of Wallet keys, so it cannot tell if your last Recovery \
             Kit has them all. Keep every kit you saved."
                .into(),
        );
    }
    if needs.files > 0 {
        let files = match needs.files {
            1 => "1 file in your protected Home folders needs".to_string(),
            many => format!("{} files in your protected Home folders need", count(many)),
        };
        notes.push(format!(
            "{files} attention. The Recovery Kit page says which."
        ));
    }
    // Until an import is finished only its kit has everything, so nothing here
    // asks for a new one.
    let records = kit.records.as_ref();
    if let Some(records) = records.filter(|_| kit.state != "unfinished") {
        let items = match records.many {
            1 => "1 minted item".to_string(),
            many => format!("{} minted items", count(many)),
        };
        notes.push(match records.what.as_str() {
            "missing" => format!(
                "Recovery records for {items} are missing from your last kit. Save a new Recovery \
                 Kit to include them."
            ),
            "unknown" => "Home cannot verify which creator recovery records your earlier kit \
                          includes. Save a new kit to record its coverage."
                .into(),
            "gone" => format!(
                "Recovery records for {items} are unavailable on this Home. A new kit can include \
                 the other available records."
            ),
            _ => "Home could not check the recovery records of what you published. Look again \
                  later."
                .into(),
        });
    }
    notes
}

/// The place where a kit is lost together with the Home that it is for.
fn kits_left(left: &Left) -> String {
    let kits = match left.kits {
        1 => "1 saved Recovery Kit is".to_string(),
        many => format!("{} saved Recovery Kits are", count(many)),
    };
    let open = match left.open {
        0 => "",
        open if open == left.kits && open == 1 => " It has no password.",
        1 => " 1 of them has no password.",
        _ => " Some of them have no password.",
    };
    format!(
        "{kits} still on the computer that runs Home.{open} Copy it to a private place offline, \
         then remove it there. The Recovery Kit page lists them."
    )
}
