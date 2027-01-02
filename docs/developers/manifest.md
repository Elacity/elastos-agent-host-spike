# capsule.json
<!-- walk: tools -->

The manifest says what the app is and what it may ask for. It is signed with the app. This is the one that a new project has:

```sh run
elastos capsule init notes
cat notes/capsule.json
```

```text says
"author": "local-development",
"description": "Run the notes app",
"entrypoint": "notes.component.wasm",
"execution": "component",
"name": "notes",
"projections": [
"facts"
"role": "app",
"runtime_abi": "elastos.component/v1",
"schema": "elastos.capsule/v1",
"type": "wasm",
"version": "0.1.0",
"wit_interfaces": {
"elastos:core@0.1": "…",
"elastos:ui@0.2": "…"
```

## The fields that you write

| Field | What it says |
| --- | --- |
| `name` | Start with an ASCII letter or digit. Use up to 64 ASCII letters, digits, `.`, `-` and `_`. For a new Rust project, follow the [naming rules for `elastos capsule init`](start.md#make-the-app). Keep the name for updates. A new name gives the app an empty folder. |
| `version` | Like `1.2.0`. Each version that you give to people is higher than the one before. |
| `description` | One sentence that people read in Marketplace |
| `author` | Your name. Replace `local-development`. |
| `icon` | A picture in your project, for the launcher |
| `asks` | What the app may ask for: see [Asking for permissions](permissions.md) |
| `access` | Only for [a paid app](paid.md): the item that a person has to hold |
| `part_makers` | Only for an app with [parts that somebody else made](interface-modules.md): each part's name and its maker's ID |

## The fields that the tools write

| Field | What it says |
| --- | --- |
| `schema`, `role`, `type`, `execution`, `runtime_abi` | This is an app, made as one component. The values are fixed. |
| `entrypoint` | The file of the program. The build writes it. |
| `wit_interfaces` | The [interface packages](interfaces.md) that the app uses, each by version and digest. The build tells you a line that is missing, and `elastos capsule renew` renews them. |
| `bus_contract`, `wit_world_sha256` | In place of `wit_interfaces`, in an app that names the whole interface as one file |
| `projections`, `resources`, `window_policy`, `requires` | Where the app shows up, what it expects, how its window behaves, and other apps that it needs. You can leave them as they are. |

Any other field stops the install, by its name. So a typing mistake is found at once:

```json merge=notes/capsule.json
{
  "asks": [{ "resource": "localhost://Users/self/.AppData/notes/*", "actions": ["raed"] }]
}
```

```sh run fails
cd notes
elastos capsule build
```

```text says
… ask_invalid: "raed" is not a Runtime action …
```

```json merge=capsule.json
{
  "asks": [{ "resource": "localhost://Users/self/.AppData/notes/*", "actions": ["read"] }]
}
```

```sh run
elastos capsule build
cd ..
```

[Every refusal](refusals.md#what-capsulejson-may-say) of a field is in the list, with what to do.
