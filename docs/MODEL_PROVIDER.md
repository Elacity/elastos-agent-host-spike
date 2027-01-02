# Model provider contract

Agent Hosts and Apps request inference through a typed Runtime resource. They do
not receive hosted-model credentials, provider endpoints, local model process
access, or authority to choose a hidden alternate backend.

This document defines the target contract needed by a durable Agent Host.
Current implementation truth stays in [GitHub issues](https://github.com/elastos/elastos-runtime/issues).

## Authority boundary

```text
Agent Host or App
  -> Runtime capability check
  -> model provider operation
  -> configured local or hosted backend
  -> typed stream events and terminal result
```

Runtime authorizes the caller, resource, action, model policy, and session.
Runtime stores hosted credentials in its owner-only secret store, selects the
approved HTTPS destination, and brokers each hosted effect. The confined model
provider owns protocol adaptation, request serialization, streaming,
rate-limit translation, and provider-specific error handling. The model backend
supplies output; it does not gain Runtime authority.

A tool call or effect proposal returned by a model is untrusted input. The
Agent Host must submit it as a new typed Runtime operation under the active
agent principal and session.

## Deployment and placement

ElastOS has one typed model-provider contract: `offers_list`, `runs_create`,
`runs_get`, `runs_events`, and `runs_cancel`. A Runtime can use a configured
offer backed by a local engine or a hosted API. Backend placement and consumer
placement are independent:

| Backend | Same-Runtime use | Granted cross-Runtime use |
| --- | --- | --- |
| Local engine | Operator-configured local inference | Share the selected local capability after remote acceptance |
| Hosted API | Home owner creates named hosted instances on the model-provider capsule. Default is private. | Owner-funded share after explicit Share, grant, and exact-model terms check |

Both consumption paths use the existing model operations and service-offer
contract. Carrier admits the `model` target through the destination Runtime's
remote-model authorization path. The destination verifies the authenticated
source endpoint and service grant, then constructs its own local provider binding
for the consumer principal, capsule and run. `RuntimeCreateBinding` and
`RuntimeAccessBinding` remain local-channel authority records. Installed
acceptance and remaining remote-service work are recorded in [GitHub issues](https://github.com/elastos/elastos-runtime/issues).

An operator explicitly selects a configured capability for publication under
Runtime policy. The owning Runtime publishes it as an
`elastos.service.offer/v1` service and owns grants, quotas, selection, audit,
and routing. For remote model work, the
destination Runtime verifies the signed offer and grant, then maps the
authenticated source Runtime and consumer principal, capsule, and run into
destination-owned authority. Adding an allowlist entry alone cannot establish
this binding. Carrier authenticates and transports the route that Runtime
selects; the destination grants model authority. Publication advertises the
selected capability. Destination-owned grants authorize its use. The host Home,
workspace, and other runs retain their separate access rules. Hosted credentials
stay in the owning Runtime's secret store; local model artifacts stay in their
owning boundaries.

Marketplace compares each signed model's declared minimum memory with the
device's effective physical or cgroup memory capacity before Get. This check
describes the minimum requirement. Runtime checks the device's memory again
before starting the engine for a reply.

On Linux, Runtime verifies the visible cgroup v2 hierarchy and reads every
ancestor's memory limit and current usage. Missing or unreadable required files
make the observation unavailable. File cache credit is bounded by current
usage; an unreadable cache statistic gives zero credit. An unavailable memory
observation returns `model_memory_observation_unavailable` and asks the Home
owner to check the memory limits before trying again.

A local engine is admitted right before it starts: the device's room must cover
the model weights, its KV cache at the configured context, batch scratch and
headroom of max(10% of effective memory capacity, 1 GiB); otherwise the run fails with
`model_memory_unavailable` before anything is spawned, and its message names the
room Runtime saw and the model's need in GB. On Linux the room is `MemAvailable`
capped by the cgroup limits above. On macOS it is a ceiling, not free memory:
total memory less wired and compressor-occupied pages, which macOS fills by
compressing other apps' memory or dropping file cache. A macOS critical memory
pressure level, or an unreadable one, also refuses with `model_memory_unavailable`;
warning pressure does not. While a model loads or generates, the provider
checks memory pressure and asks Runtime to release the engine at critical
pressure. The provider reports `model_memory_critical` for the affected run.
Runtime owns one active local engine per Home. The provider normally releases it
after 60 seconds without requests. While Assistant shows the last completed local
answer, it checks the run every 20 seconds for up to ten minutes. Assistant
retries a temporary failure once after five seconds. Leaving the chat ends
these checks. After the first minute the provider asks Runtime every five
seconds if the model can stay ready.
Home must be open and the device must have at least 20% of memory available,
with a minimum of 2 GiB and no reported pressure. A new model ends this wait.
The provider retries an unconfirmed release. A new question waits for the
current release request to finish.

On a Mac, if the engine has yet to listen after one third of the startup time,
Runtime retries with the same graphics code. If that copy still gives no
response halfway through the remaining time, Runtime uses the rest of the
original interval to start without the copy. Once the engine listens, it can
finish loading its model. Later slow starts get the full interval until the
engine listens promptly again.
Runtime owns engine start, health, memory admission, pressure and idle release,
and reap. The provider owns
journaling, token counting, protocol adaptation, and cancel/release signaling.

Runtime starts the model provider and its separate confined `llama-server`
child through `child::start`, with `model_plan.rs` and `engine_plan.rs`.
On macOS, a pinned Runtime watcher applies Seatbelt profiles that begin with
`(deny default)` and `(deny network*)`. On Linux x86_64 and aarch64, the children
use Landlock and seccomp. Runtime brokers the private engine sockets.
Runtime's host lock protects its Home data root. Distinct data roots use
separate locks and providers, including under the same OS account. For
supported Local AI operation, run one active Home per device.

### What the engine's box holds

`scripts/installed-engine-box.py` reads the running engine and model provider
of an installed Home from outside, while an answer grows. It then
asks the operating system what those two processes may do. On Linux it makes
the system calls in the live process; on macOS it asks Seatbelt about the live
process. The same question must be answered "allowed" for the file the engine
needs, and for the harness itself. macOS gives no exact answer about another
process's connections, signals and new processes, so there the harness takes on the live
process's own rules and tries those calls itself. The result counts these
tries apart from what was seen on the live processes. Something it could not read
never counts: it looks again, and in the end the check fails with that reason.

The table describes the engine. The script lists what it asks of each program.
The model provider cannot connect out either. On macOS its box names Runtime's
sockets. On Linux it may open no socket and no connection: Runtime opens each
connection to its own sockets and hands it over.

| | Linux x86_64 and aarch64 | macOS on Apple silicon |
| --- | --- | --- |
| Started by | Runtime, as its direct child | Runtime's pinned watcher |
| Can open | Its model file, its own private library copies, system libraries | The same, the graphics device, and its own copy of the kept graphics code |
| Refused | Home keys, sign-in record, stored credentials, provider settings, the Home folder, the owner's files, any file beside the model | The same |
| Sockets | Its own Unix socket, in its own network namespace; it cannot connect out | Its own Unix socket; it cannot connect out |
| Processes | Cannot run, start, signal or trace another | Cannot run, start or signal another |
| Environment | Empty, or the path of its private library copies | Empty, or the name of its own graphics folder |
| Working folder, core dumps | Its private library copies (the provider: `/`), none | `/`, none |

macOS does not show another process's core-dump limit, so on macOS a test
engine reports that limit from inside its box. If Runtime is killed, both
processes end, and the next Home start removes their private socket folders.
The Linux engine uses the processor only. So does the engine on a Mac that is itself a
virtual machine: its graphics device was measured at a few tokens a second. The
box does not limit how much memory or processor time the engine uses once it has
started.

### One engine for every x86-64 processor

The Linux x86-64 engine is built the way its makers build theirs
(`GGML_BACKEND_DL`, `GGML_CPU_ALL_VARIANTS`): the bundle holds one library,
`libggml-cpu-*.so`, for each of 14 generations of processors. At each start the
engine asks the processor what it can do and takes the best library that fits.
The first one needs nothing that not every x86-64 processor has, so an old
computer works as before, and nothing is downloaded for another processor.
`scripts/verify-linux-engine.py` names all 14, and the build refuses a bundle in
which one is missing.

CI builds and tests this engine, and 3.0.0 is the first release that ships it. The one
of 2.0.2 has one library for all processors, without AVX, and is many times slower on
every x86-64 computer of the last ten years. What that means for a Home that updates
from 2.0.2 with a model stands in [Skipped releases](VERSIONING.md#skipped-releases).

The engine looks in two places: beside its program and in its working folder. Its
box does not let it list the folder of the installed program. So Runtime starts it
in the folder with its private library copies, which it may read and not write.
Runtime has checked each of these files against the engine's receipt, also the ones
for other processors: one changed library, and the engine does not start.

The engine asks the processor and never the system. Some virtual computers show wide
registers (AVX, AVX-512) and do not let programs use them, and Linux switches them off
on a processor with a fault that needs newer microcode. There the best library would
end the engine at its first calculation. So Runtime asks the system
(`local_engine::processor`), and leaves out of the folder each library that needs what
the system does not allow. The two without wide registers are always there.

For its search the box allows two harmless calls: the name of the working folder (`getcwd`),
and "close on exec" on a descriptor that the engine holds (`fcntl` with `F_SETFD` and
`FD_CLOEXEC`), which the C++ library sets on a folder before it lists it.

Libraries for different processors round differently. With the same question, model
and seed, two computers can give answers that differ in some words. An answer can also
differ from the one that the same computer gave with an earlier engine.

The Linux ARM engine is built for one kind of processor: every one that Home admits
has dot product and FP16, and the engine uses them. It does not use i8mm or SVE. The
makers' list for ARM contains SME, which the compiler of Ubuntu 22.04 does not know.

### Kept graphics code on a Mac

macOS compiles an engine's graphics code at every start: about 7 seconds on an M5
Ultra and 16 on GitHub's virtual Mac. macOS would keep that code in a folder that
all of the owner's plain programs share. The box does not open that folder. Instead:

1. Two seconds after an engine was released, Runtime starts the engine once more in
   its box with `--list-devices`. This start has no model file, no socket and no
   prompt. A new prompt ends it before its own engine starts.
2. Runtime keeps the result in `engine-graphics` in Home's data folder: one file,
   for the owner only. Its name holds the digest of its bytes and a key made of the
   engine, its receipt, the macOS build and the chip.
3. Every later start gets a fresh copy in a folder of its own in the owner's macOS
   cache folder. Runtime removes the folder when the engine has ended, and the next
   start of Home removes what a crash left. Nothing passes from one start to the next.

Such a start opens three things more:

- One macOS service, `com.apple.system.opendirectoryd.membership`. macOS names the
  cache folder by the owner's user ID and asks this service for it. The engine can
  also ask it what macOS answers about users and groups, such as whether a user is an
  administrator. Tried on macOS 27, it gave no names, no home folders and no list of
  users. It changes nothing, and the engine cannot connect out.
- The question whether `/var` and its own folder exist.
- Making, writing and removing files in one folder inside its own. That folder itself
  stays: the engine cannot remove it or put a link in its place.

With that service closed, macOS did not name the folder: not with other environment
entries, not with its user records readable, and not with every file's metadata open.
A lookup before the box closes does not help, because the engine is a new program after
that. The macOS service that makes folders stays closed. The environment holds one
entry, the name of the folder. Without a kept result, after any change to it, or when
the disk is full, the engine starts without all of this, only more slowly. So does an
engine that ends or hangs on its copy, and that result is then made again. Nothing is
made for a model that Home no longer offers, or after Home has released everything. A Mac that is itself a virtual machine gains
too: the engine compiles this code at every start, though it then works on the
processor.

The digest finds damage. It is no protection against somebody who can already write
in Home as its owner.

### Linux user namespaces

Runtime starts the engine in private user and network namespaces. The network
namespace keeps abstract Unix sockets separate from host sockets. Runtime
refuses engine start if namespace creation or ID mapping fails.

The model provider gets such namespaces too. If the host refuses them, it starts
without, so that it can say why the engine does not start. It is as closed then:
its filter refuses every socket and every connection, whatever the host gives.

Ubuntu 23.10 and later, including stock Ubuntu 24.04, can restrict unprivileged
user namespaces through AppArmor. After a permission failure, Runtime names this
restriction and points here. The operator can allow namespaces for the current
boot with `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`, or
install an AppArmor profile for the Runtime binary that permits `userns`. The
[install guide](INSTALL.md#models-on-linux) has its text.
The profile keeps the system restriction enabled. Runtime always attempts the
namespace operation, so an authorized profile works with the sysctl set to `1`.
AppArmor profile distribution is follow-up work.

Another Linux can forbid these namespaces by a rule of its own, such as
`kernel.unprivileged_userns_clone=0` on Debian or an SELinux policy. The steps above
do not lift that rule. An admin has to change it in the settings of that Linux.

The owning Runtime DID signs the service offer, which names the admitted
provider capability and contains only bounded capability and policy facts. The
provider identity remains an internal execution binding. Hosted URLs and
credentials stay in Runtime's private route; provider process details and
topology stay behind the model-provider contract. A
model artifact is separate immutable content. Its canonical package identity
is the CID of the complete manifest-and-payload closure. Engine, component, and
payload hashes are verification facts rather than package identities. Runtime
prepares and admits the package through the Content provider path in
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md).

### The way out for an online model

A hosted web API is a Runtime-owned HTTPS interoperability edge on the Home
that stores the credential. The model provider stays in its box on macOS and on
Linux, with no connection to anything outside. It writes one request to Runtime
on a private socket, and Runtime answers there only the provider process it
started. On macOS its box names that socket. On Linux
the provider inherits one private channel; Runtime opens the connection to that
socket and hands it over there.

Runtime checks the request against the run that a person or an agent started,
and against the saved connection. Then it opens the connection to the address of
the service that the owner chose, adds the key, and passes the answer back. The
provider never sees the key or chooses an address. Runtime requires the owner's
exact Inbox decision for each hosted connection, including saved operator
connections, and the address on the owner's list in **System > Models > Web
access**. End saves the owner's decision before Runtime cancels admitted sends.
An approval that lasts ten minutes also ends when Home starts, and Inbox asks
once more. The approval of a saved connection goes on until End.
Saved connections and their credentials remain available for owner management.

Runtime holds these limits outside the provider's box:

| Limit | Value |
| --- | --- |
| Requests for one run | One. A second one for the same run is refused |
| Requests of one connection in a day | The owner's choice in System; 500 for a new connection. A connection saved before this limit existed has none until its owner sets one. The day starts with the first request |
| Input | The input of that run, byte for byte |
| Output | The output cap of the offer, and 4 MiB in all |
| Time | The run limit of the offer, and 5 seconds for the last bytes |

Runtime counts a request on disk before it sends it. A count that it cannot read
or keep refuses the request; the owner's next choice writes the list again.

| Computer | Online models |
| --- | --- |
| macOS on Apple silicon | Yes |
| Linux x86_64 or aarch64 with Landlock ABI 3 (Linux 6.2) or later | Yes |
| The same without user namespaces | Yes. A local engine is refused there |
| Linux with ABI 4 or ABI 6 | Yes. The kernel then closes TCP, or also signals and sockets without a file name, a second time |
| Linux without Landlock, or with an older one | No. The model provider does not start, and System says so |
| Another processor or system | No |

Mac Runtime to Carrier to a Jetson or seed Runtime, then
to that Runtime's model provider and backend, is service use. Ordinary capsules
see only typed `localhost://model/*` resources. Publishing a paid hosted offer
requires operator-owned quota, accounting, and data-policy facts.

The OpenAI Responses API is one provider-internal hosted model adapter. It
creates model responses behind the same typed model-provider contract. It does
not provide local Codex agent execution.

Codex integration is a separate, later agent-execution adapter. It controls
local Codex agent threads behind typed agent operations. Runtime admits each
operation through explicit filesystem, network, tool, and approval grants.
Codex can use a model internally, but it is not a model offer and does not
appear in `offers_list`.

## Selection policy

A request uses one explicit selection mode:

| Mode | Meaning | Required record |
| --- | --- | --- |
| Pinned | Use one provider and model identifier | Requested and resolved provider/model |
| Provider auto | Let one named provider choose a model according to its documented policy | Provider, requested auto selector, and resolved model when reported |
| Runtime policy | Let Runtime select from an explicit allowlist under a named policy | Policy revision and selected provider/model |

The selection mode is part of the request and session facts. `auto` is not a
model identity and must not be displayed later as if it were the model that ran.
If the upstream provider reports the resolved model, the provider records it.
If it does not, the result says that the resolved model is unknown.

Fallback is opt-in. A policy must name the allowed providers or models, trigger
conditions, ordering, data-handling constraints, and cost or rate limits. A
timeout, refusal, context error, or malformed response must not silently switch
providers. The result records every attempted backend without exposing secret
configuration.

Changing provider or model changes inference behavior, not the agent principal,
Agent Host artifact, conversation identity, memory ownership, capabilities, or
mandates.

## Request identity and session facts

Runtime assigns or validates a durable request ID unique within the agent task.
New preparation and inference requests use `model-v1:<issued_ms>:<nonce>`.
The client creates a random nonce for each new action and retains that complete
ID during recovery. Runtime and the provider look up retained bindings first,
including legacy IDs. An unseen ID needs a valid timestamp within five minutes,
with at most one minute of future clock skew. An expired or missing legacy ID
receives the fixed `request_expired` refusal before new work starts.

Retained bindings survive their complete freshness window. Before pruning a
terminal result, its owner persists the maximum pruned issuance time. This
floor also refuses the old ID after restart or a backwards clock change.
The provider also keeps the identities of the last 4096 requests that it pruned
and refuses each one by itself. A floor more than one minute ahead of the clock
is from before the clock was put back, and so is each floor ahead of it that is
the time of a kept identity. New requests then pass, and the kept identities
refuse the old ones. When all 4096 places are full, the oldest identity still
kept is the floor, unless it is ahead of the clock too. An identity ahead of the
clock stays until its time comes, and at least 2048 others stay beside it. A run
that is open when the clock is put back ends at the time of its last change,
never before it began. A result that ended ahead of the clock stays readable,
also after a restart. When a new run finds no room, the oldest such results are
pruned before their window ends, if that makes the room. An unknown outcome is
never pruned for this. Unresolved runs retain their binding. A new action needs
a new request ID.

The provider binds these facts before dispatch:

- agent and Runtime session identifiers;
- caller capsule instance;
- requested selection mode and policy revision;
- resolved provider and model when known;
- sampling and token limits;
- context or attachment references permitted for the call;
- creation, dispatch, first-event, and terminal timestamps;
- cancellation state;
- usage and cost facts reported by the backend; and
- one terminal outcome.

Secrets, raw provider credentials, and private endpoint details do not belong in
the session journal or App-visible result.

For a local llama offer, `offers_list` includes `context.context_window_tokens`
for one engine slot and `context.max_output_tokens` for the selected profile.
Assistant packs against these values. For local llama offers only, a text/v1 or
text/v2 input can include `max_output_tokens`; Runtime binds that value in the
input hash. Hosted offers reject this field with `context_rejected`. An omitted
value uses the local profile limit. Before generation, the provider asks the pinned
engine to count the exact chat request with its template and special tokens.
It sends generation only when the counted input and requested answer fit the
slot. The offer's input and output byte policies remain separate transport
bounds.

## Stream lifecycle

A model request follows one observable lifecycle:

```text
created -> dispatched -> streaming -> completed
                       |           -> failed
                       |           -> cancelled
                       |           -> reconciling -> completed
                       |                         -> failed
                       |                         -> cancelled
                       |                         -> settlement_unknown
                       -> failed
```

The local models of a Home share one engine and answer one question at a time.
A run that finds the engine at work stands in line, in the order in which the
runs came. It then has the events `waiting` and `started`, and its
`runtime_ms_limit` counts from its turn. While it waits, `runs_events` also says
in `ahead` how many runs are before it. After ten minutes without a turn it
fails with `model_busy`. Eight runs can wait for one model, three of them from
one app or agent of one person; the run that is being answered is not one of
them, whoever asked it and whichever local model answers. One more is refused
with `model_busy` before anything is sent and has no place in the line.
Assistant then asks again by itself for up to five minutes, says that too many
questions wait and that it asks only while the chat stays open; Stop ends that. An online model takes as
many runs at once as its `concurrency_limit` says and refuses the next one.

Every request reaches one terminal state. A provider must not leave the Agent
Host or UI in `responding` after the backend stream has completed, failed, or
closed. A terminal event contains the request ID, outcome, final usage when
known, and enough error classification for the caller to decide whether a new
request is safe.

Stream events use monotonically increasing sequence numbers. Reconnection asks
for events after the last durable sequence. The provider may replay already
emitted text events with their original sequence numbers, but the consumer must
deduplicate them. Reconnection cannot dispatch the model request again.

## Cancellation, interruption, and resume

New model runs use compact journals of at most 1 MiB, with a 32 KiB header
and 4 KiB backend state. Admission allows at most 256 journal entries and
64 MiB of charged growth. Active runs reserve at least 1 MiB each. Frozen
terminal records, including unresolved outcomes, use their actual bounded
size and still count toward the entry limit. Every terminal outcome, including
`settlement_unknown`, stays truthful through its configured history window and
the complete request replay window. Runtime commits a monotonic refusal floor
before expired history is removed, so clock rollback cannot dispatch it again.
Crash transaction files count toward the limits. Runtime checks
these limits before it records a new run or dispatches inference.

Recovery reads one record at a time, with ceilings of 512 entries, 32 MiB
per legacy record and 128 MiB for the complete scan. Existing runs can settle
with their original binding when new admission is full. An atomic replacement
temporarily owns one extra file; failed writes remove only that owned file.
At startup, the coordinator validates the complete bounded journal and
committed request floor before it removes an abandoned transaction. Removal
requires the exact private file and parent identities and a confirmed absent
creator PID. Files with a live or unproven creator, invalid metadata, or changed
identity remain in place for operator recovery.

When legacy history exceeds the entry or aggregate ceiling, startup moves the
exact private runs directory into one protected recovery archive and opens a
fresh bounded journal. Startup preserves the archive without decoding every
record. The existing run operations validate and read an exact archived record
for its owner; an archived active run reports `settlement_unknown` without
contacting its backend. Retained legacy and future-issued request identities
still resolve before fresh request validation. Home starts with the archived
facts available for owner inspection. Fresh inference stays gated while the
owner uses Reclaim in System to retire the admitted local models, then uses them
again. The active serialized coordinator saves an acknowledgement bound to the
archive only after its owned execution, artifacts and workers are absent.
Operator-configured hosted offers keep their configuration when an active
coordinator receives trusted Init with the existing `owner_reclaim: true` flag;
the same ownership checks apply. That provider operation remains an operator
contract. A second recovery preserves the existing archive and requires operator
recovery instead of replacing it.

Cancellation is a request to stop backend work and settle the request as
`cancelled`. The provider records the request before closing the backend stream.
If the backend cannot confirm cancellation, the request enters reconciliation
rather than being reported as safely cancelled.

The managed local engine holds its execution slot while Runtime closes its
owned engine and process group. Confirmed closure settles the request as
`cancelled`; an unresolved close settles as `settlement_unknown` and retains
the engine ownership. Hosted Chat Completions and Responses cancellation settles
as `settlement_unknown` after dispatch because stream closure alone cannot
confirm backend stop. Terminal results and events keep their original identity
across replay and restart. Installed acceptance stays with the owning issue.

Interrupting the presentation layer does not cancel provider work by itself.
The Agent Host can reconnect to the same request ID and recover durable events.
After an Agent Host or Runtime restart, the session journal must distinguish:

- a completed request whose terminal event can be replayed;
- a request still running and eligible for reattachment;
- a confirmed cancelled or failed request; and
- a request with unknown backend settlement that requires reconciliation.

Resuming a conversation creates a new inference request unless it is only
reattaching to an existing request. The UI must show which case occurred.

## Errors

Provider results use stable error classes while retaining a redacted backend
code for diagnosis:

- selection unavailable;
- credentials unavailable;
- authentication rejected;
- rate limited;
- context or input rejected;
- backend timeout;
- transport interrupted;
- backend failed;
- response malformed;
- cancelled; and
- settlement unknown.

Errors identify the failed request and whether any output was emitted. They do
not expose API keys, authorization headers, private URLs, or raw backend logs to
ordinary capsules.

For a remote create, Runtime can return a request-bound
`elastos.model.invocation-refusal/v1` assertion. It states that this invocation
stopped before provider dispatch (`dispatch: not_started`). A closed provider
`request_expired` fault has a separate phase, `dispatch: provider_refused`:
provider validation ran and declined new inference. The destination emits it, the consumer checks
the exact request, offer, input hash and remote binding, and the gateway returns
HTTP 409. The local gateway binds the same provider expiry fact to its normalized
request. Assistant checks its fresh request identity, offer, operation and phase.
A retained or pending request, generic provider error, malformed assertion or lost reply keeps its
recovery or unknown status. Carrier tries another address after connection
failure, but stops after a model create invocation error. This assertion settles
the current invocation only; it does not settle earlier uncertain attempts.

## Configuration examples

Hosted gateways such as OpenRouter and local engines such as llama.cpp or
Ollama are provider implementations, not architecture. Their model identifiers
and availability can change independently of ElastOS.

The owner of this Home enters hosted credentials in Home Settings. Assistant
and Marketplace open that Settings tab. The Home stores the key in the
existing owner-only model-provider config. After an explicit run, the
selected hosted processor receives the prompt. Product UI names the Home
that stores the key, the processor that receives prompts, the requested
selector, the resolved model when known, and whether explicit fallback is
enabled. Assistant keeps one model selector. The composer placeholder is
Message Assistant. The trigger shows the user-chosen instance name. Each
selector row shows that name and a short route subtitle. Expanded detail
names the processor, prompt destination, payer, limits, privacy, and
availability. Cost appears in a completed run receipt when the backend
reports it. The UI never shows the secret.

Runtime validates the credential separately from a consented paid test.
Validate requires Runtime-owned HTTPS authority to the pinned public host.
Validation needs the same exact owner Inbox approval as every other hosted
request, including saved operator connections; End stops its sends. The Home
can also use an owner-scoped
`providers/model-provider/validate-fixtures.json`. That file, when present,
may bind validate HTTP only to `http://127.0.0.1` with an explicit port.
Save stays private and publishes no service offer. Share uses grants, Carrier
routing, and run journals. System > Sharing opens the Sharing app, where the
owner shares a hosted model after accepting its terms and stops sharing it. A
model shared by an earlier version is listed there too. Each person's access ends
when its grant expires, 6 hours after approval, or when the owner selects Revoke
access in Inbox. The key stays on the provider Home. Consumers see the
intermediary Home, the selected upstream processor (OpenRouter or Venice), and
the payer. Home sets no spending limit on a connection, and System says so in
the form for it. Each run has fixed limits: 32 KiB of input and 16,384 reply
tokens. An agent also has a token limit of its own. The owner sets a limit in
money at the provider: its caps on the key and the account also cover activity
outside this Runtime. Qualify the exact model and provider terms before Share.
OpenRouter Terms 5.1–5.2 and Venice TOS 7.3 End User API terms are starting
points, not blanket model qualification. Catalogues, browser persistence,
logs, and API responses omit keys and private URLs. The product surface is
the generic model-provider capsule with repeatable owner-bound instances.
Each instance has a stable offer identity, display name, adapter, selected
model, Runtime secret reference, privacy and share policy, limits, and
lifecycle. One Home can keep several instances of the same provider, for
example private DeepSeek and Qwen via OpenRouter, and shared Venice. Private is
the default. Changing or disconnecting one instance leaves
the others. Existing `model:openrouter` and `model:venice` offers migrate into
named instances without losing secrets.

The on-disk operator form remains `providers/model-provider/config.json` with
mode 0600 under parent mode 0700. Secrets live in Runtime-owned secret
storage beside that provider root. In a Home with a passphrase each secret is sealed
with a key that only an open Home has, and a key in this file is sealed in its place. That file is the provider boundary, not a
user-facing editor. Terminal, JSON, and key-file workarounds are not the
product path. System supplies generic installed-capsule and secret
management. The capsule UI is Add hosted model, Name, Provider, API key,
Model, Test, and Save, then Use in Assistant, Share as service, Edit, and
Disconnect. An authenticated edit with a blank key retains the stored key of
that same provider instance. A new instance requires a key. Save retries keep
one instance identity, including while activation is pending.
An exact key-only update takes effect for the next request. A running request
retains its original credential and journal binding. A failed provider refresh
returns a pending state after saving configuration; the Home must retry activation
or restart before claiming that configuration is active.

A Decisions offer binds the exact validated catalog entry's canonical model
ID to the offer revision. This binding is part of the execution hash. The
adapter checks the response against that ID before projecting `output.model`
as the selected contract model. The terminal backend report retains the actual
provider-reported canonical ID and accounting. These are provider reports,
not attestations of upstream computation. Missing or changed identity fails
validation; model prefixes and date suffixes do not establish equivalence.

Canonical architecture documents do not freeze a commercial model name or
claim that a catalog entry will remain available.

Hosted configuration records privacy policy, cost and rate limits, requested
selector, resolved model when the backend reports it, and explicit fallback
policy. The secret stays in Runtime-owned storage on the provider Home. It
does not enter catalogues, offers, logs, or a consumer Home.

System offers no decision models and no Approval Lens evaluator: OpenRouter
discovery lists text models only, no screen selects an evaluator, and an
instance's display name never selects one. Runtime asks no evaluator: an
evaluator choice saved by an earlier release is ignored, and an Assistant
hosted request needs only the hosted connection approval in Inbox. A decision
model saved by an earlier release stays in System's Hosted list, without Use
in Assistant, so it can be disconnected.

## Local content selection and retention

Runtime verifies bounded signed catalogue metadata, prepares content, checks the
complete package closure and binds an admitted artifact to a compatible model
offer. Marketplace owns discovery and details; System owns model configuration
and storage controls. Assistant selects an exact admitted or granted offer and
keeps its typed run lifecycle. These surfaces share Runtime state.

Marketplace separates verified local content and exact granted shared models.
Marketplace does not list what contacts could share. System > Sharing does, and
asks a contact for one named model. An approved model stays listed in Marketplace
until its grant expires, 6 hours after approval, and opens in Assistant.
Provider Home, processor, prompt destination, payer and reported limits use the
same facts as Assistant. Discovery gives Marketplace read authority; Runtime
retains grant and inference authority.

The installed small-model journey and its exact evidence scope are recorded in
[GitHub issues](https://github.com/elastos/elastos-runtime/issues). Acquisition, readiness, inference and warm reuse are
separate checks. A local pin establishes a retained local copy; it does not
establish global availability or exclusive custody.

Selecting a model may ask Runtime to prepare it under current authority. The
person sees availability, Preparing/progress, Ready or actionable failure,
offline and incompatibility states. Preparation can be cancelled or retried.
Use records the caller's Keep claim with the new preparation reservation.
Opening an admitted model or selecting it explicitly in Assistant waits for a
matching Keep acknowledgement; restoring a workspace reads existing state.
Assistant requires a verified catalog mapping for admitted local model selection.
System owns explicit removal. It checks other people's claims before withdrawing
the offer, preserves the caller's Keep on failure, and releases that claim only
after successful removal. Recovery uses the recorded Remove caller. Active-run
protection, recoverability evidence and warning/consent for possible sole-copy
loss remain part of the removal contract. Installed proof covers a new pending
Use claim and idempotent Open/selection of an already-kept SmolLM2 model, including
reload and preserved model files. Removal failure and recovery cases use bounded
source fixtures. Remote inference is a separately selected service. The same inventory distinguishes retention, admission and readiness,
while catalog identity stays visible. A local pin alone
proves neither trust nor engine readiness. There is no user GGUF download,
file-picker or private
path configuration step in this product flow.

Runtime validates signed publisher/catalog and package facts, resource policy,
engine compatibility and content integrity before deriving a private verified
artifact descriptor for the model provider. Source supports operator offers and
admitted-content binding through the existing ProviderRegistry and run journal,
while preserving other configured capabilities. An idle-safe provider refresh
can expose the newly admitted local offer; a busy
run or retained unknown outcome prevents destructive reconfiguration and removal.
The explicit owner Reclaim operation can retire a model while its unknown
history stays retained, after owned execution closes. Expired history releases
its model binding; live engine
and worker ownership remain separate barriers.
Content preparation status is distinct from a dispatched model run.

Existing `offers_list`, `runs_create`, `runs_get`, `runs_events` and `runs_cancel`
remain the inference contract. Runtime binds the selected package and offer to
the exact admitted descriptor; the provider revalidates it before inference.
Preparation failure never changes the selected model to an available substitute.
Drafts and existing runs survive selection, progress, cancel, retry and restart.
The ordinary explicit Send/run action dispatches once only when that selected
model and provider are ready.

Bounded transfer and manifest/inventory limits are in
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md).
The current execution queue and proof dependencies are in
[GitHub issues](https://github.com/elastos/elastos-runtime/issues).
Fresh-install acceptance must prove the compatible engine and its verified
libraries are available, then select the real signed catalog entry with no
pre-existing GGUF or private offer setup and obtain a real Qwen reply. Exact
package size, publisher trust, license/provenance and availability deployment
are prerequisites. Small signed fixtures prove rejection and lifecycle behavior,
not a production catalog or real inference. Code, tests, manifests and docs go
to Git review; model bytes and private publisher keys stay outside Git.

## Staged delivery path

Local-engine and hosted-API acceptance are separate tracks. Each backend must
pass installed lifecycle tests before it can be shared:

1. Evaluate Qwen3.5-9B Q4_K_M as the stable Mac baseline and PrismML Bonsai 8B
   Q1 as an experimental low-memory comparison on an M5 Mac with 24 GB of
   memory. Qwen3.8-27B and Bonsai 27B remain later benchmark candidates rather
   than initial defaults.
2. Use llama.cpp as the common first engine for macOS Metal and later Jetson
   CUDA. Pin engine and model provenance. Runtime verifies installed artifacts;
   Runtime owns confined engine start, health, memory admission, idle and
   pressure release, restart, and reap. The model provider owns journaling,
   token counting, protocol adaptation, and cancel/release signaling. Consider
   MLX only if the common engine path proves insufficient.
3. Deliver owner-bound hosted instances through the existing model-provider
   capsule and the OpenAI-compatible Chat Completions seam. OpenRouter and
   Venice remain required adapters. A user can create several named instances
   of the same provider. Use the seam only where official docs confirm the
   request. Private setup publishes no offer.
   Prove a live authorized private hosted run for each provider after the
   owner enters that provider's key in Home. Prove the existing
   provider-internal OpenAI Responses API adapter separately. xAI/Grok stays
   later.
4. Prove J3 sharing of the accepted Mac local model with another Runtime.
   This requires signed offer and grant admission plus bounded Carrier ingress.
   A Jetson deployment is a separate acceptance track.
5. After each private connection exists, add an explicit owner-funded Share of
   that exact provider and model. The owner shares it in System > Sharing.
   Qualify OpenRouter Terms 5.1–5.2 or Venice TOS 7.3, plus the selected model
   terms, before Share. Keep one connection budget across that provider's
   private and shared offers, with per-consumer limits. Commercial billing,
   staking, and wider providers stay Later. Later, prove a full destination
   Runtime on Jetson. Jev stays on TypeSafe/OpenRouter until a separate proof
   shows it on another processor.

Installed acceptance covers Brave inference, ordered streaming, reconnect,
cancellation, one terminal result, restart, engine crash and orphan cleanup,
secret and endpoint redaction, and explicit paid provider choice. Remote proof
uses two Runtime identities and two principals. It covers:

- signed offer admission and explicit host-owned grant, revoke, expiry, and
  denial before backend dispatch;
- rejection of forged `runtime_binding` fields and isolation of identical
  principal strings issued by different Runtimes;
- scoped create, get, events, and cancel, including access denial for other
  runs and the host Home and workspace;
- prompt and event privacy, bounded capacity, queues, tokens, time, and usage;
- disconnect and reconnect without redispatch, restart with unknown settlement,
  and service withdrawal; and
- consumer consent to prompt transfer, separately from operator consent to
  compute use or credential charges, with honest provenance and backend facts.

These checks extend the existing service offer and model operations rather
than introducing a separate sharing API, store, or journal. A content CID
identifies an immutable package; a signed service offer identifies an available
capability. Model output and tool proposals remain untrusted and cannot
authorize effects.

## Conformance requirements

A conforming model provider must prove:

- no upstream credential or private endpoint reaches the caller;
- caller, session, capability, and model policy are checked before dispatch;
- selection and fallback behavior are explicit and recorded;
- stream events are ordered and reconnectable;
- each request has one terminal state;
- cancellation and unknown settlement are distinguishable;
- reconnecting presentation does not repeat inference or effects;
- model output cannot authorize a Runtime operation; and
- provider and model changes do not change agent identity or authority.

## Related documents

- [Principles](../PRINCIPLES.md)
- [Architecture](ARCHITECTURE.md)
- [Human and agent architecture](AGENT_ARCHITECTURE.md)
- [Interactive Runtime contract](INTERACTIVE_RUNTIME_CONTRACT.md)
