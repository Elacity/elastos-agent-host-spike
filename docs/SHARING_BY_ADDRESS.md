# Sharing by address: `did://`

What somebody shares with you has an address: the person, and the name of the file.

```text
did://key:z6MkhaXg…/Rent contract.txt
```

## The idea

A person can share files with a friend through a `did://` WebSpace. The address identifies the file.
A capability gives the friend permission to use it.

## How it works

- The part after `did://` is the person's public identity without its first `did:`. `DID://`, and the whole
  `did:key:…`, name the same person.
- In a list a person stands with their name and the end of their identity, `Bob (Eta2do)`. That leads to the same place,
  until Bob takes another name. The address by identity stays.
- It is a WebSpace. Library shows it under Spaces, and any app reads it as
  `localhost://WebSpaces/did/key:z6Mk…/Rent contract.txt` once the person allowed it. No app needs a new interface.
- Your own address shows what you share with single people. A contact's address shows what they shared with you.
- The capability is the share itself, as "Share with one person" makes it: the other Home gives the file to this one
  contact, each time it is asked, until it is stopped. The address is no secret and opens nothing.
- Two files with one name: the older one keeps it, the next one is `Rent contract (2).txt`. So an address goes on naming
  the same file.
- Nothing can be written there. A person shares in Library.

## Homes from before

A share goes out as the same message as ever: the name, the size and `elastos://<cid>`. A Home that has never heard of
these addresses sends it, and a Home that has them finds the file in it. In the other direction nothing changes either.

## What Home says

| What is so | What you read |
| --- | --- |
| It was taken back, or was never for you | This file is no longer shared with you. |
| The other Home does not answer | The Home of this person does not answer now. Try again later. |
| Home could not look | Home could not look at what people share with you. An empty list is only shown when there is nothing. |
| You opened it before | It is here, also when the other Home is not there. |

## Limits

- Only files up to the size that "Share with one person" takes, and no folders.
- The list comes from messages, so a file that was taken back still stands in it until you open it.
- Files for all contacts, and those in Community, are not in it.

## Open questions

1. Is `did://key:z6Mk…/file` the way to write it? We recommend it: it is the identity itself with `//` after its first word.
2. Should an Elastos Number stand in place of the key, `did://1234-5678/file`? We recommend yes, once numbers are on.
