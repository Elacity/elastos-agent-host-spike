# Documentation map

Each top-level ledger has one job:

- [GitHub issues](https://github.com/elastos/elastos-runtime/issues): current behavior, known gaps and open work
- [ROADMAP.md](../ROADMAP.md): future direction
- [elastos/CHANGELOG.md](../elastos/CHANGELOG.md): released history
- [PRINCIPLES.md](../PRINCIPLES.md): decision constraints

## Start here

- [Repository README](../README.md): quick install, source build, and system model
- [Runtime overview](OVERVIEW.md): product and repository orientation
- [Getting started](GETTING_STARTED.md): user installation and source development
- [Local source Home setup](HOME_LOCAL_SETUP.md): source-home browser Home on one machine
- [Installing ElastOS](INSTALL.md): Linux setup, update, and trust
- [Home as a program with an icon](HOME_ICON.md): the download, the sign in the
  menu bar or tray, and how it is signed and published
- [A test release of our own](TEST_RELEASE.md): another key and channel, no server
- [Windows strategy](WINDOWS.md): WSL-first host direction and later native adapters
- [Glossary](GLOSSARY.md): canonical terminology
- [ElastOS system map](system-map/README.md): layered C4 and code paths for
  people and agents

## For people who make apps

- [Developer pages](developers/index.md): the first app in ten minutes, every
  call of the interface with an example, permissions, publishing, updates,
  withdrawal, paid apps, moving from Bus v1, and every refusal with what to do.
  `python3 scripts/developer-site/build.py` makes the site in
  `website/elastos/developers` from them.

## Architecture and core model

- [Architecture](ARCHITECTURE.md): responsibility, authority, and isolation boundaries
- [Human and agent architecture](AGENT_ARCHITECTURE.md): principal parity,
  profiles, Agent Host capsules, delegation, and provider effects
- [Capsule model](CAPSULE_MODEL.md): artifact, Runtime contract, instance, state,
  and head
- [Namespaces](NAMESPACES.md): `localhost://`, `elastos://`, and principal roots
- [What a service says it can do](SAYS_WHAT_IT_CAN.md): one signed form that programs
  and agents read, and that Home holds its maker to
- [Sharing by address](SHARING_BY_ADDRESS.md): `did://`, the files that a person shares
- [WebSpaces that people build](WEBSPACES_PEOPLE_BUILD.md): made, signed and
  published by anybody, found in Marketplace, and let in as a guest
- [Carrier](CARRIER.md): endpoint-authenticated communication and content transport
- [Two connections at once](SEVERAL_CONNECTIONS.md): a first version for review, switched off.
- [Connection modules](CONNECTION_MODULE.md): the signed module that an owner may
  choose instead of the built-in connection, and its interface
- [One command set](COMMAND_SET.md): messages, email, calls and streams for apps,
  a first version for review that is switched off
- [Elastos Numbers](ELASTOS_NUMBERS.md): a short number for a person; a first
  version for review, off by default
- [A computer without a super user](NO_SUPER_USER.md): several people on one
  computer, each with a Home that nobody else can open; first version, off by default
- [Two apps on one computer](SAME_COMPUTER.md): the pipe between two Homes on one
  computer
- [What goes to the connection is already sealed](SEALED_CONNECTION.md): a first
  version for review, off by default
- [Private network](PRIVATE_NETWORK.md): signed membership, named services,
  optional IP compatibility, Exit, and LAN Gateway policy
- [Consequence-aware effects](CONSEQUENCE_AWARE_EFFECTS.md): shared observation,
  actuation, settlement, and local-safety rules
- [Content availability](CONTENT_AVAILABILITY.md): CID, IPLD, availability, and replication
- [Storage, ownership, and access](STORAGE_AND_ACCESS.md): encrypted storage,
  protected use, sharing, groups, devices, agents, revocation, and recovery
- [Moving to another Home](MOVE_TO_ANOTHER_HOME.md): taking a person's things
  from one Home to another; a first version for review, off by default
- [Search](SEARCH.md): one field for files, settings, people and apps, and the
  locked list behind it
- [Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md): games,
  models, Get, bootstrap sources, and external gateways
- [People and conversations](PEOPLE_CONVERSATIONS.md): profiles, contacts,
  discovery, and current Chat integration
- [Collaboration network profile](COLLABORATION_NETWORK_PROFILE.md): private
  collaboration routes and authority
- [Design system](DESIGN_SYSTEM.md): first-party visual and interaction contract
- [Home for everybody](HOME_FOR_EVERYBODY.md): use by keyboard, with a screen reader, with large words, high contrast, less motion and by touch
- [Words](WORDS.md): every sentence once, in English and German, and right to left
- [Notes on Creator's page](CREATOR_PAGE.md): why Creator's page works as it does

## Runtime and interface contracts

- [Principles](../PRINCIPLES.md): normative authority constraints
- [ESP v0](ESP_V0.md): shell-facing Runtime facts and intents
- [Shell/ESP boundary map](SHELL_ESP_BOUNDARY_MAP.md): placement rules for
  Runtime, providers, shells, and shared projection code
- [Capsule interface contract](CAPSULE_INTERFACE_CONTRACT.md): web, CLI, fact,
  gate, and audit projections
- [Goods that still work in twenty years](LASTING_GOODS.md): the frozen test
  apps, the rule for interfaces, and copies that need no maker (for review, off)
- [Photos](PHOTOS.md): small pictures, the photo reader, and what an app asks
- [Home shell host contract](HOME_SHELL_HOST_CONTRACT.md): sign-in, shell
  lifecycle, and child intents
- [The Desktop](HOME_DESK.md): the desktop as a sealed view, its interface and the part of Home's page that draws it.
- [Interactive runtime contract](INTERACTIVE_RUNTIME_CONTRACT.md): interactive
  sessions and return behavior
- [Execution](EXECUTION.md): release execution boundaries
- [Command runtime matrix](COMMAND_MATRIX.md): Runtime ownership for every
  command
- [Authentication audit chain](AUTH_AUDIT_CHAIN.md): activation and retention
  rules for the signed audit chain
- [Capsule Inspector](CAPSULE_INSPECTOR.md): live facts and gate preview; Inbox
  owns approval and Runtime owns dispatch
- [Capsule authoring](CAPSULE_AUTHORING.md): supported roles, ABI, Bus, manifests, and verification
- [The larger screen of an app](UI_V03.md): `elastos:ui@0.3`, its elements, limits, rights and refusals
- [Write an app in C](CAPSULE_LANGUAGES.md): a first version for review, switched
  off by default, with [the plan for JavaScript](CAPSULE_JAVASCRIPT.md)
- [Capsule templates](../templates/capsules/README.md): checked-in starting points
- [An app, a module of another maker and an agent](GUIDE_APP_MODULE_AGENT.md): the
  maker's way through the example [Two Shelves](TWO_SHELVES.md), for review
- [ElastOS Bus WIT](../elastos/wit/elastos-bus-v1.wit): executable Component interface
- [Parts that explain themselves](SELF_DESCRIBING_PARTS.md): a first version for
  review, off by default

## Provider and content contracts

- [Peer resource contract](../elastos/docs/PEER_PROTOCOL.md): peer bootstrap,
  topic membership, gossip operations, and trust limits
- [Model provider](MODEL_PROVIDER.md): provider and model selection, streams,
  cancellation, recovery, and terminal outcomes
- [Chain provider](CHAIN_PROVIDER.md): typed chain reads, proofs, and transactions
- [Wallet provider](WALLET_PROVIDER.md): account, proof, approval, and signing authority
- [Protected content](PROTECTED_CONTENT.md): pool sessions, chain access, private
  content delivery and public metadata
- [Object protection implementation](OBJECT_PROTECTION_IMPLEMENTATION.md):
  replaceable dKMS/dDRM boundary, migration rules, delivery slices, and acceptance
- [Protected-content v1 contracts](PROTECTED_CONTENT_CONTRACTS_V1.md): canonical
  identity, rights, custody and release schemas, with the active pool-session
  layer distinguished from v1 primitives
- [Rights evaluation](RIGHTS_PROVIDER.md): Runtime-owned Chain rights evidence
- [Decrypt provider](DECRYPT_PROVIDER.md): Runtime-only decrypt and media read
  boundary
- [Paid apps that do not have to believe their Home](PAID_WITNESSES.md): other
  nodes look at the chain and sign for the app; a first version for review
- [Copies that a person owns](OWNED_COPIES.md): a first version for review with a
  test register and test coins, switched off
- [Archive policy](ARCHIVE_POLICY.md): archive dependencies and family enablement

## Browser contracts and decisions

- [Browser capsule](BROWSER_CAPSULE.md): Browser, Net, Exit, and Engine contract
- [Browser protocol](BROWSER_PROTOCOL.md): typed Browser operations
- [Browser support](BROWSER_SUPPORT.md): target and operator support matrix
- [Browser acceptance](BROWSER_ACCEPTANCE.md): B01–B16 product criteria
- [A computer that runs only ElastOS](ONLY_ELASTOS.md): the written list of
  system calls, its switch, and the image; a first version for review, off by
  default
- [Profile of a remote Engine](REMOTE_ENGINE_PROFILE.md): where a Home keeps the profile of somebody on another Home
- [Browser VM target](BROWSER_VM_TARGET.md): VM guest, helper, media, and target maintenance
- [Browser provider acceptance](BROWSER_PROVIDER_BAKEOFF.md): shared candidate
  gates; current status comes from generated evidence

## Operations and verification

- [v3 Truth-in-Labeling Matrix](V3_TRUTH_IN_LABELING.md): what v3.0 proves and what
  it lacks, with proof paths
- [Demo script for v3.0](V3_DEMO.md): the everyday journeys, their rehearsal and
  what to say about each step that 3.0 does not have
- [Source integration and release acceptance](RUNTIME_REPO_USER_STORY_CHECKLIST.md): source,
  installed-product, and release decision checklist
- [Home journey audit](audits/README.md): privacy-reviewed workbook with
  findings, coverage and the limits of its installed test evidence
- [Collaboration handoff](COLLABORATION_HANDOFF.md): dated integration evidence
- [Mac source-home staging](MAC.md): Apple silicon staging and Browser acceptance
- [Inspector testing](INSPECTOR_TESTING.md): local Inspector checks
- [Sites](SITES.md): local site roots and public exposure
- [Scripts](../scripts/README.md): build, proof, release, and operator commands
- [Debugging](../DEBUG.md): developer diagnostics
- [Security](../SECURITY.md): reporting policy and verified security findings

## Versioning

- [Runtime versioning](VERSIONING.md): release version policy
- [Share versioning](SHARE_VERSIONING.md): immutable revisions and mutable heads
