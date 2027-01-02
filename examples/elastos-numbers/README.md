# Elastos Numbers: how to show it

> **Earlier messaging interface.** `call_by_number.rs` passes a number as text.
> `elastos capsule build` refuses this form. The walkthrough below describes
> the older app. For the current interface, see [Bus v2](../../docs/BUS_V2.md#messages)
> and [Postcard](../developers/postcard/lib.rs).

A first version for review. What it is, whose idea it is and what is open: [docs/ELASTOS_NUMBERS.md](../../docs/ELASTOS_NUMBERS.md).

## In one minute, without a Home

```bash
cd elastos
cargo run -p elastos-number --example two_people
```

It plays the life of one number: Bob takes it, Alice calls him, she swaps two digits, he gets a second device, he moves to a new
one, he gives the number back and takes it again. The book and the checks are the ones that Home uses. The people's Profiles are
small ones made for the example.

## With two Homes

You need two Homes whose people are contacts in People: Alice's and Bob's.

1. Alice's Home keeps the numbers. In System, About, **Elastos Numbers**, choose **This Home** and save. **Your number** is there now.
   Press **Get a number**. The line at the end of the section says what the other Home needs.
2. Bob's Home asks Alice's. There, choose **Another Home**, enter the ID from that line, save, and press **Get a number**. No Home has
   to start again.
3. Make the app on Alice's computer:

   ```bash
   elastos capsule init call-by-number
   cp <this folder>/call_by_number.rs call-by-number/src/lib.rs
   ```

   In `call-by-number/capsule.json`, add the messaging interface to `wit_interfaces`, and what the app may ask for:

   ```json
   "elastos:messaging@0.1": "95b70ca8b4bc26821d362387f04cfa4b7862f15611c51d0638b6d78fdf340f07"
   ```

   ```json
   "asks": [
     { "resource": "elastos://messaging/inbox/send", "actions": ["message"] },
     { "resource": "elastos://messaging/inbox/next_event", "actions": ["message"] }
   ]
   ```

   Build, sign and install it as [docs/CAPSULE_AUTHORING.md](../../docs/CAPSULE_AUTHORING.md) says.
4. Open the app, type Bob's number, and write to him. Inbox asks once whether the app may do that. The app says that Bob has it.

What to point at:

- **A typing mistake.** Swap two digits of the number. The app hears "this number has a typing mistake", and nothing was sent.
- **Whose number is this?** In System, About. It also works in People, Add: type a number in place of the invite. People says who that is
  and how their ID ends, and asks them only when you press again.
- **The number stays, the device changes.** Restore Bob's Home on another computer, turn numbers on there and get a number: it
  is the same one, and the next message goes to the new computer.
- **A number gives no right.** Remove Bob from Alice's contacts, and his number leads her nowhere.
- **Given back.** Press **Give it back**. Nobody else gets the number, and Bob can take it again.
- **Passed on.** Bob chooses Alice under **Pass your number on**. She sees it in her System and takes it. Until then it is his.
- **Off again.** Choose **Nobody** in System, and Home knows no numbers.

Say this too: Alice's Home gave out these numbers itself. They are registered nowhere and cost nothing. Who will issue
numbers is open.

The three-Home script below uses the earlier example. Its build step stops
before it can show the full exchange.

```bash
scripts/v3-installed-binary-acceptance.sh --path 17 --build-only
python3 examples/elastos-numbers/check_homes.py target/release
```

## A connection that keeps the numbers

[same_computer_numbers.rs](../connection-module/same_computer_numbers.rs) is a connection module with a book of numbers behind it. With
`elastos config set elastos_numbers connection`, Home asks the module in use. The contract is in
[docs/CONNECTION_MODULE.md](../../docs/CONNECTION_MODULE.md). The office that this module asks is played by the test
`a_module_keeps_the_numbers_of_its_connection`; there is no program for it yet.
