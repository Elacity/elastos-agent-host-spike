# What a service, an app or a WebSpace says it can do

A program or an agent finds out at the moment it needs something what there is and how to use it. The maker says it once,
in one form, and signs it.

## The idea

An AppCapsule or WebSpace can describe itself. A path on Windows locates a program, but it cannot tell a caller
which interfaces, methods and parameters are available at run time. A DigitCapsule can carry this class
information with its executable so that a caller can inspect it before use.

## The form

It is `interfaces` in `capsule.json`, the form that Home's own apps have had all along
([contract](CAPSULE_INTERFACE_CONTRACT.md)): an id, a version, and methods. A method has a description, the resource and
the operation of the call, the shape of the question and the shape of the answer. The file lies in the signed bundle, so
the maker's signature covers it. There is no second form.

| Who | Where it stands | Who checks it |
| --- | --- | --- |
| A service of another maker | in its bundle, from `says` in `service.json` | Home, at build, publish, install and at each question |
| A WebSpace | made from the description that its operator signed; read it as `_about.json` at the top of the WebSpace | Home does all of it itself |
| Home's own apps | in their manifest | Home, by its bindings |

A shape uses a small part of JSON Schema: `object`, `array`, `string`, `integer`, `number`, `boolean`, with `properties`,
`required`, `items`, `maxItems`, `enum`, `maxLength`, `minimum`, `maximum` and `description`. Any other word is refused, so
nobody relies on a rule that Home does not keep.

## Home holds the maker to it

- Each operation of a service stands in the form exactly once, with the same risk that the owner is asked about. Otherwise
  the service is not built, not published and not installed.
- A question that does not fit never reaches the service. The app is told which field is wrong, never what stood in it.
- An answer that does not fit never reaches the app.
- A service from before this form goes on as it was. Asked what it can do, Home says that it does not say.

## How to read it

| Who reads | How |
| --- | --- |
| An app | `localhost://x-<maker>-<word>/describe`, an operation that Home answers itself for each service that the app names in its signed asks. It needs the person's yes to read from that service, and works also while the service does not run. |
| An app, for a WebSpace | the file `localhost://WebSpaces/<name>/_about.json` |
| The Assistant, an agent of Home, System | `GET /api/capsules/interfaces`; what other makers offer here stands under `from_other_makers`. `null` there means that Home could not look, and an empty list that there is nothing. |

`describe` also gives `tools`: the same methods in the form of the Model Context Protocol, for an AI's helper.

Reading allows nothing. A call names the resource and the operation, the app needs both in its signed asks, and the person
decides as for any other call.

## What is not there

- An app of another maker cannot be called by other programs, so it has nothing to say in this form yet.
- [Parts that explain themselves](SELF_DESCRIBING_PARTS.md) have a typed interface of their own and are still off. Whether
  the two forms should become one remains open. We recommend generating this form from the part's description.
