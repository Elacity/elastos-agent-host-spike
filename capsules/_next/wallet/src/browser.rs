//! What Wallet tells a person after a wallet of this browser.
//!
//! Home's page talks to the extension. Wallet keeps the list, the ending and
//! the way to try again. No key of MetaMask or UniSat comes here, and what is
//! signed stays decided where it is today.

use elastos_frame_rules::v3::{Arrangement, Tone};

use crate::app::Wallet;
use crate::page::{Page, PLAIN};

/// How a connection of this browser ended, as Wallet shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ending {
    #[default]
    None,
    /// This browser has no MetaMask or other wallet of that kind.
    NoWallet,
    /// This browser has no UniSat.
    NoUniSat,
    /// Several wallets are there. Home's question asks which one.
    Several,
    /// The wallet that was chosen is gone.
    Gone,
    /// The wallet now uses another account.
    OtherAccount,
    /// The wallet now uses another chain.
    OtherChain,
    /// The person stopped.
    Cancelled,
    /// Home could not finish. Connect is the way to try again.
    TryAgain,
}

impl Ending {
    /// Home's words, or the words of the extension as Home passed them on.
    pub fn of(said: &str) -> Self {
        let said = said.to_ascii_lowercase();
        if said.contains("choose the wallet") || said.contains("choose a browser wallet") {
            Self::Several
        } else if said.contains("no such wallet")
            || said.contains("could not find a browser wallet")
        {
            Self::NoWallet
        } else if said.contains("no unisat") || said.contains("unisat was not found") {
            Self::NoUniSat
        } else if said.contains("not there any more")
            || said.contains("selected browser wallet is not available")
        {
            Self::Gone
        } else if said.contains("another address")
            || said.contains("account changed")
            || said.contains("connected account")
            || said.contains("connected bitcoin account")
        {
            Self::OtherAccount
        } else if said.contains("another chain")
            || said.contains("bitcoin mainnet")
            || said.contains("add this chain")
            || said.contains("did not switch")
            || said.contains("switch unisat")
        {
            Self::OtherChain
        } else if said.contains("said no")
            || said.contains("cancelled")
            || said.contains("declined")
        {
            Self::Cancelled
        } else if said.is_empty() {
            Self::None
        } else {
            Self::TryAgain
        }
    }

    /// The sentence that stays on Wallets & signers until the next connect.
    pub fn words(self) -> &'static str {
        match self {
            Self::None => "",
            Self::NoWallet => {
                "This browser has no such wallet. Install it, or use a wallet on your phone. \
Then try again."
            }
            Self::NoUniSat => {
                "This browser has no UniSat. Install it, or use a wallet on your phone. \
Then try again."
            }
            Self::Several => {
                "This browser has several wallets. Choose one in Home's question, then try again."
            }
            Self::Gone => "This wallet is not there any more. Try again.",
            Self::OtherAccount => {
                "Your wallet uses another address now. Switch to the connected account, \
then try again."
            }
            Self::OtherChain => "Your wallet is on another chain. Switch it, then try again.",
            Self::Cancelled => "Nothing was connected. Try again when you are ready.",
            Self::TryAgain => "Your wallet could not be connected. Try again.",
        }
    }

    /// A wallet on a phone is a way on when this browser cannot give the extension.
    pub fn phone(self) -> bool {
        matches!(
            self,
            Self::NoWallet | Self::NoUniSat | Self::Gone | Self::Cancelled | Self::TryAgain
        )
    }
}

/// A yes takes the last ending away.
pub fn connected(wallet: &mut Wallet) {
    wallet.phone = false;
    wallet.browser = Ending::None;
}

/// A no keeps the ending, and a phone when this browser cannot give the wallet.
pub fn failed(wallet: &mut Wallet, said: &str) {
    wallet.browser = Ending::of(said);
    wallet.phone = wallet.browser.phone() && wallet.book.connections.walletconnect;
}

/// The ending and the phone offer on Wallets & signers.
pub fn draw(page: &mut Page, ending: Ending, phone: bool) {
    if ending != Ending::None {
        page.status("signers.browser", ending.words(), Tone::Warning);
    }
    if phone {
        page.group("phone.card", Arrangement::Card, |page| {
            page.words(
                "phone.about",
                "Is your wallet not in this browser? A wallet on your phone works too.",
            );
            page.button("phone", "Use a wallet on your phone", PLAIN.icon("link"));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::Ending;

    #[test]
    fn each_ending_of_a_browser_wallet_has_its_words() {
        let cases = [
            (
                "This browser has no such wallet. Install it, or use another browser.",
                Ending::NoWallet,
            ),
            (
                "Home could not find a browser wallet in this browser.",
                Ending::NoWallet,
            ),
            (
                "This browser has no UniSat. Install it, or use another browser.",
                Ending::NoUniSat,
            ),
            ("Choose the wallet.", Ending::Several),
            (
                "This wallet is not there any more. Try again.",
                Ending::Gone,
            ),
            (
                "Wallet account changed before signing.",
                Ending::OtherAccount,
            ),
            ("Switch UniSat to Bitcoin mainnet.", Ending::OtherChain),
            ("You said no. Nothing was changed.", Ending::Cancelled),
            ("Connection cancelled.", Ending::Cancelled),
            (
                "Your wallet was not connected. Try again.",
                Ending::TryAgain,
            ),
        ];
        for (said, ending) in cases {
            assert_eq!(Ending::of(said), ending, "{said}");
            assert!(!ending.words().is_empty(), "{said}");
        }
        assert!(Ending::NoWallet.words().contains("wallet on your phone"));
        assert!(Ending::Several.words().contains("several wallets"));
        assert!(Ending::OtherAccount.words().contains("another address"));
        assert!(Ending::OtherChain.words().contains("another chain"));
        assert!(Ending::Cancelled.words().contains("Try again"));
        assert!(Ending::TryAgain.words().contains("Try again"));
        assert!(Ending::NoWallet.phone() && Ending::NoUniSat.phone());
        assert!(!Ending::Several.phone() && !Ending::OtherAccount.phone());
        assert_eq!(Ending::of(""), Ending::None);
    }
}
