//! The sealed stream over a connection in memory.

use std::io::ErrorKind;

use ed25519_dalek::SigningKey;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, ReadHalf, WriteHalf};

use super::super::stream::{self, Arrived, NotSealing, SealedReader, SealedWriter, HELLO};

/// Everything here is in memory. Who waits this long waits forever.
const ENOUGH: std::time::Duration = std::time::Duration::from_secs(20);

type Seals = SealedWriter<WriteHalf<DuplexStream>>;
type Opens = SealedReader<ReadHalf<DuplexStream>>;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

/// Anna's Home calls Ben's, over a connection that holds `room` bytes.
async fn call(room: usize) -> ((Seals, Opens), (Seals, Opens)) {
    let (anna, ben) = (key(1), key(2));
    let (near, far) = tokio::io::duplex(room);
    let (read, write) = tokio::io::split(near);
    let mut caller = stream::call(write, read, &anna, &ben.verifying_key()).unwrap();
    let (read, write) = tokio::io::split(far);
    let caller_key = anna.verifying_key();
    let arrived = stream::answer(write, read, &ben, &caller_key);
    // The first line leaves with the first bytes.
    let (arrived, _) = tokio::join!(arrived, async { caller.0.flush().await.unwrap() });
    let Ok(Arrived::Sealed(write, read)) = arrived else {
        panic!("a sealed stream is opened as one");
    };
    (caller, (*write, *read))
}

/// Falsifier: say that a whole write is taken when one frame of it is.
#[tokio::test]
async fn both_sides_of_a_stream_carry_everything_in_order() {
    for (room, length) in [(64, 1), (64, 5_000), (1 << 20, 0), (4_096, 300_000)] {
        let ((mut ask, mut answer), (mut reply, mut asked)) = call(room).await;
        let words: Vec<u8> = (0..length).map(|at| (at % 251) as u8).collect();
        let back: Vec<u8> = words.iter().rev().copied().collect();
        let caller = async {
            ask.write_all(&words).await.unwrap();
            ask.shutdown().await.unwrap();
            let mut got = Vec::new();
            answer.read_to_end(&mut got).await.unwrap();
            got
        };
        let answerer = async {
            let mut got = Vec::new();
            asked.read_to_end(&mut got).await.unwrap();
            reply.write_all(&back).await.unwrap();
            reply.shutdown().await.unwrap();
            got
        };
        let (got_back, got) = tokio::join!(caller, answerer);
        assert_eq!(
            (got, got_back),
            (words, back),
            "{length} bytes, room for {room}"
        );
    }
}

/// A question is answered while the stream stays open, as a page's stream to
/// another Home does. Falsifier: keep a frame until a flush.
#[tokio::test]
async fn words_arrive_without_a_flush_or_an_end() {
    let ((mut ask, mut answer), (mut reply, mut asked)) = call(1 << 16).await;
    let talk = async {
        for round in 0..3u8 {
            ask.write_all(&[round; 4]).await.unwrap();
            let mut got = [9; 4];
            asked.read_exact(&mut got).await.unwrap();
            assert_eq!(got, [round; 4]);
            reply.write_all(&[round + 1]).await.unwrap();
            assert_eq!(answer.read_u8().await.unwrap(), round + 1);
        }
    };
    let talk = tokio::time::timeout(ENOUGH, talk).await;
    talk.expect("the words wait for a flush");
}

/// Falsifiers, each alone: leave the place or the last frame's bit out of the
/// number of a frame, or take the end of the connection for the end of the
/// stream.
#[tokio::test]
async fn a_stream_that_was_cut_off_or_changed_is_not_taken_for_whole() {
    // Everything that Anna's Home gives the connection for one message.
    let kept = async {
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(near);
        let (mut ask, _answer) =
            stream::call(write, read, key(1), &key(2).verifying_key()).unwrap();
        ask.write_all(b"pay ten").await.unwrap();
        ask.write_all(b" thousand").await.unwrap();
        ask.shutdown().await.unwrap();
        let mut kept = Vec::new();
        far.read_to_end(&mut kept).await.unwrap();
        kept
    }
    .await;
    let read = async |given: &[u8], caller: u8, own: u8| {
        let (near, far) = tokio::io::duplex(1 << 16);
        let (_near_read, mut near_write) = tokio::io::split(near);
        near_write.write_all(given).await.unwrap();
        near_write.shutdown().await.unwrap();
        let (read, write) = tokio::io::split(far);
        let caller = key(caller).verifying_key();
        match stream::answer(write, read, &key(own), &caller).await? {
            Arrived::Readable(..) => panic!("a sealed stream is not readable"),
            Arrived::Sealed(_, mut asked) => {
                let mut got = Vec::new();
                asked.read_to_end(&mut got).await.map(|_| got)
            }
        }
    };
    assert_eq!(read(&kept, 1, 2).await.unwrap(), b"pay ten thousand");
    // The parts: the first line, two frames, and the last one, which is empty.
    let first = HELLO.len() + 64 + 3;
    let ends = [first, first + 4 + 7 + 16, first + 2 * (4 + 16) + 16];
    assert_eq!(kept.len(), ends[2] + 4 + 16);
    for end in [ends[0], ends[1], ends[2], ends[1] + 1, kept.len() - 1] {
        let cut = read(&kept[..end], 1, 2).await.unwrap_err();
        assert_eq!(cut.kind(), ErrorKind::UnexpectedEof, "after {end}");
    }
    // The last frame in the place of another, and frames in another order.
    let mut early = kept[..ends[1]].to_vec();
    early.extend_from_slice(&kept[ends[2]..]);
    let mut turned = kept[..ends[0]].to_vec();
    turned.extend_from_slice(&kept[ends[1]..ends[2]]);
    turned.extend_from_slice(&kept[ends[0]..ends[1]]);
    turned.extend_from_slice(&kept[ends[2]..]);
    let mut longer = kept.clone();
    longer.push(0);
    // The first of two frames is called the last one, and nothing follows it.
    let mut shorter = kept[..ends[1]].to_vec();
    shorter[ends[0]] ^= 0x80;
    for given in [early, turned, longer, shorter] {
        let changed = read(&given, 1, 2).await.unwrap_err();
        assert_eq!(changed.kind(), ErrorKind::InvalidData);
    }
    for at in (HELLO.len()..kept.len()).step_by(7) {
        let mut changed = kept.clone();
        changed[at] ^= 1;
        assert!(read(&changed, 1, 2).await.is_err(), "byte {at}");
    }
    // Another Home does not open it, and it opens for nobody as the word of
    // a Home that did not send it.
    assert!(read(&kept, 1, 3).await.is_err());
    assert!(read(&kept, 3, 2).await.is_err());
}

/// Falsifier: read the refusal as the start of a sealed answer.
#[tokio::test]
async fn a_home_that_does_not_seal_is_known_by_its_answer() {
    let (near, far) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(near);
    let (mut ask, mut answer) = stream::call(write, read, key(1), &key(2).verifying_key()).unwrap();
    ask.write_all(b"{\"op\":\"provider_invoke\"}\n")
        .await
        .unwrap();
    let mut far = tokio::io::BufReader::new(far);
    let mut line = String::new();
    tokio::io::AsyncBufReadExt::read_line(&mut far, &mut line)
        .await
        .unwrap();
    // It is a request like any other, with an operation that Home does not know.
    let line: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(line["op"], "sealed/1");
    assert_eq!(line.as_object().unwrap().len(), 2);
    far.write_all(b"{\"ok\":false,\"error\":\"unknown op\"}\n")
        .await
        .unwrap();
    let refused = answer.read_u8().await.unwrap_err();
    assert!(stream::is_not_sealing(&refused), "{refused:?}");
    assert_eq!(refused.to_string(), NotSealing.to_string());
}

/// Falsifier: drop what was read to find out, and a readable request loses its
/// first letters.
#[tokio::test]
async fn a_readable_call_is_left_as_it_came() {
    for said in [
        &b"{\"op\":\"file\",\"path\":\"a\"}\n"[..],
        b"{\"op\":\"s",
        b"x",
        b"",
    ] {
        let (mut near, far) = tokio::io::duplex(1 << 10);
        near.write_all(said).await.unwrap();
        near.shutdown().await.unwrap();
        let (read, write) = tokio::io::split(far);
        let caller = key(1).verifying_key();
        let Ok(Arrived::Readable(_, mut asked)) =
            stream::answer(write, read, &key(2), &caller).await
        else {
            panic!("a readable call is one");
        };
        let mut got = Vec::new();
        asked.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, said);
    }
}

/// Falsifier: count a write as taken that was given up half way.
#[tokio::test]
async fn a_write_that_was_given_up_is_not_answered_with_other_words() {
    let ((mut ask, _answer), (_reply, mut asked)) = call(16).await;
    let given_up = std::time::Duration::from_millis(20);
    let first = tokio::time::timeout(given_up, ask.write_all(&[1; 100])).await;
    assert!(first.is_err(), "there is room for sixteen bytes only");
    let other = tokio::time::timeout(ENOUGH, ask.write_all(&[2; 100])).await;
    let other = other.expect("other words are refused at once").unwrap_err();
    assert_eq!(
        other.to_string(),
        "a write to a sealed stream was given up half way"
    );
    // The same words go on where they were.
    let whole = async {
        ask.write_all(&[1; 100]).await.unwrap();
        ask.shutdown().await.unwrap();
    };
    let mut got = Vec::new();
    let (_, read) = tokio::join!(whole, asked.read_to_end(&mut got));
    read.unwrap();
    assert_eq!(got, [1; 100]);
}

/// Two real connections, and the other side reads nothing. Falsifier: wait for
/// the end of the stream without a limit in `PeerSend::finish_relay`.
#[tokio::test]
async fn a_relay_to_a_home_that_stopped_reading_is_given_up() {
    use crate::carrier::sealed_stream::{open_from, Own};
    use iroh::{endpoint::presets::Minimal, Endpoint};
    use tokio::time::{timeout, Duration};

    let name = b"sealed-test".to_vec();
    let far = Endpoint::builder(Minimal).alpns(vec![name.clone()]);
    let far = far.bind().await.unwrap();
    let near = Endpoint::builder(Minimal).bind().await.unwrap();
    let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&far).await;
    let (conn, _other) = tokio::join!(near.connect(address, &name), async {
        far.accept().await.unwrap().await.unwrap()
    });
    let conn = conn.unwrap();
    let home = tempfile::tempdir().unwrap();
    super::switch(home.path(), true);
    let opened = open_from(home.path(), &Own::of(&near), &conn).await;
    let (mut send, _recv) = opened.unwrap();
    let full = async {
        loop {
            let some = send.write_all(&[7; 64 * 1024]);
            if timeout(Duration::from_millis(500), some).await.is_err() {
                break;
            }
        }
    };
    timeout(Duration::from_secs(20), full).await.unwrap();
    let ended = timeout(Duration::from_secs(20), send.finish_relay()).await;
    ended.expect("the end of the stream is given up");
    near.close().await;
    far.close().await;
}
