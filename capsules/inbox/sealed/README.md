# Inbox, the sealed app

What waits for a person's answer, on a screen that Home draws
([`docs/UI_V03.md`](../../../docs/UI_V03.md)). The app runs apart, as every
other app. It gets no address, no key, no passkey and no token, and it never
hears which action of Home stands behind an answer.

| File | What it does |
| --- | --- |
| `src/requests.rs` | What Home told: the requests, the two lists, which one is open |
| `src/page.rs` | The screen for the state of now, and the rows Home asks for |
| `src/app.rs` | What happens when the person or Home does something |
| `src/lib.rs` | The calls to Home |

## Who does what

| | |
| --- | --- |
| The app | shows the requests, says **no** for the person, and asks Home for a yes |
| Home's service `inbox` | knows the requests, which answers there are and in which words: `elastos-server/src/api/gateway_inbox_service.rs` |
| Home's own question | shows the request as Home has it and takes the **yes**, with the passkey step when one is needed: `capsules/home/browser/gui/screen/request-question.js` |

An answer names the request, the answer and the mark of the content that the
person read. When the request is another one by then, nothing is done, and the
person sees the new one first.

Where the list stands alone, on a phone and in Home's side panel, what waits for
an answer stands in front with its answers beside it. A request that does not
fit there whole has "Show all" instead: a person answers what they could read.

Buttons that came under the person's hand by themselves take no press for a
moment (`HAND_WAIT_MS`). A question of Home whose request is gone or changed
meanwhile is taken away, and what was said about a request goes when its content
does. News is read only when its list stood in front of the person.

The sentences are in `words/<language>/inbox.json` (docs/WORDS.md). The words of
others are marked, so Home's page leaves them as they are.

The service `inbox` of docs/UI_V03.md has every operation and every field that
the app uses. `answer` is called as a task, because a person needs time.

## Build and test

```bash
scripts/build-component-capsule.sh capsules/inbox/sealed
(cd capsules/inbox/sealed && cargo test)
node scripts/inbox-screens-browser.mjs
```

The app's tests keep its screens in `screens.json`, and the last command draws
them in Home's own page, on a desk and on a phone.

Release and source installations use the Inbox component.
