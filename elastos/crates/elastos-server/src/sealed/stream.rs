//! One stream of the connection, sealed for the Home at the other end.
//!
//! ```text
//! caller   → {"op":"sealed/1","key":"<64 hex>"}\n  frame  frame  …
//! answerer → 0x01  <32 bytes>                      frame  frame  …
//! frame      u32: the last-frame bit and the length  ‖  the sealed bytes
//! ```
//!
//! Each side makes a key for this stream alone. The caller's frames open only
//! with the answerer's own key, and only when the caller holds the key it is
//! known by. The answer mixes in both keys made for this stream, so what was
//! kept of it opens for nobody later, not even with a Home's own key.
//!
//! The first line is a request that a Home without this module answers with a
//! refusal it always had. The caller then ends with [`NotSealing`], and nothing
//! readable was said. A stream that ends without its last frame was cut off,
//! and the reader says so instead of taking the part for the whole.
//!
//! What still shows: that two Homes talk, when, and about how much.

use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use aes_gcm::aead::AeadInPlace;
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use ed25519_dalek::VerifyingKey;
use elastos_identity::{DidSigner, Sealing};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, ReadBuf};
use x25519_dalek::{PublicKey, StaticSecret};

use super::{agree, ask, fresh_secret, public_half, NotForThisKey};

/// The first line up to the caller's key. It is a request with an operation
/// that Homes without this module do not know.
pub const HELLO: &[u8] = br#"{"op":"sealed/1","key":""#;
const HELLO_END: &[u8] = b"\"}\n";
/// The first byte of a sealed answer. A readable one starts with `{`.
const ANSWER: u8 = 1;
/// The most a frame carries.
const FRAME: usize = 16 * 1024;
const TAG: usize = 16;
const LAST: u32 = 1 << 31;
pub(super) const TO_ANSWERER: &str = "elastos.sealed-stream/v1 caller";
pub(super) const TO_CALLER: &str = "elastos.sealed-stream/v1 answerer";

/// The other Home answered in readable words: it does not open sealed calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotSealing;

impl std::fmt::Display for NotSealing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the other Home does not open sealed calls")
    }
}

impl std::error::Error for NotSealing {}

/// Whether a read ended because the other Home does not seal.
pub fn is_not_sealing(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<NotSealing>())
}

fn unusable(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// Whoever has the key of this Home could not be asked. That says nothing about
/// the other Home, so it counts as a stream that broke.
fn no_keys(error: anyhow::Error) -> io::Error {
    let why = format!("this Home got no key to seal with: {error:#}");
    io::Error::new(io::ErrorKind::BrokenPipe, why)
}

fn cut_off() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "the sealed stream was cut off before its end",
    )
}

/// The place of a frame in its stream, and whether it is the last. A frame in
/// another place, or an end that was never written, does not open.
fn nonce(place: u64, last: bool) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[3] = u8::from(last);
    nonce[4..].copy_from_slice(&place.to_be_bytes());
    nonce
}

/// Starts a sealed stream to `other`, over the two halves of a stream that the
/// connection opened. Nothing is sent before the first write.
pub fn call<W, R>(
    writer: W,
    reader: R,
    own: impl Into<DidSigner>,
    other: &VerifyingKey,
) -> io::Result<(SealedWriter<W>, SealedReader<R>)> {
    const REFUSED: &str = "the other Home has no key that can be used";
    let refused = |_: NotForThisKey| unusable(REFUSED);
    let own = own.into();
    let once = fresh_secret()?;
    let once_public = PublicKey::from(&once).to_bytes();
    let shared = agree(&once, &public_half(other)).map_err(refused)?;
    let what = Sealing::Call {
        other: other.as_bytes(),
        once: &once_public,
        shared: &shared,
    };
    let [seal] = ask(&own, what).map_err(no_keys)?.map_err(refused)?;
    let mut hello = HELLO.to_vec();
    hello.extend_from_slice(hex::encode(once_public).as_bytes());
    hello.extend_from_slice(HELLO_END);
    let waiting = Waiting {
        own,
        answerer: other.to_bytes(),
        once_public,
        shared,
        once,
    };
    Ok((
        SealedWriter::new(writer, seal, hello),
        SealedReader::new(reader, Stage::Answer(Box::new(waiting))),
    ))
}

/// The rest of a readable stream: what was read of it to find out, first.
pub type Again<R> = tokio::io::Chain<io::Cursor<Vec<u8>>, R>;

/// What arrived on a stream that another Home opened.
pub enum Arrived<W, R> {
    Sealed(Box<SealedWriter<W>>, Box<SealedReader<R>>),
    /// The caller did not seal.
    Readable(W, Again<R>),
}

/// Looks at how a stream starts, and opens it when it is sealed. `caller` is
/// the key the connection says the other Home has. A sealed stream from anyone
/// else does not open, so a connection cannot give a call another sender.
pub async fn answer<W, R>(
    writer: W,
    mut reader: R,
    own: impl Into<DidSigner>,
    caller: &VerifyingKey,
) -> io::Result<Arrived<W, R>>
where
    R: AsyncRead + Unpin,
{
    let mut start = Vec::with_capacity(HELLO.len());
    while start.len() < HELLO.len() {
        let mut byte = [0u8; 1];
        let ended = reader.read(&mut byte).await? == 0;
        if !ended {
            start.push(byte[0]);
        }
        if ended || !HELLO.starts_with(&start) {
            return Ok(Arrived::Readable(
                writer,
                io::Cursor::new(start).chain(reader),
            ));
        }
    }
    let mut rest = [0u8; 64 + HELLO_END.len()];
    reader.read_exact(&mut rest).await?;
    let mut theirs = [0u8; 32];
    let whole = rest[64..] == *HELLO_END && hex::decode_to_slice(&rest[..64], &mut theirs).is_ok();
    if !whole {
        return Err(unusable("a sealed stream starts in another form"));
    }
    let refused = |_: NotForThisKey| unusable("the caller has no key that can be used");
    let once = fresh_secret()?;
    let once_public = PublicKey::from(&once).to_bytes();
    let both = agree(&once, &PublicKey::from(theirs)).map_err(refused)?;
    let what = Sealing::Called {
        other: caller.as_bytes(),
        once: &theirs,
        answer: &once_public,
        both: &both,
    };
    let keys = ask(&own.into(), what);
    let [open, seal] = keys.map_err(no_keys)?.map_err(refused)?;
    let mut hello = vec![ANSWER];
    hello.extend_from_slice(&once_public);
    Ok(Arrived::Sealed(
        Box::new(SealedWriter::new(writer, seal, hello)),
        Box::new(SealedReader::new(reader, Stage::Frames(Box::new(open)))),
    ))
}

/// Seals what is written, frame by frame.
///
/// A write is taken only when its whole frame is with the connection, so
/// nothing waits here for a flush that never comes.
pub struct SealedWriter<W> {
    inner: W,
    seal: Aes256Gcm,
    place: u64,
    /// Sealed bytes on their way, and how many of them are gone.
    out: Vec<u8>,
    gone: usize,
    /// What the frame in `out` holds of a write that was not answered yet.
    taken: Vec<u8>,
    ended: bool,
}

impl<W> SealedWriter<W> {
    fn new(inner: W, seal: Aes256Gcm, hello: Vec<u8>) -> Self {
        Self {
            inner,
            seal,
            place: 0,
            out: hello,
            gone: 0,
            taken: Vec::new(),
            ended: false,
        }
    }

    /// The connection's own stream.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    fn frame(&mut self, bytes: &[u8], last: bool) -> io::Result<()> {
        let length = (bytes.len() + TAG) as u32;
        let head = if last { length | LAST } else { length };
        self.out.extend_from_slice(&head.to_be_bytes());
        let start = self.out.len();
        self.out.extend_from_slice(bytes);
        let nonce = nonce(self.place, last);
        self.place += 1;
        let tag = self
            .seal
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), &[], &mut self.out[start..])
            .map_err(|_| io::Error::other("a frame could not be sealed"))?;
        self.out.extend_from_slice(&tag);
        Ok(())
    }
}

impl<W: AsyncWrite + Unpin> SealedWriter<W> {
    fn poll_out(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.gone < self.out.len() {
            let left = &self.out[self.gone..];
            let gone = ready!(Pin::new(&mut self.inner).poll_write(cx, left))?;
            if gone == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.gone += gone;
        }
        self.out.clear();
        self.gone = 0;
        Poll::Ready(Ok(()))
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for SealedWriter<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if this.taken.is_empty() {
            // Only the first line can be waiting here. It leaves with the
            // first frame, so the other Home never waits for a request that
            // has not been made.
            if bytes.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let part = &bytes[..bytes.len().min(FRAME)];
            this.frame(part, false)?;
            this.taken.extend_from_slice(part);
        } else if !bytes.starts_with(&this.taken) {
            // The write that made this frame was given up half way, and its
            // bytes are sealed already. Others in their place would be lost.
            return Poll::Ready(Err(io::Error::other(
                "a write to a sealed stream was given up half way",
            )));
        }
        ready!(this.poll_out(cx))?;
        let taken = this.taken.len();
        this.taken.clear();
        Poll::Ready(Ok(taken))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_out(cx))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.ended {
            self.frame(&[], true)?;
            self.ended = true;
        }
        ready!(self.poll_out(cx))?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// What the caller keeps until the answer's first bytes are here.
struct Waiting {
    own: DidSigner,
    answerer: [u8; 32],
    once_public: [u8; 32],
    shared: zeroize::Zeroizing<[u8; 32]>,
    once: StaticSecret,
}

enum Stage {
    Answer(Box<Waiting>),
    Frames(Box<Aes256Gcm>),
}

/// Opens what the other Home sealed, frame by frame.
pub struct SealedReader<R> {
    inner: R,
    stage: Stage,
    place: u64,
    /// Bytes of the part that is being read, and how many of them are here.
    part: Vec<u8>,
    here: usize,
    /// The head of the frame that is being read.
    head: Option<u32>,
    open: Vec<u8>,
    given: usize,
    /// The last frame is open, and the connection has ended the stream too.
    ended: bool,
    closed: bool,
}

impl<R> SealedReader<R> {
    fn new(inner: R, stage: Stage) -> Self {
        let first = if matches!(stage, Stage::Answer(_)) {
            1
        } else {
            4
        };
        Self {
            inner,
            stage,
            place: 0,
            part: vec![0; first],
            here: 0,
            head: None,
            open: Vec::new(),
            given: 0,
            ended: false,
            closed: false,
        }
    }

    /// The connection's own stream.
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    fn next_part(&mut self, bytes: usize) {
        self.part.clear();
        self.part.resize(bytes, 0);
        self.here = 0;
    }

    /// Takes in a part that is complete.
    fn take_in(&mut self) -> io::Result<()> {
        match &self.stage {
            Stage::Answer(_) if self.part.len() == 1 => {
                return match self.part[0] {
                    ANSWER => {
                        self.next_part(32);
                        Ok(())
                    }
                    b'{' => Err(io::Error::new(io::ErrorKind::Unsupported, NotSealing)),
                    _ => Err(unusable("a sealed answer starts in another form")),
                };
            }
            Stage::Answer(waiting) => {
                let theirs: [u8; 32] = self.part[..].try_into().expect("a part of 32 bytes");
                let refused = |_: NotForThisKey| unusable("the answer has no key that can be used");
                let both = agree(&waiting.once, &PublicKey::from(theirs)).map_err(refused)?;
                let what = Sealing::Answered {
                    other: &waiting.answerer,
                    once: &waiting.once_public,
                    shared: &waiting.shared,
                    answer: &theirs,
                    both: &both,
                };
                let keys = ask(&waiting.own, what);
                let [open] = keys.map_err(no_keys)?.map_err(refused)?;
                self.stage = Stage::Frames(Box::new(open));
                self.next_part(4);
                return Ok(());
            }
            Stage::Frames(_) => {}
        }
        let Some(head) = self.head.take() else {
            let head = u32::from_be_bytes(self.part[..].try_into().expect("a part of 4 bytes"));
            let length = (head & !LAST) as usize;
            if !(TAG..=FRAME + TAG).contains(&length) {
                return Err(unusable("a sealed frame has no usable length"));
            }
            self.head = Some(head);
            self.next_part(length);
            return Ok(());
        };
        let last = head & LAST != 0;
        let nonce = nonce(self.place, last);
        let Stage::Frames(open) = &self.stage else {
            unreachable!("frames come after the answer's key");
        };
        let bytes = self.part.len() - TAG;
        let (sealed, tag) = self.part.split_at_mut(bytes);
        open.decrypt_in_place_detached(
            Nonce::from_slice(&nonce),
            &[],
            sealed,
            Tag::from_slice(tag),
        )
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, NotForThisKey))?;
        self.place += 1;
        self.ended = last;
        self.open.clear();
        self.open.extend_from_slice(&self.part[..bytes]);
        self.given = 0;
        self.next_part(4);
        Ok(())
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for SealedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            if this.given < this.open.len() {
                let left = &this.open[this.given..];
                let some = left.len().min(out.remaining());
                out.put_slice(&left[..some]);
                this.given += some;
                return Poll::Ready(Ok(()));
            }
            if this.ended {
                if !this.closed {
                    let mut byte = [0u8; 1];
                    let mut free = ReadBuf::new(&mut byte);
                    ready!(Pin::new(&mut this.inner).poll_read(cx, &mut free))?;
                    if !free.filled().is_empty() {
                        return Poll::Ready(Err(unusable("a sealed stream goes on after its end")));
                    }
                    this.closed = true;
                }
                return Poll::Ready(Ok(()));
            }
            while this.here < this.part.len() {
                let mut free = ReadBuf::new(&mut this.part[this.here..]);
                ready!(Pin::new(&mut this.inner).poll_read(cx, &mut free))?;
                let more = free.filled().len();
                if more == 0 {
                    return Poll::Ready(Err(cut_off()));
                }
                this.here += more;
            }
            this.take_in()?;
        }
    }
}
