//! A second endpoint of a running Home, beside the one its Carrier node
//! started with. Both have the Home's own key, so a person's Home is the same
//! Home on both, and both hand what arrives to the same receiving code.
//!
//! Gossip, published apps, operator calls and file streams stay on the node's
//! own endpoint. The second one carries the calls of [`CarrierProviderInvoker`]
//! only. Which one a call takes is decided in `connection_lines`.
use super::*;

/// What a second endpoint shares with its node.
pub(crate) struct Beside {
    key: SecretKey,
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
    gossip_state: Arc<Mutex<GossipState>>,
    /// Who comes in here is counted with those of the node.
    keeper: Arc<peer_door::Keeper>,
    places: SenderPlaces,
}

/// How a second endpoint moves its packets.
pub(crate) enum Way {
    BuiltIn,
    Module(Arc<module_link::ModuleLink>),
}

/// The open endpoint. It must be closed by [`Second::close`].
pub(crate) struct Second {
    door: PeerDoor,
    pub(crate) calls: Arc<CarrierProviderInvoker>,
}

impl Beside {
    pub(crate) fn new(
        node: &CarrierNode,
        signer: impl Into<DidSigner>,
        data_dir: &Path,
        registry: Weak<ProviderRegistry>,
    ) -> Result<Self> {
        Ok(Self {
            // Another process may keep the key. Then it signs for both endpoints.
            key: carrier_secret_key(&signer.into())?,
            data_dir: data_dir.to_path_buf(),
            registry,
            gossip_state: node.gossip_state.clone(),
            keeper: node.door.keeper.clone(),
            places: node.places.clone(),
        })
    }

    pub(crate) fn own_key(&self) -> [u8; 32] {
        *self.key.public().as_bytes()
    }

    pub(crate) async fn open(&self, way: Way) -> Result<Second> {
        let (memory, tickets) = (MemoryLookup::new(), MemoryLookup::new());
        let by_key = matches!(way, Way::Module(_));
        let (endpoint, pin, mdns) = match way {
            Way::Module(link) => {
                let endpoint = bind_module_endpoint(self.key.clone(), link).await?;
                (endpoint, None, None)
            }
            Way::BuiltIn => {
                let (endpoint, pin) = self.bind_built_in(&memory).await?;
                let mdns = carrier_mdns_enabled()
                    .then(|| MdnsAddressLookup::builder().build(endpoint.id()).ok());
                (endpoint, pin, mdns.flatten())
            }
        };
        let policy = relay::LookupPolicy {
            relay: pin.clone(),
            memory,
            tickets: tickets.clone(),
            mdns,
            by_key,
        };
        if let Err(error) = policy.install(&endpoint) {
            endpoint.close().await;
            return Err(error);
        }
        let receiver = FileHandler {
            data_dir: self.data_dir.clone(),
            provider_registry: Some(self.registry.clone()),
            gossip_state: self.gossip_state.clone(),
            places: self.places.clone(),
        };
        let handlers = vec![(CARRIER_ALPN, receiver.into())];
        let door = PeerDoor::kept_by(self.keeper.clone(), &endpoint, handlers);
        let calls = CarrierProviderInvoker {
            peer_endpoint: Some(endpoint),
            relay_pin: pin,
            provider_registry: self.registry.clone(),
            ticket_lookup: Some(tickets),
            ..CarrierProviderInvoker::default()
        };
        Ok(Second {
            door,
            calls: Arc::new(calls),
        })
    }

    /// The built-in sockets by the same settings as at a start of Home.
    async fn bind_built_in(
        &self,
        memory: &MemoryLookup,
    ) -> Result<(Endpoint, Option<iroh::RelayUrl>)> {
        let selected = relay::ClientSettings::configured()?;
        let network = match selected.relay {
            Some(_) => CarrierNodeNetwork::Public,
            None => CarrierNodeNetwork::Isolated,
        };
        let asked = configured_carrier_bind_addr(&self.data_dir)?;
        let endpoint = bind_carrier_endpoint_with_pin(
            self.key.clone(),
            network,
            selected.relay.as_ref(),
            asked.unwrap_or(DEFAULT_CARRIER_BIND_ADDR.parse()?),
            asked.is_none(),
            selected.certificate,
        )
        .await?;
        seed_address_book_from_operator_peer_store(memory, &self.data_dir, network);
        Ok((endpoint, selected.relay.map(iroh::RelayUrl::from)))
    }
}

impl Second {
    pub(crate) async fn close(self) {
        if let Some(endpoint) = &self.calls.peer_endpoint {
            endpoint.close().await;
        }
        drop(self.door);
    }
}
