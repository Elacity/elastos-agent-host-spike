# Every refusal and what to do
<!-- short: Every refusal -->

When a command, Home or a call of your app says no, it says why in one sentence. Search this page for a few words of it: every such sentence is here. `…` stands for the piece that changes, such as a name or a number.

- A command writes its reason to the error output and ends with a code other than 0.
- In an app, the reason is the text of a `HostError`. An app that returns it ends, and the person reads it.
- Home puts a code in front of a refusal at the install or the start of an app, such as `bundle_unsigned`. The code stays the same when the sentence gets better words.

A test compares this page with the source code of the app library, the build, the preview, the checks at install and at every start, the calls of a running app, publishing and Marketplace. A sentence that is new there, or no longer there, fails the test. What Home says about other things, such as its settings or its wallet, is not here.
