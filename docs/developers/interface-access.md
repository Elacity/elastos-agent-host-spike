# The proof of a paid item
<!-- short: Proof of a paid item -->

`elastos:access@0.1.0`. A paid app can ask Home, while it runs, whether its person still holds the item. Home opens such an app only for somebody who holds it, so most apps never need this. [Sell an app](paid.md) shows the whole way.

Every new project has the file in `wit/access-0.1`. Only an app that names a paid item in `access` may name the package in `wit_interfaces`. Home refuses any other.

```rust from=examples/developers/members/lib.rs part=bindings
```

## proof.holder

```wit from=elastos/wit/packages/access-0.1/package.wit item=holder
```

A name for the person of this start, good only for this app and this start. It does not say who the person is. Every proof has to carry the same one.

## proof.check

```wit from=elastos/wit/packages/access-0.1/package.wit item=check
```

Home looks at the chain again and signs what it found, together with the bytes of your question.

```wit from=elastos/wit/packages/access-0.1/package.wit item="record access-proof"
```

```rust from=examples/developers/members/lib.rs part=check
```

- `nonce` in the question has 16 to 64 bytes. Take new random ones each time, and compare them with the answer.
- `expires-at` is one minute after `checked-at`. Both are seconds since 1970, so this is also where an app learns the time.
- `signer-did` is this Home, `block` the state of the chain that Home looked at, and `item-id` the item as chain, contract and number.
- The example believes its Home and does not look at `signature`. The app library checks it for you: `export_paid_app!` asks at each start and shows nothing before the yes. [Sell an app](paid.md) says how.
- The example believes its Home. An app that hands the proof to somebody else has to check `signature` there.
- An app that does not want to believe its Home names three to seven other nodes in `access.witnesses` of its manifest. Then every `check` with the same `nonce` brings the answer of another node, signed by it, and the app counts them: more than half have to say yes. Home asks the person's wallet for its agreement once.

```wit from=elastos/wit/packages/access-0.1/package.wit item="variant access-error"
```

| Case | What it means |
| --- | --- |
| `denied` | The person no longer holds the item. |
| `invalid` | The question has a wrong length, or the app is not a paid one. |
| `unavailable` | The chain did not answer. This is neither a yes nor a no. |
