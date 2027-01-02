//! A chat stands in the order in which a Home saved it, whatever its clock and the
//! friend's say. Each read opens the stored messages again.
use super::*;

const HOUR: u64 = 60 * 60;

impl Friends {
    fn check_order(&self, now: u64, words: &[&str]) {
        for home in [self.alices_chat(), self.bobs_chat()] {
            let shown = home.details(None, now).unwrap();
            let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, words);
        }
        assert_eq!(self.bobs_summaries(now), words);
        let pair = &self.pair;
        for last in [
            preview(&self.alice, &pair.store_a, &pair.profile_a),
            preview(&self.bob, &pair.store_b, &pair.profile_b),
        ] {
            assert_eq!(last.text, *words.last().unwrap());
        }
    }

    async fn question(&self, now: u64) -> String {
        self.turn(true);
        self.write("q", "Ready?", None, &[], now).await.unwrap();
        self.alices_chat().details(None, now).unwrap().messages[0]
            .message_id
            .clone()
    }
}

/// This held before the rule too.
#[tokio::test]
async fn a_retry_two_seconds_before_expiry_still_uses_the_original() {
    let friends = Friends::new().await;
    let now = friends.start;
    let expires = now + DAY;
    let original = friends.envelope("retry", false, now);
    let store = friends.alices_store();
    store.persist_message(&original, false, now).unwrap();
    friends
        .write("later", "later", None, &[], expires)
        .await
        .unwrap();
    let context = friends.context(&friends.alice, &friends.pair.profile_a);
    let retry = DirectSendIntent {
        request_id: "retry",
        conversation_id: &friends.pair.conversation_id,
        text: "retry",
        retry_existing: true,
        now: expires - 2,
    };
    let result = friends
        .alice
        .send_with_context(&context, retry, DirectExtras::default())
        .await;
    assert_eq!(result, Ok(DirectDeliveryStatus::Pending));
    assert_eq!(
        store.sent_message("retry").unwrap().unwrap().envelope,
        original
    );
    friends.pass(expires - 2).await;
}

#[tokio::test]
async fn a_future_writing_time_cannot_put_the_local_answer_first() {
    let friends = Friends::new().await;
    let now = friends.start;
    let pair = &friends.pair;
    for (id, place) in [("one", None), ("two", Some(now + 30))] {
        let content = DirectMessageContent {
            request_id: id.into(),
            text: id.into(),
            written_at: Some(now + 29),
            place,
            ..DirectMessageContent::default()
        };
        let bytes = prepare_direct_content(
            &pair.key_a,
            &pair.service_a.network_profile(),
            &pair.profile_a,
            (
                &pair.conversation_id,
                &pair.profile_b.document().profile_did,
            ),
            &content,
            now + 30,
        )
        .unwrap();
        friends
            .bob
            .receive(&bytes, &friends.way.alice_device, now)
            .unwrap();
    }
    friends
        .bob
        .persist_outgoing_for_test(
            &pair.profile_b.document().profile_did,
            "answer",
            &pair.conversation_id,
            &pair.profile_a.document().profile_did,
            "Yes",
            now + 1,
        )
        .unwrap();
    assert_eq!(friends.bobs_summaries(now + 1), ["one", "two", "Yes"]);
    let shown = friends.bobs_chat().details(None, now + 1).unwrap();
    assert_eq!(shown.messages[0].written_at, Some(now + 29));
    assert_eq!(shown.messages[2].text, "Yes");
    assert_eq!(
        preview(&friends.bob, &pair.store_b, &pair.profile_b).text,
        "Yes"
    );
}

#[tokio::test]
async fn racing_receives_answer_both_envelopes_but_store_only_one_receipt() {
    use std::time::{Duration, Instant};

    let friends = Friends::new().await;
    let store = friends.bobs_store();
    let now = friends.start + 1;
    let original = friends.envelope("same", false, now - 1);
    let replacement = friends.envelope("same", true, now);
    let receive = |bytes: &[u8]| {
        let answer = friends
            .bob
            .receive(bytes, &friends.way.alice_device, now)
            .unwrap();
        let verified = verify_direct_message(
            bytes,
            &store.network,
            &friends.pair.conversation_id,
            &friends.pair.profile_a,
            &friends.pair.profile_b,
            now,
        )
        .unwrap();
        verify_collaboration_acceptance_receipt(&answer, &verified, now).unwrap();
    };
    std::thread::scope(|scope| {
        // Hold both deliveries at insertion until both passed the early lookup.
        let lock = store.mutation_lock();
        let guard = lock.lock().unwrap();
        let holders = Arc::strong_count(&lock);
        scope.spawn(|| receive(&original));
        scope.spawn(|| receive(&replacement));
        let deadline = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&lock) < holders + 2 {
            assert!(
                Instant::now() < deadline,
                "receives did not reach insertion"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(guard);
    });
    let state = store.load().unwrap().unwrap();
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.receipts.len(), 1);
}

/// Two envelopes bring the same words, and Home stops after it saved the one and
/// before it told Bob. Whoever gets a receipt for the other knows that Bob was told.
#[tokio::test]
async fn a_second_envelope_of_the_same_moment_gets_no_receipt_before_the_person_is_told() {
    let friends = Friends::new().await;
    let store = friends.bobs_store();
    let now = friends.start + 1;
    let first = friends.envelope("same", false, now - 1);
    let second = friends.envelope("same", false, now);
    let path = store.object_path().unwrap();
    assert!(store.persist_message(&first, true, now).unwrap());
    let saved = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(store.records().unwrap().is_empty());
    std::thread::scope(|scope| {
        let lock = store.mutation_lock();
        let guard = lock.lock().unwrap();
        let holders = Arc::strong_count(&lock);
        let device = &friends.way.alice_device;
        let receives = scope.spawn(|| friends.bob.receive(&second, device, now).map(drop));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while Arc::strong_count(&lock) < holders + 1 {
            assert!(std::time::Instant::now() < deadline, "it saves nothing");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // It looked, and the words were not here. Now they are.
        std::fs::write(&path, &saved).unwrap();
        drop(guard);
        receives.join().unwrap().unwrap();
    });
    assert_eq!(store.records().unwrap().len(), 1);
    assert_eq!(friends.bobs_chat().details(None, now).unwrap().unread, 1);
    let pair = &friends.pair;
    let bob = pair.store_b.local_profile_did();
    let told =
        crate::notifications::unread_direct_message_conversations(pair.store_b.data_root(), bob);
    assert!(told.unwrap().contains(&pair.conversation_id));
}

#[tokio::test]
async fn a_late_reply_stays_after_the_question_it_names() {
    let friends = Friends::new().await;
    let now = friends.start + 40;
    let pair = &friends.pair;
    let id = friends.question(now).await;
    let question = &friends.bobs_chat().details(None, now).unwrap().messages[0];
    assert_eq!(question.message_id, id);
    let reply = DirectMessageContent {
        request_id: "answer".into(),
        text: "Yes".into(),
        reply_to: Some(content::DirectReply {
            request_id: question.request_id.clone(),
            own: false,
        }),
        ..DirectMessageContent::default()
    };
    let answer = prepare_direct_content(
        &pair.key_b,
        &pair.service_b.network_profile(),
        &pair.profile_b,
        (
            &pair.conversation_id,
            &pair.profile_a.document().profile_did,
        ),
        &reply,
        now - 2,
    )
    .unwrap();
    friends
        .alices_store()
        .persist_message(&answer, true, now + 60)
        .unwrap();
    let details = friends.alices_chat().details(None, now + 60).unwrap();
    assert_eq!(details.messages[0].text, "Ready?");
    assert_eq!(
        details.messages[1]
            .answers
            .as_ref()
            .unwrap()
            .message_id
            .as_deref(),
        Some(id.as_str())
    );
    assert_eq!(
        preview(&friends.alice, &pair.store_a, &pair.profile_a).text,
        "Yes"
    );
}

#[tokio::test]
async fn plain_words_follow_a_reply_in_both_files_and_previews() {
    let friends = Friends::new().await;
    let now = friends.start + 10;
    let id = friends.question(now - 1).await;
    friends
        .write("a", "Yes", Some(&id), &[], now)
        .await
        .unwrap();
    friends.pass(now).await;
    friends.write("b", "Go", None, &[], now - 2).await.unwrap();
    friends.check_order(now, &["Ready?", "Yes", "Go"]);
}

/// Bob's clock is as far behind as two clocks may differ, and Alice's is put back
/// too. What she wrote before his answer came stands above it, and what she
/// writes after it below.
#[tokio::test]
async fn each_word_stands_where_this_home_saved_it() {
    let friends = Friends::new().await;
    let now = friends.start + 40;
    let pair = &friends.pair;
    let bob = &pair.profile_b.document().profile_did;
    let alice = &pair.profile_a.document().profile_did;
    let id = friends.question(now).await;
    let write = |text: &'static str, reply: Option<String>, at| {
        let friends = &friends;
        async move {
            let id = text.replace(' ', "-");
            let sent = friends.write(&id, text, reply.as_deref(), &[], at).await;
            sent.unwrap();
        }
    };
    // An answer and plain words of one second lie in different files.
    write("an answer", Some(id), now + 1).await;
    write("plain", None, now + 1).await;
    let hi = friends
        .bob
        .persist_outgoing_for_test(bob, "hi", &pair.conversation_id, alice, "hi", now - 32)
        .unwrap();
    let store = friends.alices_store();
    assert!(store.persist_message(&hi, true, now - 5).unwrap());
    write("after hi", None, now - 5).await;
    // An hour back, and then a day ahead.
    write("an hour back", None, now - 3600).await;
    write("a day ahead", None, now + DAY).await;
    write("back again", None, now + 9).await;
    let words = [
        "Ready?",
        "an answer",
        "plain",
        "hi",
        "after hi",
        "an hour back",
        "a day ahead",
        "back again",
    ];
    let shown = |words: &[&str]| {
        let chat = friends.alices_chat().details(None, now + DAY).unwrap();
        let texts: Vec<_> = chat.messages.iter().map(|m| m.text.clone()).collect();
        assert_eq!(texts, words);
        let last = preview(&friends.alice, &pair.store_a, &pair.profile_a);
        assert_eq!(last.text, *words.last().unwrap());
        chat.messages
    };
    let messages = shown(&words);
    // The time beside a word is the clock's.
    assert_eq!(messages[5].at, now - 3600);
    assert_eq!(messages[6].at, now + DAY);
    // A line that is removed leaves the others where they stand.
    friends
        .alices_chat()
        .delete(&messages[6].message_id)
        .unwrap();
    friends
        .alices_chat()
        .delete(&messages[3].message_id)
        .unwrap();
    write("at last", None, now + 10).await;
    let words = [
        "Ready?",
        "an answer",
        "plain",
        "after hi",
        "an hour back",
        "back again",
        "at last",
    ];
    shown(&words);
}

/// A released Home sends what waited in rounds of four, so the fifth message can
/// come first. Alice's words never move for it.
#[tokio::test]
async fn what_waited_at_a_released_home_stands_as_it_was_written_among_itself() {
    let friends = Friends::new().await;
    let start = friends.start;
    let pair = &friends.pair;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("before", start, start + 1);
    let later = start + 600;
    for (words, written) in [("5", 5), ("1", 1), ("2", 2), ("3", 3), ("4", 4)] {
        come(words, start + 10 + written, later);
    }
    let all = ["before", "1", "2", "3", "4", "5"];
    assert_eq!(friends.bobs_summaries(later), all);
    let (alice, bob) = (&pair.profile_a, &pair.profile_b);
    friends
        .bob
        .persist_outgoing_for_test(
            &bob.document().profile_did,
            "yes",
            &pair.conversation_id,
            &alice.document().profile_did,
            "yes",
            later + 1,
        )
        .unwrap();
    // Written before Bob's word, and it came after it.
    come("late", start + 20, later + 2);
    // The clock of Alice's Home was put back, and nothing had to wait.
    come("now", later + 9, later + 9);
    come("and-now", later + 7, later + 10);
    let all = [
        "before", "1", "2", "3", "4", "5", "yes", "late", "now", "and-now",
    ];
    assert_eq!(friends.bobs_summaries(later + 11), all);
    let chat = friends.bobs_chat().details(None, later + 11).unwrap();
    let texts: Vec<_> = chat.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, all);
    let last = preview(&friends.bob, &pair.store_b, &pair.profile_b);
    assert_eq!(last.text, "and-now");
}

/// Bob's clock is 25 seconds behind Alice's. "one" did not get through at first and
/// comes with the next try of her released Home, 14 seconds after "two".
#[tokio::test]
async fn what_waited_is_known_also_when_this_clock_is_behind() {
    let friends = Friends::new().await;
    let start = friends.start;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("one-before", start + 40, start + 15);
    come("two", start + 61, start + 36);
    come("one", start + 60, start + 50);
    assert_eq!(
        friends.bobs_summaries(start + 60),
        ["one-before", "one", "two"]
    );
    // Her clock was put back by two seconds, and nothing had to wait.
    come("now", start + 90, start + 65);
    come("and-now", start + 88, start + 66);
    let all = ["one-before", "one", "two", "now", "and-now"];
    assert_eq!(friends.bobs_summaries(start + 70), all);
    let last = preview(&friends.bob, &friends.pair.store_b, &friends.pair.profile_b);
    assert_eq!(last.text, "and-now");
}

/// Alice's clock was 20 seconds ahead of Bob's once, and both are right again. She
/// writes on without a word of his between. Nothing waits, and her clock goes back
/// by two seconds.
#[tokio::test]
async fn a_difference_of_the_clocks_that_is_gone_moves_no_word() {
    let friends = Friends::new().await;
    let start = friends.start;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("hi", start + 20, start);
    come("now", start + HOUR, start + HOUR);
    come("and-now", start + HOUR - 2, start + HOUR + 1);
    let all = ["hi", "now", "and-now"];
    assert_eq!(friends.bobs_summaries(start + HOUR + 2), all);
    let last = preview(&friends.bob, &friends.pair.store_b, &friends.pair.profile_b);
    assert_eq!(last.text, "and-now");
}

/// The same, and both clocks had been an hour ahead until somebody put them right.
#[tokio::test]
async fn clocks_that_were_an_hour_ahead_move_no_word() {
    let friends = Friends::new().await;
    let start = friends.start;
    let device = &friends.way.alice_device;
    for (words, written, came) in [
        ("hi", start + HOUR + 20, start + HOUR),
        ("now", start, start),
        ("and-now", start + 5, start + 5),
    ] {
        // With its receipt, which has the second of the clock.
        let envelope = friends.envelope(words, false, written);
        friends.bob.receive(&envelope, device, came).unwrap();
    }
    let all = ["hi", "now", "and-now"];
    assert_eq!(friends.bobs_summaries(start + 6), all);
}

/// Bob's clock is 25 seconds behind Alice's, and his Home was off the line for 20
/// seconds. Her released Home sends the last one first, then the four before it. That
/// one took its time too, so it alone does not show how far the clocks are apart.
#[tokio::test]
async fn what_waited_is_known_when_all_of_it_took_its_time() {
    let friends = Friends::new().await;
    let start = friends.start;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("before", start + 25, start);
    come("5", start + 40, start + 30);
    for (words, written) in [("1", 36), ("2", 37), ("3", 38), ("4", 39)] {
        come(words, start + written, start + 30);
    }
    let all = ["before", "1", "2", "3", "4", "5"];
    assert_eq!(friends.bobs_summaries(start + 40), all);
    // Minutes later two more: the later one needed five seconds, the other fifteen.
    come("7", start + 281, start + 261);
    come("6", start + 280, start + 270);
    let all = ["before", "1", "2", "3", "4", "5", "6", "7"];
    assert_eq!(friends.bobs_summaries(start + 280), all);
}

/// Two prompt words of Alice stand as they came, though her clock was put back
/// between them. One that she wrote before both waited, and stands above both.
#[tokio::test]
async fn what_waited_stands_above_all_that_was_written_later() {
    let friends = Friends::new().await;
    let start = friends.start;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("second", start + 100, start + 100);
    come("third", start + 98, start + 101);
    assert_eq!(friends.bobs_summaries(start + 101), ["second", "third"]);
    come("first", start + 50, start + 102);
    let all = ["first", "second", "third"];
    assert_eq!(friends.bobs_summaries(start + 102), all);
}

/// Lines from before this rule stand as they stood. The next one comes behind
/// them all, whatever the clock says.
#[tokio::test]
async fn a_conversation_from_before_keeps_the_order_that_it_had() {
    let friends = Friends::new().await;
    let start = friends.start;
    let store = friends.bobs_store();
    let come = |words: &str, written: u64, came: u64| {
        let envelope = friends.envelope(words, false, written);
        assert!(store.persist_message(&envelope, true, came).unwrap());
    };
    come("one", start, start + 1);
    let pair = &friends.pair;
    let (alice, bob) = (&pair.profile_a, &pair.profile_b);
    friends
        .bob
        .persist_outgoing_for_test(
            &bob.document().profile_did,
            "yes",
            &pair.conversation_id,
            &alice.document().profile_did,
            "yes",
            start + 60,
        )
        .unwrap();
    come("late", start + 10, start + 90);
    store.note(|notes| notes.lines_from = None).unwrap();
    assert_eq!(friends.bobs_summaries(start + 90), ["one", "late", "yes"]);
    come("later", start + 20, start + 70);
    let all = ["one", "late", "yes", "later"];
    assert_eq!(friends.bobs_summaries(start + 100), all);
    let lines = store.load().unwrap().unwrap().messages;
    assert_eq!(lines.last().unwrap().recorded_at, start + 91);
}

/// Home stops at any moment while Alice writes and while Bob's Home takes it in.
/// Her words go out, also days later, and Bob is told that they are new.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_at_any_moment_leaves_no_plain_words_behind_and_none_unmarked() {
    use elastos_common::durable_file::stop_after;

    for steps in 0..64 {
        let friends = Friends::new().await;
        let now = friends.start;
        let context = friends.context(&friends.alice, &friends.pair.profile_a);
        let intent = |now| DirectSendIntent {
            request_id: "words",
            conversation_id: &friends.pair.conversation_id,
            text: "words",
            retry_existing: false,
            now,
        };
        let send = friends
            .alice
            .send_with_context(&context, intent(now), DirectExtras::default());
        let runtime = tokio::runtime::Handle::current();
        let sent = tokio::task::block_in_place(|| {
            stop_after(steps, || runtime.block_on(send).map_err(|_| ()))
        });
        let store = friends.alices_store();
        let there = !store.records().unwrap().is_empty();
        assert!(
            !there || store.notes().unwrap().waits("words"),
            "step {steps}"
        );
        if sent.is_some() {
            assert!(there);
            break;
        }
        assert!(steps < 63);
    }
    for steps in 0..64 {
        let friends = Friends::new().await;
        let now = friends.start + 1;
        let words = friends.envelope("words", false, now - 1);
        let take = || {
            let device = &friends.way.alice_device;
            friends.bob.receive(&words, device, now).map(|_| ())
        };
        let done = stop_after(steps, take);
        take().unwrap();
        let chat = friends.bobs_chat().details(None, now).unwrap();
        assert_eq!((chat.messages.len(), chat.unread), (1, 1), "step {steps}");
        if done.is_some() {
            break;
        }
        assert!(steps < 63);
    }
}

/// An answer has to be asked about first, and words alone do not. They still go
/// one after the other, whichever pass comes first, also to an older Home, and
/// when the first ones have to be signed anew.
#[tokio::test]
async fn words_alone_do_not_overtake_what_was_written_before_them() {
    for older in [true, false] {
        for wait in [HOUR, DAY + HOUR] {
            let friends = Friends::new().await;
            let start = friends.start;
            let alice = &friends.pair.profile_a.document().profile_did;
            friends.way.older.store(older, Ordering::SeqCst);
            let write = |id: &'static str, reply, at| friends.write(id, id, reply, &[], at);
            write("one", None, start).await.unwrap();
            let one = friends.alices_chat().details(None, start).unwrap().messages[0]
                .message_id
                .clone();
            write("yes", Some(one.as_str()), start + 1).await.unwrap();
            write("later", None, start + 2 * HOUR).await.unwrap();
            friends.pass(start + 2 * HOUR).await;
            friends.turn(true);
            let now = start + 2 * HOUR + wait;
            friends.alice.retry_pending(alice, now).await.unwrap();
            assert!(friends.bobs_store().records().unwrap().is_empty());
            friends.pass(now).await;
            assert_eq!(friends.bobs_summaries(now), ["one", "yes", "later"]);
            // What a released Home shows: by the second of the envelope.
            let lines = friends.bobs_store().load().unwrap().unwrap().messages;
            let sent = lines
                .iter()
                .map(|line| stored_message(line).unwrap().1.created_at);
            let sent: Vec<_> = sent.collect();
            assert!(sent.is_sorted(), "{sent:?}, older: {older}, {wait}");
        }
    }
}

/// The clock was a day ahead and was put back. What Alice wrote then waits longer
/// than an envelope lives. It says when she wrote it, and not the number of its line.
#[tokio::test]
async fn a_message_that_is_signed_again_keeps_the_time_of_its_writing() {
    let friends = Friends::new().await;
    let now = friends.start;
    for (words, at) in [("ahead", now + DAY), ("back", now + 9), ("next", now + 20)] {
        friends.write(words, words, None, &[], at).await.unwrap();
    }
    let late = now + 3 * DAY;
    friends.turn(true);
    friends.pass(late).await;
    let words = ["ahead", "back", "next"];
    let times = [now + DAY, now + 9, now + 20];
    let chat = friends.alices_chat().details(None, late).unwrap();
    assert!(chat
        .messages
        .iter()
        .all(|message| message.state == MessageState::Arrived));
    let shown: Vec<_> = chat
        .messages
        .iter()
        .map(|message| (message.text.as_str(), message.at))
        .collect();
    assert_eq!(shown, words.into_iter().zip(times).collect::<Vec<_>>());
    // The former page and the row in the list say the same.
    let pair = &friends.pair;
    let summaries = friends
        .alice
        .message_summaries(&pair.store_a, &pair.profile_a, &pair.conversation_id, late)
        .unwrap();
    let former: Vec<_> = summaries.iter().map(|message| message.created_at).collect();
    assert_eq!(former, times);
    let last = preview(&friends.alice, &pair.store_a, &pair.profile_a);
    assert_eq!((last.text.as_str(), last.created_at), ("next", now + 20));
}

/// Alice's photo and Bob's plain answer lie in different files. The answer stands
/// below it in both chats: in the photo's second, a second later, and also when
/// the clocks were put back in between.
#[tokio::test]
async fn an_answer_stands_below_the_photo_of_the_same_second() {
    for (later, back) in [(0, 0), (1, 0), (0, 2)] {
        let friends = Friends::new().await;
        let start = friends.start;
        friends.question(start).await;
        let photo = friends.photo("table.jpg", 900);
        let at = start + 5;
        friends
            .write("p", "The table is set.", None, &[photo.id], at)
            .await
            .unwrap();
        friends.pass(at).await;
        let answered = at + later - back;
        let pair = &friends.pair;
        let answer = friends
            .bob
            .persist_outgoing_for_test(
                &pair.profile_b.document().profile_did,
                "a",
                &pair.conversation_id,
                &pair.profile_a.document().profile_did,
                "Coming",
                answered,
            )
            .unwrap();
        let store = friends.alices_store();
        assert!(store.persist_message(&answer, true, answered).unwrap());
        friends.check_order(at + 9, &["Ready?", "The table is set.", "Coming"]);
    }
}
