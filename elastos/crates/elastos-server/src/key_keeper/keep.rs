//! The keeper's own side: it holds the keys and answers.
//!
//! Every lane has a thread of its own. The threads share the keys, the opened Homes
//! that wait for their check, and the room for content.

use std::ffi::OsString;
use std::os::fd::{AsRawFd as _, FromRawFd as _, RawFd};
use std::os::unix::net::UnixStream;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::SigningKey;
use elastos_identity::{KeptDeviceKey, KeyRef, Person, Sealing, Signable};
use elastos_protected_content_contracts::{
    CanonicalContract as _, CreatorRecoveryWrapV1, Digest32,
};
use elastos_runtime::provider::BridgeProviderConfig;
use serde_json::Value;
use zeroize::Zeroizing;

use super::allowed::{self, Signs};
use super::helpers::{Helper, HelperStarts, Helpers};
use super::secrets::{key_field, short_life, Secrets, Vaults};
use super::token::{self, Kind, Life};
use super::wire::{self, Refusal, Room, Taken};
use super::{
    Answer, BroughtBack, FileName, HandedOver, Hello, How, KeyFile, KeyStoreStep, LocalAppsStep,
    NewPassphrase, Opened, Question, Seals, WalletFrom, Way, What,
};
use crate::api::sealed_disk;
use crate::auth::{
    self, recovery_archive_custody, FilesKey as _, PrincipalRootObjectExpectation, RootDataKey,
};
use crate::home_key_custody::{
    HomeKekBackend, HomeKeyVault, HomeLockedError, SecretKey32, StoredKey,
};
use crate::home_key_slot as slot;
use crate::home_opens_itself as itself;
use crate::home_secrets as secrets;

/// Enough for the largest file that Home serves whole, twice over.
const ROOM: u64 = 1024 * 1024 * 1024;

/// Runs the keeper when this process was started as one. `main` calls this before it
/// reads the command line. `starts` is what the program knows about its helpers.
pub fn run_if_keeper(starts: Arc<dyn HelperStarts>) -> Result<bool> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().as_deref() != Some(super::KEEPER.as_ref()) {
        return Ok(false);
    }
    be_the_keeper(arguments, starts)?;
    Ok(true)
}

/// Home gives the lifeline as standard input and names the other lanes.
pub fn be_the_keeper(
    arguments: impl Iterator<Item = OsString>,
    starts: Arc<dyn HelperStarts>,
) -> Result<()> {
    let numbers = arguments
        .map(|word| Ok(word.to_str().context("no number")?.parse::<RawFd>()?))
        .collect::<Result<Vec<_>>>()?;
    let helpers = Helper::ALL.len();
    ensure!(numbers.len() > helpers, "a lane is missing");
    ensure!(
        numbers.iter().all(|number| *number > 2),
        "a lane has the wrong number"
    );
    crate::api::browser_front::close_all_but(&numbers)?;
    // SAFETY: Home opened these numbers for this process alone, and each is taken
    // once.
    let mut lanes: Vec<UnixStream> = numbers
        .iter()
        .map(|number| unsafe { UnixStream::from_raw_fd(*number) })
        .collect();
    for lane in &lanes {
        // SAFETY: the descriptor is open. No helper gets it.
        ensure!(unsafe { libc::fcntl(lane.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == 0);
    }
    let helper_lanes = lanes.split_off(lanes.len() - helpers);
    // Ctrl+C reaches every process of the terminal. Home says when it is over. A
    // helper would inherit an ignored signal, but not one that does nothing here.
    extern "C" fn nothing(_: libc::c_int) {}
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler does nothing, so it is safe at any moment.
        unsafe { libc::signal(signal, nothing as *const () as libc::sighandler_t) };
    }
    let closed = close_to_others();

    // SAFETY: as above.
    let mut lifeline = unsafe { UnixStream::from_raw_fd(0) };
    let Some((Hello { data_dir }, _)) = wire::receive(&mut lifeline, None)? else {
        return Ok(());
    };
    KEEPING.store(true, Ordering::SeqCst);
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("elastos=info".parse()?),
        )
        .try_init();
    crate::tls_provider::install_process_provider()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    // A process that others could read opens no key, and Home hears why.
    let opened =
        closed.and_then(|()| Keep::open(data_dir, &starts, helper_lanes, runtime.handle().clone()));
    let keep = match opened {
        Ok(keep) => Arc::new(keep),
        Err(error) => {
            let refusal = Answer::Refused(Refusal::from(&error));
            wire::send(&mut lifeline, &refusal, &[])?;
            return Ok(());
        }
    };
    let name = keep.name()?;
    let tag = keep.secrets.mint.tag().to_string();
    for lane in lanes {
        let keep = Arc::clone(&keep);
        std::thread::Builder::new()
            .name("keeper lane".into())
            .spawn(move || keep.serve(lane))?;
    }
    #[cfg(target_os = "linux")]
    crate::rest::watch();
    wire::send(&mut lifeline, &Answer::Key { token: tag, name }, &[])?;
    // Home says nothing more here. When this ends, Home has ended.
    let _ = wire::receive::<_, ()>(&mut lifeline, None);
    runtime.block_on(keep.helpers.end());
    Ok(())
}

static KEEPING: AtomicBool = AtomicBool::new(false);

/// This process is a key keeper. Home has judged the sign-in records before it asks,
/// so the keeper goes by the key files alone.
pub(crate) fn keeping() -> bool {
    KEEPING.load(Ordering::SeqCst)
}

/// A test that started itself again in a process of its own is a keeper from here on.
#[cfg(test)]
pub(crate) fn be_a_keeper_in_this_test_process() {
    KEEPING.store(true, Ordering::SeqCst);
}

/// With this in its surroundings a keeper of a test cannot close itself to others.
#[cfg(test)]
pub(super) const STAYS_OPEN: &str = "ELASTOS_TEST_KEEPER_STAYS_OPEN";

/// Nobody else, not even another program of the same person, reads this process.
fn close_to_others() -> Result<()> {
    #[cfg(test)]
    ensure!(
        std::env::var_os(STAYS_OPEN).is_none(),
        "the key keeper stays readable for other programs"
    );
    #[cfg(target_os = "linux")]
    // SAFETY: prctl with this option takes plain numbers.
    ensure!(
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } == 0,
        "the key keeper stays readable for other programs"
    );
    #[cfg(target_os = "macos")]
    // SAFETY: this request takes no address.
    ensure!(
        unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) } == 0,
        "the key keeper stays readable for other programs"
    );
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    bail!("Home keeps its keys in a process of their own on macOS and Linux only. On this system other programs could read them, so this Home does not start");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Ok(())
}

pub(super) struct Keep {
    data_dir: PathBuf,
    device: KeptDeviceKey,
    secrets: Arc<Secrets>,
    next_vault: AtomicU64,
    room: Room,
    starts: Arc<dyn HelperStarts>,
    helpers: Helpers,
    runtime: tokio::runtime::Handle,
    /// What signs the permissions of apps. It is read once: a new key counts from the
    /// next start of Home.
    permissions: Mutex<Option<SigningKey>>,
}

/// Answers of one record.
type Told = Result<(Answer, Zeroizing<Vec<u8>>)>;

fn say(answer: Answer) -> Told {
    Ok((answer, Zeroizing::default()))
}

fn give(content: Zeroizing<Vec<u8>>) -> Told {
    Ok((Answer::Done, content))
}

fn passphrase(content: &[u8]) -> Result<Zeroizing<String>> {
    String::from_utf8(content.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| anyhow::anyhow!("a passphrase is text"))
}

/// A question back to Home in the middle of an answer. Home may refuse.
fn ask_back(lane: &Mutex<&mut UnixStream>, question: Answer) -> Result<()> {
    let mut lane = lane.lock().unwrap_or_else(|error| error.into_inner());
    wire::send(&mut **lane, &question, &[])?;
    let (reply, _) = wire::receive::<_, Option<Refusal>>(&mut **lane, None)?
        .context("Home has gone in the meantime")?;
    reply.map_or(Ok(()), |refusal| Err(refusal.into()))
}

impl Keep {
    fn open(
        data_dir: PathBuf,
        starts: &Arc<dyn HelperStarts>,
        helper_lanes: Vec<UnixStream>,
        runtime: tokio::runtime::Handle,
    ) -> Result<Self> {
        Ok(Self {
            device: KeptDeviceKey::open(&data_dir).context(DEVICE_KEY)?,
            helpers: Helpers::new(helper_lanes)?,
            secrets: Arc::new(Secrets::new(data_dir.clone())),
            data_dir,
            // Zero is a Home without a passphrase. The numbers of the keeper before
            // this one mean nothing here.
            next_vault: AtomicU64::new(1 + (u64::from(rand::random::<u32>()) << 16)),
            room: Room::new(ROOM),
            starts: Arc::clone(starts),
            runtime,
            permissions: Mutex::default(),
        })
    }

    fn vaults(&self) -> MutexGuard<'_, Vaults> {
        self.secrets.vaults()
    }

    fn name(&self) -> Result<String> {
        Ok(elastos_identity::derive_did(self.device.key()?).1)
    }

    /// One question after the other, until Home closes the lane. A fault in one
    /// answer is told as that question's answer.
    fn serve(self: Arc<Self>, mut lane: UnixStream) {
        loop {
            let (question, content) = match wire::receive(&mut lane, Some(&self.room)) {
                Ok(Some(asked)) => asked,
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!(%error, "the key keeper could not read a question");
                    return;
                }
            };
            let answered = catch_unwind(AssertUnwindSafe(|| {
                self.answer(question, content, &mut lane)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the key keeper failed at this question")));
            let (answer, bytes) = answered.unwrap_or_else(|error| {
                (Answer::Refused(Refusal::from(&error)), Zeroizing::default())
            });
            if wire::send(&mut lane, &answer, &bytes).is_err() {
                return;
            }
        }
    }

    fn answer(&self, question: Question, content: Taken, lane: &mut UnixStream) -> Told {
        let Question { person, what } = question;
        match what {
            What::Name => say(Answer::Name(self.name()?)),
            What::Nickname => say(Answer::Nickname(
                elastos_identity::load_nickname_with_device_key(
                    &self.data_dir,
                    self.device.key()?,
                )?,
            )),
            What::MarketSubject => {
                let key = elastos_identity::market_subject_key(&self.device.signing_key()?)?;
                give(Zeroizing::new(key.to_vec()))
            }
            What::Sign { key, how } => self.sign(&person, &key, how, &content),
            What::Seal { key, how } => self.seal(&person, &key, &how, &content),
            What::OpenSignIns => give(self.device.open_credentials(&content)?),
            What::SealSignIns => give(Zeroizing::new(self.device.seal_credentials(&content)?)),

            What::KeyFiles { vault } => {
                let (files, _) = self.within(vault, || {
                    recovery_archive_custody::key_files(&self.data_dir)
                })?;
                say(Answer::KeyFiles(files))
            }
            What::Unlock {
                set,
                protections,
                had_passphrase,
            } => {
                let phrase = passphrase(&content)?;
                self.unlock(phrase, set, (protections, had_passphrase), lane)
            }
            What::UnlockBy {
                way,
                protections,
                had_passphrase,
            } => {
                let key = StoredKey(match way {
                    Way::Store => slot::open(&self.data_dir)?,
                    Way::Halves => itself::open_halves(&self.data_dir)?,
                });
                self.unlock(key, false, (protections, had_passphrase), lane)
            }
            What::KeyStore { step } => self.key_store(step, &content, lane),
            What::ChangePassphrase => {
                let asked: NewPassphrase = serde_json::from_slice(&content)?;
                let text = |text: &String| Zeroizing::new(text.clone());
                let lane = Mutex::new(lane);
                HomeKeyVault::change_passphrase(
                    &self.data_dir,
                    asked.current.as_ref().map(text),
                    text(&asked.next),
                    &|| ask_back(&lane, Answer::Allowed),
                )?;
                say(Answer::Done)
            }
            What::MakeHalves => {
                ensure!(person == Person::Home, NAMELESS);
                itself::make_halves(&self.data_dir)?;
                say(Answer::Done)
            }
            What::RenewHalves => {
                ensure!(person == Person::Home, NAMELESS);
                itself::renew_halves(&self.data_dir)?;
                say(Answer::Done)
            }
            What::Publish { vault } => {
                let mut vaults = self.vaults();
                let opened = vaults.waiting.remove(&vault).context(token::STALE)?;
                HomeKeyVault::adopt(&self.data_dir, opened)?;
                vaults.published = Some(vault);
                say(Answer::Done)
            }
            What::Drop { vault } => {
                drop(self.vaults().waiting.remove(&vault));
                say(Answer::Done)
            }
            What::Lock => {
                // In one step, as they are published.
                let mut vaults = self.vaults();
                vaults.published = None;
                HomeKeyVault::forget(&self.data_dir);
                say(Answer::Done)
            }

            What::FilesKey { protection, vault } => {
                ensure_about(&person, &protection.principal_id)?;
                let key = self.within(vault, || {
                    auth::principal_root_data_key_from_protection(&self.data_dir, &protection)
                })?;
                self.files_token(&key, self.life(vault))
            }
            What::OpenFile { key, file, moving } => {
                self.open_file(&person, &key, &file, moving, &content)
            }
            What::SealFile { key, file } => self.seal_file(&person, &key, &file, &content),

            What::TakeKit { mut kit } => {
                ensure!(person != Person::Home, NAMELESS);
                self.secrets.keep_phrase(&mut kit, short_life())?;
                say(Answer::Kit(kit))
            }
            What::KitKey { mut kit } => {
                ensure_about(&person, &kit.principal_id)?;
                let life = self
                    .secrets
                    .fill_phrase(&mut kit)?
                    .unwrap_or_else(short_life);
                let key = auth::verify_recovery_kit_material(&kit)?;
                self.files_token(&key, life)
            }
            What::NewKit {
                principal_id,
                localhost_root,
                created_at,
            } => {
                ensure_about(&person, &principal_id)?;
                let mut kit = auth::make_recovery_kit(&principal_id, &localhost_root, created_at)?;
                self.secrets.keep_phrase(&mut kit, self.life(None))?;
                say(Answer::Kit(Box::new(kit)))
            }
            What::StoreKit { mut kit } => {
                ensure_about(&person, &kit.principal_id)?;
                self.secrets.fill_phrase(&mut kit)?;
                let stored = auth::recovery_archive_from_kit(&self.data_dir, &kit)?;
                say(Answer::Stored(Box::new(stored)))
            }
            What::StoredKit { archive, vault } => {
                let mut kit = self.within(vault, || {
                    auth::recovery_kit_from_archive(&self.data_dir, &archive)
                })?;
                ensure_about(&person, &kit.principal_id)?;
                self.secrets.keep_phrase(&mut kit, self.life(vault))?;
                say(Answer::Kit(Box::new(kit)))
            }
            What::HandOver => {
                ensure!(person != Person::Home, NAMELESS);
                let mut taken: HandedOver = serde_json::from_slice(&content)?;
                let owner = taken.record["data_kit"]["principal_id"].as_str();
                ensure_about(&person, owner.unwrap_or_default())?;
                self.secrets.fill(&mut taken.record)?;
                let record = crate::api::auth_gateway::sealed_for_person(
                    taken.record,
                    taken.password.as_deref(),
                )?;
                give(Zeroizing::new(serde_json::to_vec(&*record)?))
            }
            What::TakeBack => {
                ensure!(person != Person::Home, NAMELESS);
                let brought: BroughtBack = serde_json::from_slice(&content)?;
                let (bundle, sha256) = crate::api::auth_gateway::opened_from_person(
                    brought.bundle.as_ref(),
                    brought.package.as_ref(),
                    brought.password.as_deref(),
                )?;
                let mut bundle = bundle.into_value();
                self.secrets.keep_secrets(&mut bundle)?;
                let opened = Opened {
                    bundle: bundle.into(),
                    sha256,
                };
                give(Zeroizing::new(serde_json::to_vec(&opened)?))
            }

            What::CreatorKey {
                key,
                localhost_root,
            } => {
                let (id, key) = self.key_of(&person, &key)?;
                let public = key.creator_public_key(id, &localhost_root)?;
                give(Zeroizing::new(public.to_vec()))
            }
            What::OpensCreatorWrap {
                key,
                localhost_root,
                commitment,
            } => {
                let (id, key) = self.key_of(&person, &key)?;
                // What is no wrap opens with no key.
                let opens = match CreatorRecoveryWrapV1::from_canonical_bytes(&content) {
                    Ok(wrap) => {
                        let commitment = Digest32::new(commitment);
                        key.opens_creator_wrap(id, &localhost_root, commitment, &wrap)?
                    }
                    Err(_) => false,
                };
                say(Answer::Opens(opens))
            }
            What::CreatorWrapMark {
                key,
                localhost_root,
                mint_id,
            } => {
                let (id, key) = self.key_of(&person, &key)?;
                let mint_id = Digest32::new(mint_id);
                let mark = key.creator_wrap_mark(id, &localhost_root, mint_id, &content)?;
                give(Zeroizing::new(mark.to_vec()))
            }

            What::AgentKey { owner, mut agent } => {
                ensure_about(&person, &owner.principal_id)?;
                let owner_key =
                    auth::principal_root_data_key_from_protection(&self.data_dir, &owner)?;
                let new = auth::make_agent_data_key(&owner_key, &owner, &mut agent)?;
                let (token, name) = self.name_files_key(&new.key, self.life(None))?;
                say(Answer::Wrapped {
                    nonce: new.nonce,
                    wrapped: new.wrapped,
                    token,
                    name,
                })
            }
            What::OpenAgentKey {
                owner,
                agent,
                nonce,
                wrapped,
            } => {
                ensure_about(&person, &agent.principal_id)?;
                let owner_key =
                    auth::principal_root_data_key_from_protection(&self.data_dir, &owner)?;
                let key =
                    auth::unwrap_agent_data_key(&owner_key, &owner, &agent, &nonce, &wrapped)?;
                self.files_token(&key, self.life(None))
            }
            What::NewSeed { of: _ } => {
                let files = recovery_archive_custody::key_files(&self.data_dir)?;
                ensure!(files.1.is_some(), HomeLockedError);
                let seed = Zeroizing::new(rand::random::<[u8; 32]>());
                self.secrets
                    .seed_token(&seed, self.life(None))
                    .and_then(|(token, name)| say(Answer::Key { token, name }))
            }

            What::OpenRuntime { coords } => {
                ensure!(person == Person::Home, NAMELESS);
                self.runtime.block_on(async {
                    use crate::api::home_lock_gateway as runtimes;
                    ensure!(
                        runtimes::is_own_runtime(&self.data_dir, &coords).await,
                        "this is not the Runtime of this Home"
                    );
                    runtimes::give_key_here(&self.data_dir, &coords).await
                })?;
                say(Answer::Done)
            }
            What::WalletKey { from } => self.wallet_key(from),
            What::WalletTook { key } => self.wallet_took(&key),
            What::PermissionKey { make } => {
                ensure!(person == Person::Home, NAMELESS);
                let public = |key: &SigningKey| key.verifying_key().to_bytes();
                let (public, made) = self.permission_key(make, public)?;
                Ok((Answer::Permission { made }, Zeroizing::new(public.to_vec())))
            }
            What::SignPermission => {
                ensure!(person == Person::Home, NAMELESS);
                self.sign_permission(&content)
            }
            What::PoolKey { create } => self.pool_key(create),
            What::PublisherKey => {
                let key = crate::publisher_key::open_publisher_key(&self.data_dir)?;
                // It is under the lock, so the word for it ends with the lock too.
                let locks = crate::home_key_custody::has_passphrase(&self.data_dir);
                let life = locks.then(|| self.life(None));
                self.name_key(Kind::Publisher, key.signing_key(), life)
            }
            What::SealAiKey { name } => {
                ensure!(person == Person::Home, NAMELESS);
                let sealed = secrets::protect(&self.data_dir, secrets::AI_KEY, &name, &content)?;
                give(Zeroizing::new(sealed))
            }
            What::OpenAiKey { name } => {
                ensure!(person == Person::Home, NAMELESS);
                let sealed = content.to_vec();
                give(secrets::reveal(
                    &self.data_dir,
                    secrets::AI_KEY,
                    &name,
                    sealed,
                )?)
            }
            What::DiskKey { salt } => {
                ensure!(person == Person::Home, NAMELESS);
                let root = secrets::own_key(&self.data_dir, secrets::BROWSER_DISK)?;
                give(sealed_disk::key_bytes(
                    &root.context(HomeLockedError)?,
                    &salt,
                ))
            }
            What::SealKeyFile { of } => {
                ensure!(person == Person::Home, NAMELESS);
                match of {
                    KeyFile::Apps => crate::publisher_key::seal_key_file(&self.data_dir)?,
                    KeyFile::Links => crate::shares::seal_key_file(&self.data_dir)?,
                }
                say(Answer::Done)
            }
            What::SigningKeyForCommand => {
                ensure!(person == Person::Home, NAMELESS);
                let asked = serde_json::from_slice(&content)?;
                let answer = secrets::answer_command(&self.data_dir, &asked)?;
                give(Zeroizing::new(serde_json::to_vec(&answer)?))
            }
            What::LocalApps { step } => self.local_apps(step),
            What::Start { helper } => {
                self.start(helper)?;
                say(Answer::Done)
            }
        }
    }

    // -- the key store of this computer -------------------------------------

    fn key_store(&self, step: KeyStoreStep, content: &[u8], lane: &mut UnixStream) -> Told {
        let dir = &self.data_dir;
        match step {
            KeyStoreStep::State => return say(Answer::KeyStore(slot::state(dir))),
            KeyStoreStep::Check => drop(slot::typed(dir, passphrase(content)?)?),
            KeyStoreStep::TurnOn => {
                let key = slot::typed(dir, passphrase(content)?)?;
                ask_back(&Mutex::new(lane), Answer::Allowed)?;
                slot::turn_on(dir, &key)?;
            }
            KeyStoreStep::TurnOff => return say(Answer::LeftBehind(slot::turn_off(dir)?)),
            KeyStoreStep::Renew => slot::renew(dir, &HomeKeyVault::passphrase_kek(dir)?),
        }
        say(Answer::Done)
    }

    // -- signatures ---------------------------------------------------------

    fn sign(&self, person: &Person, key: &KeyRef, how: How, content: &[u8]) -> Told {
        let challenge: [u8; 16];
        let what = match &how {
            How::Domain { domain } => Signable::Domain {
                domain,
                payload: content,
            },
            How::Envelope { domain } => Signable::Envelope {
                domain,
                payload: content,
            },
            How::Statement => Signable::Statement(content),
            How::Carrier => Signable::Carrier(content),
            How::RelayChallenge => {
                challenge = content.try_into().context("a challenge has 16 bytes")?;
                Signable::RelayChallenge(&challenge)
            }
        };
        let (signs, key) = self.key_behind(key)?;
        allowed::check(signs, person, what)?;
        let signature = match what {
            Signable::RelayChallenge(challenge) => {
                Signable::Carrier(&iroh_relay::protos::handshake::challenge_message(challenge))
                    .sign_with(&key)?
            }
            what => what.sign_with(&key)?,
        };
        give(Zeroizing::new(signature.to_vec()))
    }

    /// The keys of one seal. The secret they are made from stays here.
    fn seal(&self, person: &Person, key: &KeyRef, how: &Seals, shared: &[u8]) -> Told {
        let (signs, key) = self.key_behind(key)?;
        let shares: Vec<&[u8; 32]> = shared
            .chunks(32)
            .map(TryFrom::try_from)
            .collect::<Result<_, _>>()?;
        let what = match (how, shares.as_slice()) {
            (Seals::Call { other, once }, [shared]) => Sealing::Call {
                other,
                once,
                shared,
            },
            (
                Seals::Answered {
                    other,
                    once,
                    answer,
                },
                [shared, both],
            ) => Sealing::Answered {
                other,
                once,
                shared,
                answer,
                both,
            },
            (
                Seals::Called {
                    other,
                    once,
                    answer,
                },
                [both],
            ) => Sealing::Called {
                other,
                once,
                answer,
                both,
            },
            (Seals::Letter { purpose, once }, []) => Sealing::Letter { purpose, once },
            _ => bail!("the question does not fit the seal"),
        };
        allowed::check_seal(signs, person, &key.verifying_key(), what)?;
        match crate::sealed::keys_of(&key, what) {
            Ok(keys) => give(keys),
            Err(crate::sealed::NotForThisKey) => say(Answer::NoSeal),
        }
    }

    fn key_behind(&self, key: &KeyRef) -> Result<(Signs, SigningKey)> {
        Ok(match key {
            KeyRef::Home => (Signs::Home, self.device.signing_key()?),
            KeyRef::Kept(token) if token::is_kind(token, Kind::Pool) => {
                (Signs::Pool, self.signing_key(Kind::Pool, token)?)
            }
            KeyRef::Kept(token) if token::is_kind(token, Kind::Publisher) => {
                (Signs::Publisher, self.signing_key(Kind::Publisher, token)?)
            }
            KeyRef::Kept(token) => (Signs::Seed, self.signing_key(Kind::Seed, token)?),
        })
    }

    /// Works with the key of the permissions. True: it was made just now.
    fn permission_key<T>(
        &self,
        make: bool,
        work: impl FnOnce(&SigningKey) -> T,
    ) -> Result<(T, bool)> {
        use elastos_runtime::capability::CapabilityManager;
        let mut known = self
            .permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut made = false;
        if known.is_none() {
            // Home knows the key from its start. Another one would sign nothing that counts.
            ensure!(
                make || self.data_dir.join("signing_key").symlink_metadata().is_ok(),
                "the permission key of this Home is gone; restart Home"
            );
            let (key, new) = CapabilityManager::load_or_make_key(&self.data_dir)?;
            (*known, made) = (Some(key), new);
        }
        let key = known.as_ref().context("no key of permissions")?;
        Ok((work(key), made))
    }

    /// Reads the whole permission, so that it signs nothing else for one.
    fn sign_permission(&self, content: &[u8]) -> Told {
        use elastos_runtime::capability::CapabilityToken;
        let mut token = CapabilityToken::from_bytes(content).map_err(anyhow::Error::msg)?;
        ensure!(
            token.version() == CapabilityToken::CURRENT_VERSION && !token.issued_at().is_future(),
            "this is no permission of now"
        );
        let (signed, _) = self.permission_key(false, |key| {
            let own = token.issuer() == key.verifying_key().as_bytes();
            own.then(|| token.sign(key))
        })?;
        signed.context("this permission names another key")?;
        give(Zeroizing::new(token.signature().to_vec()))
    }

    fn signing_key(&self, kind: Kind, token: &str) -> Result<SigningKey> {
        let (_, _, seed) = self.open_token(kind, token)?;
        let seed: Zeroizing<[u8; 32]> =
            Zeroizing::new(seed.as_slice().try_into().context("no signing key")?);
        Ok(SigningKey::from_bytes(&seed))
    }

    // -- tokens -------------------------------------------------------------

    /// How long a token lives that comes from this opened Home. Without a number it
    /// is the one that everybody uses.
    fn life(&self, vault: Option<u64>) -> Life {
        Life::Vault(vault.or(self.vaults().published).unwrap_or(0))
    }

    fn open_token(&self, kind: Kind, token: &str) -> Result<(String, Life, Zeroizing<Vec<u8>>)> {
        self.secrets.open(kind, token)
    }

    fn name_files_key(&self, key: &RootDataKey, life: Life) -> Result<(String, String)> {
        let name = key.key_id();
        let token = self
            .secrets
            .mint
            .make(Kind::Files, life, &name, key.here()?.as_slice())?;
        Ok((token, name))
    }

    fn files_token(&self, key: &RootDataKey, life: Life) -> Told {
        let (token, name) = self.name_files_key(key, life)?;
        say(Answer::Key { token, name })
    }

    /// Runs `read` with the keys of an opened Home that is still checked.
    fn within<T>(&self, vault: Option<u64>, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(vault) = vault else {
            return read();
        };
        // The scan of a large Home asks many times; the map is free meanwhile.
        let opened = {
            let vaults = self.vaults();
            match vaults.waiting.get(&vault) {
                Some(opened) => Some(opened.copy()),
                None if vaults.published == Some(vault) => None,
                None => bail!(token::STALE),
            }
        };
        match opened {
            Some(opened) => opened.with_candidate(&self.data_dir, read),
            None => read(),
        }
    }

    // -- the Home's lock ----------------------------------------------------

    fn unlock(
        &self,
        opener: impl HomeKekBackend,
        set: bool,
        history: (bool, bool),
        lane: &mut UnixStream,
    ) -> Told {
        let lane = Mutex::new(lane);
        let ask = |question: Answer| ask_back(&lane, question);
        let (vault, directory) = recovery_archive_custody::unlock_here(
            &self.data_dir,
            opener,
            set,
            history,
            Some(&|| ask(Answer::Allowed)),
            &|| ask(Answer::StillWanted),
        )?;
        drop(directory);
        let number = self.next_vault.fetch_add(1, Ordering::SeqCst);
        self.vaults().waiting.insert(number, vault);
        say(Answer::Vault(number))
    }

    // -- people's files -----------------------------------------------------

    /// The person that a question is about, and the key of their files.
    fn key_of<'a>(&self, person: &'a Person, token: &str) -> Result<(&'a str, RootDataKey)> {
        let Person::Named(id) = person else {
            bail!(NAMELESS);
        };
        let (_, _, key) = self.open_token(Kind::Files, token)?;
        Ok((id, RootDataKey::new(key, "no key of files")?))
    }

    fn files_key(&self, person: &Person, token: &str, file: &FileName) -> Result<RootDataKey> {
        ensure_about(person, &file.principal_id)?;
        let (name, _, key) = self.open_token(Kind::Files, token)?;
        ensure!(
            name == file.data_key_id,
            "principal-root object key does not match its binding"
        );
        RootDataKey::new(key, "no key of files")
    }

    fn open_file(
        &self,
        person: &Person,
        token: &str,
        file: &FileName,
        moving: bool,
        sealed: &[u8],
    ) -> Told {
        let key = self.files_key(person, token, file)?;
        let mut plain = key.open(&expected(file), sealed)?;
        if let Some(field) = key_field(file).filter(|_| !moving) {
            let life = self.token_life(token)?;
            let mut record: Value = serde_json::from_slice(&plain)?;
            let text = record[field].as_str().context("the key file has no key")?;
            record[field] = Value::String(self.secrets.seed_text(text, life)?);
            plain = Zeroizing::new(serde_json::to_vec_pretty(&record)?);
        }
        give(plain)
    }

    fn seal_file(&self, person: &Person, token: &str, file: &FileName, plain: &[u8]) -> Told {
        let key = self.files_key(person, token, file)?;
        let filled = match key_field(file) {
            None => None,
            Some(field) => {
                let mut record: Value = serde_json::from_slice(plain)?;
                if let Some(seed) = record.get_mut(field) {
                    self.secrets.fill_field(Kind::Seed, seed)?;
                }
                Some(Zeroizing::new(serde_json::to_vec_pretty(&record)?))
            }
        };
        let plain = filled.as_ref().map_or(plain, |filled| filled.as_slice());
        give(Zeroizing::new(key.seal(&expected(file), plain)?))
    }

    fn token_life(&self, token: &str) -> Result<Life> {
        Ok(self.open_token(Kind::Files, token)?.1)
    }

    // -- the Wallet, the pool, the helpers ----------------------------------

    fn wallet_key(&self, from: WalletFrom) -> Told {
        use crate::wallet_key_custody as wallet;
        let (key, life, pending) = match from {
            WalletFrom::Existing => match wallet::existing_key(&self.data_dir)? {
                Some(key) => (key, short_life(), false),
                None => {
                    return say(Answer::Wallet {
                        token: None,
                        pending: false,
                    })
                }
            },
            WalletFrom::Vault { vault } => {
                let (key, pending) = self.with_keys(vault, |kek, archive| {
                    wallet::wallet_key_with_kek(&self.data_dir, kek, archive, None)
                })?;
                (key, self.life(vault), pending)
            }
        };
        let token = self
            .secrets
            .mint
            .make(Kind::Wallet, life, "wallet", key.as_slice())?;
        say(Answer::Wallet {
            token: Some(token),
            pending,
        })
    }

    fn with_keys<T>(
        &self,
        vault: Option<u64>,
        work: impl FnOnce(&SecretKey32, &SecretKey32) -> Result<T>,
    ) -> Result<T> {
        let keys = {
            let vaults = self.vaults();
            match vault.and_then(|vault| vaults.waiting.get(&vault)) {
                Some(opened) => opened.copy(),
                None if vault.is_none() || vault == vaults.published => {
                    HomeKeyVault::copy_of_open(&self.data_dir)?
                }
                None => bail!(token::STALE),
            }
        };
        let (kek, archive) = keys.keys_here()?;
        work(kek, archive)
    }

    fn wallet_took(&self, token: &str) -> Told {
        let (_, life, key) = self.open_token(Kind::Wallet, token)?;
        let Life::Vault(vault) = life else {
            bail!("only an open Home moves the wallet key");
        };
        let key = SecretKey32::from_slice(&key, "no wallet key")?;
        self.with_keys(Some(vault), |kek, archive| {
            crate::wallet_key_custody::wallet_key_with_kek(&self.data_dir, kek, archive, Some(&key))
        })?;
        say(Answer::Done)
    }

    fn pool_key(&self, create: bool) -> Told {
        use crate::protected_content_config as pool;
        let path = crate::custody_pool_setup::policy_authority_key_path(&self.data_dir);
        if create {
            pool::create_policy_authority_key(&path)?;
        }
        self.short_key(Kind::Pool, &pool::read_policy_authority_secret(&path)?)
    }

    /// A key that Home names for a short while.
    fn short_key(&self, kind: Kind, key: &SigningKey) -> Told {
        self.name_key(kind, key, None)
    }

    fn name_key(&self, kind: Kind, key: &SigningKey, life: Option<Life>) -> Told {
        let name = elastos_identity::encode_signing_key_did(key);
        let secret = Zeroizing::new(key.to_bytes());
        let mint = &self.secrets.mint;
        let life = life.unwrap_or_else(short_life);
        let token = mint.make(kind, life, &name, secret.as_slice())?;
        say(Answer::Key { token, name })
    }

    fn local_apps(&self, step: LocalAppsStep) -> Told {
        let dir = &self.data_dir;
        match step {
            LocalAppsStep::Prepare => {
                self.starts.prepare_local_apps(dir)?;
                say(Answer::Local {
                    yes: true,
                    refusal: crate::local_apps::local_apps_refusal(dir),
                })
            }
            LocalAppsStep::OtherMarker => say(Answer::Local {
                yes: self.starts.other_local_apps_marker(dir),
                refusal: None,
            }),
            LocalAppsStep::BringUp => {
                let refusal = self.bring_up_local_apps()?.err();
                let yes = refusal.is_none();
                say(Answer::Local { yes, refusal })
            }
        }
    }

    /// What the helper of the local apps starts with, from now on. The error inside is
    /// the sentence for people.
    fn bring_up_local_apps(&self) -> Result<Result<BridgeProviderConfig, String>> {
        let key = self.device.key()?;
        let ready = self.starts.bring_up_local_apps(&self.data_dir, key);
        Ok(ready.inspect(|config| self.helpers.keep_config(config.clone())))
    }

    fn start(&self, helper: Helper) -> Result<()> {
        let key = self.device.key()?.clone();
        // Home brings the files up once. The keeper before this one took that along.
        let config = match (helper, self.helpers.config()) {
            (Helper::LocalApps, None) => {
                let config = self.bring_up_local_apps()?;
                Some(config.map_err(anyhow::Error::msg)?)
            }
            (Helper::LocalApps, config) => config,
            _ => None,
        };
        let started = self
            .starts
            .start(helper, self.data_dir.clone(), key, config);
        let bridge = self.runtime.block_on(started)?;
        self.runtime
            .block_on(self.helpers.serve(helper, bridge, &self.secrets))
    }
}

const DEVICE_KEY: &str = "identity/device.key cannot be read. Make it readable, or restore it with the identity/credentials.json it belongs to, then restart.";
const NAMELESS: &str = "the question names no person";
const OTHER_PERSON: &str = "the record is about somebody else than the question";

fn ensure_about(person: &Person, principal_id: &str) -> Result<()> {
    ensure!(
        *person == Person::Named(principal_id.to_string()),
        OTHER_PERSON
    );
    Ok(())
}

fn expected(file: &FileName) -> PrincipalRootObjectExpectation<'_> {
    PrincipalRootObjectExpectation {
        principal_id: &file.principal_id,
        localhost_root: &file.localhost_root,
        object_uri: &file.object_uri,
        data_key_id: Some(&file.data_key_id),
    }
}
