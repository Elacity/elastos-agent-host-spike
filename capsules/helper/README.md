# Helper

Helper is the agent app that ships with Home. It is a Bus v2 component without a
screen. No Home has an agent until its owner turns agents on in System > Agents,
makes one from this app and presses Start.

The owner writes the task in System > Agents > Task. Helper then hands in one plan
of three steps:

1. read `Documents/task.txt` in the agent's own folder,
2. ask the model that the owner chose in Assistant,
3. write the answer to a new file, `Documents/draft-<eight letters>.md`.

The plan is one card in Inbox. The owner approves all of it, or one step after
another, or nothing. Home does the approved steps itself, in order, and none after
one that did not work. Helper never gets the task or the answer: it only hears how
each step ended. After the last one it ends by itself. Stop in System > Agents ends
it at any time, also while the model is answering.

`resources.model_tokens` is the most that one agent made from this app can ask of a
model in its whole life. Home counts each question by what the model's offer allows.

`components.json` marks Helper with `"agent_app": true`. The signer of a release then
says in the release that an agent may run as exactly this folder. Without that
statement System does not offer the app.

Build with `scripts/build-component-capsule.sh capsules/helper` and test with
`cargo test --manifest-path capsules/helper/Cargo.toml`.
