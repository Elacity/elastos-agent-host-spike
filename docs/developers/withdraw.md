# Withdraw an app
<!-- walk: friends -->

You withdraw a version when it has a mistake that nobody should keep, or when you no longer offer the app. The withdrawal is a signed notice with your reason. It stays for good.

<!-- the friend sees: lists | 1.2.0 -->

```sh run
elastos catalog revoke <third-id> --reason "It can lose the last entry"
```

```text says
Withdrawn: lists 1.2.0
You offer no app now.
```

**Home offers one version of each app.** Version 1.2.0 replaced 1.1.0, which replaced 1.0.0. Withdrawing 1.2.0 leaves this list empty. Earlier versions stay off the list.

Take the ID that publishing printed. The build printed another one, and with that nothing happens. The command then shows what you offer:

```sh run fails
elastos catalog revoke <built-id> --reason "The wrong ID"
```

```text says
Error: Nothing was withdrawn. You offer no app with this ID now.
Publishing can give an app another ID than its build had.
```

## What it does

- **At once:** your Home hands the app to nobody any more, and Marketplace refuses it.

<!-- the friend removes: lists -->
<!-- the friend cannot install: lists | 1.2.0 | offer_ended -->

- **When another Home reads your list:** it closes the version if it is open, and does not open it again. Another Home checks your list automatically when it starts and then every hour while it runs, or right away when its owner runs `elastos catalog refresh --publisher <your key>`. Until it reads your list, a copy that somebody installed goes on working, because your Home cannot reach into another one.
- **The saved data stays.** The person finds it again in your next version.

## Withdraw or update?

| What happened | What to do |
| --- | --- |
| A mistake, and you have a better version | [Publish the update](updates.md), and tell people that it is there. |
| A mistake that harms people while they wait | Publish the update, then withdraw each version that has the mistake. |
| You give the app up | Withdraw each version that people may still have. Tell them what to use instead. |

People may still have versions 1.0.0 and 1.1.0. To withdraw each earlier version, use `--unlisted` with the ID you saved when you published it. Home prints that ID in place of the name and version.

```sh run
elastos catalog revoke <published-id> --unlisted --reason "Use 2.0 when it is there"
```

```text says
Withdrawn: <published-id>
You offer no app now.
```

```sh run
elastos catalog revoke <second-id> --unlisted --reason "Use 2.0 when it is there"
```

```text says
Withdrawn: <second-id>
You offer no app now.
```

## After it

A withdrawn version cannot be published again. The next one needs a higher number:

```json merge=capsule.json
{
  "version": "2.0.0"
}
```

```sh run
elastos capsule build --replace
elastos publish dist/bundle --bundle --key "<publisher-key>"
```

```text says
Published. Other people see it while this Home is running.
```

Make a new private copy of your `publisher` folder now. It holds the withdrawals, and other Homes refuse a list that has fewer of them than before.
