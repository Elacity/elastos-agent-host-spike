# Agent Host

An agent for the owner of a Home. It does one written task and shows you its
plan before anything is written. It comes with every Home and does nothing until
you make an agent of it and start it.

## What you do

1. In System under Agents, allow agents on this Home and confirm with your
   passkey. Make an agent from the app `agent-host` and turn it on.
2. Choose a text model in Assistant. You can use a model on your computer.
   If you have not chosen one, Home uses the first available text model
   on one of your devices. If your chosen model is unavailable, choose
   another in Assistant.
3. Press "Task and documents" at your agent, write the task there and save it.
   Name a file in it if you want one, for example "Write a packing list for
   Lisbon into packing.md". Without a name the document is `answer.md`.
4. Start the agent and confirm with your passkey. It asks for each right once in
   Inbox: to keep notes, to read them, to show you plans, to read the task and,
   where it asks the model itself, to use the model.
5. Read its plan in Inbox and say yes or no. After a yes, Home writes the
   document. Open "Task and documents" at your agent and select the file.
6. "What it says" shows the agent's own screen: what it waits for, or how the
   last task ended. "Read my task" starts the next one without a new start.

The agent keeps notes of its tasks and of what it wrote itself, so "make
packing.md shorter" works where it asks the model itself. Where Home asks the
model, the finished text goes from the model into the file and not to the agent,
and it knows only the earlier tasks.

## What it may do

`asks` in `capsule.json` is the most it can ever ask for: its own notes, its own
task, documents in its own folder, plans, and the two model offers that are
named there. Every right needs its owner's yes, and every document needs an
approved plan. It reads no other file, reaches no website and starts no program.

For a plan with several steps, Home selects the model as described above.
On a Home that takes only one step per plan, the agent asks the model itself.
Only in that case does it use the two offers named in `capsule.json`. A short
text of about 150 characters fits into that plan. The agent gives the model
this limit, cuts a longer answer after a whole word and keeps the full answer
in its notes.

Without a model it says what to do and hands in nothing. After a plan that nobody
answers for five minutes it says that nothing was written.

## How it is built

- `src/lib.rs` is the journal, stored as `EAHJ` format 2: one hash chain, whole
  versions, each written against the revision that was read. [JOURNAL.md](JOURNAL.md)
  lists its rules.
- `src/journal_format.rs` is how the journal is written and read, and
  `src/journal_store.rs` is how each append is stored.
- `src/program.rs` is the task from start to end. Its tests run on any computer.
- `src/bus.rs` is the only file that knows the Bus v2 interface.

The program runs in Home's worker process, like every sealed app. The key that
signs a release also signs that an agent may run as exactly this folder; without
that, System does not offer it.

### Task storage

The agent reads the task from `Documents/task.txt` in its own store. It keeps
one journal per agent and task at
`localhost://UsersAI/self/.AppData/Agents/<agent-id>/tasks/<task-id>/journal`.
Use the same two IDs to resume a task. The journal records complete versions.
If the stored revision has changed, read the current version before writing
again. A damaged journal is an error. Do not replace it with an empty one.

The running program uses the journal for tasks, notes, plans and summaries.
The edit, command and child-task examples in the journal tests exercise the
data format. The program does not run those examples.

To compare two component builds, compare the SHA-256 values of the complete
files first. If they differ, compare each section of the component and its
core modules separately. A custom `name` section holds debug names. A change
there still changes the file hash.

### Command results in the VM tests

The separate exec image runs one command per boot. The supervisor reports its
exit status on vsock port 1022. Read the console for logs only. A missing or
malformed report fails the run. The report parser is in
`elastos/crates/elastos-compute/src/exec_vm.rs`.

## Test it

Run these commands from the repository root. For a quick check, run
`cargo test --locked --manifest-path capsules/agent-host/Cargo.toml`.
The local and end-to-end scripts build the component and use a test process.
They do not start a Home. The first checks the component imports. The second
follows a task through the bridge to the saved document.

```bash
./capsules/agent-host/verify.sh      # format, tests, lints, the component
./capsules/agent-host/run-local.sh   # loads it in the Runtime's engine
./capsules/agent-host/run-e2e.sh     # an owner, their answers and the real bridge
python3 -I capsules/agent-host/falsify.py   # breaks each rule and sees its test fail
```
