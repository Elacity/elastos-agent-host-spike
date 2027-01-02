//! SHA-2, and Ed25519 signatures checked with it. The loader uses them to know a
//! part by its content and its maker by their signature, and a paid app to know
//! the answer of its Home.
//!
//! An app has no package from elsewhere for this: a new project builds without a
//! download. Nothing here is secret, so the code is short rather than equal in
//! time. The numbers follow FIPS 180-4 and RFC 8032; a field number keeps 16
//! digits of 16 bits, as the public domain TweetNaCl does. The loader of an app
//! in C works the same way. Home's own check is another program, and the tests of
//! ElastOS hold the three to the same answers.

/// The constants of SHA-512. Those of SHA-256 are the first halves of the first 64.
const K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];
/// The first state of SHA-512, and in its first halves the one of SHA-256.
const FIRST: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

/// The two sums differ in the size of a word, the count of rounds and the turns.
macro_rules! sha2 {
    ($name:ident, $word:ident, $size:ident, $rounds:literal, $block:literal, $out:literal,
     [$a1:literal $a2:literal $a3:literal] [$e1:literal $e2:literal $e3:literal]
     [$x1:literal $x2:literal $x3:literal] [$y1:literal $y2:literal $y3:literal]) => {
        /// The sum over all pieces, one after the other.
        pub fn $name(pieces: &[&[u8]]) -> [u8; $out] {
            const WORD: usize = $word::BITS as usize / 8;
            const fn first(whole: u64) -> $word {
                (whole >> (64 - $word::BITS)) as $word
            }
            fn mix(state: &mut [$word; 8], block: &[u8; $block]) {
                let mut w: [$word; $rounds] = [0; $rounds];
                for (word, bytes) in w.iter_mut().zip(block.chunks_exact(WORD)) {
                    *word = bytes
                        .iter()
                        .fold(0, |word, byte| word << 8 | $word::from(*byte));
                }
                for i in 16..$rounds {
                    let (x, y) = (w[i - 15], w[i - 2]);
                    let x = x.rotate_right($x1) ^ x.rotate_right($x2) ^ x >> $x3;
                    let y = y.rotate_right($y1) ^ y.rotate_right($y2) ^ y >> $y3;
                    w[i] = w[i - 16]
                        .wrapping_add(x)
                        .wrapping_add(w[i - 7])
                        .wrapping_add(y);
                }
                let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
                for (word, k) in w.iter().zip(&K) {
                    let turned = e.rotate_right($e1) ^ e.rotate_right($e2) ^ e.rotate_right($e3);
                    let one = h
                        .wrapping_add(turned)
                        .wrapping_add((e & f) ^ (!e & g))
                        .wrapping_add(first(*k))
                        .wrapping_add(*word);
                    let turned = a.rotate_right($a1) ^ a.rotate_right($a2) ^ a.rotate_right($a3);
                    let two = turned.wrapping_add((a & b) ^ (a & c) ^ (b & c));
                    (h, g, f, e) = (g, f, e, d.wrapping_add(one));
                    (d, c, b, a) = (c, b, a, one.wrapping_add(two));
                }
                for (word, more) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
                    *word = word.wrapping_add(more);
                }
            }

            let mut state = FIRST.map(first);
            let (mut held, mut size) = ([0; $block], 0usize);
            for mut piece in pieces.iter().copied() {
                while !piece.is_empty() {
                    let at = size % $block;
                    // Whole blocks are read where they lie.
                    if let (0, Some((block, rest))) = (at, piece.split_first_chunk()) {
                        mix(&mut state, block);
                        (piece, size) = (rest, size + $block);
                        continue;
                    }
                    let (some, rest) = piece.split_at(piece.len().min($block - at));
                    held[at..at + some.len()].copy_from_slice(some);
                    (piece, size) = (rest, size + some.len());
                    if size % $block == 0 {
                        mix(&mut state, &held);
                    }
                }
            }
            let at = size % $block;
            held[at] = 0x80;
            held[at + 1..].fill(0);
            let bits = (size as $size * 8).to_be_bytes();
            if at + 1 + bits.len() > $block {
                mix(&mut state, &held);
                held.fill(0);
            }
            held[$block - bits.len()..].copy_from_slice(&bits);
            mix(&mut state, &held);
            let mut out = [0; $out];
            for (bytes, word) in out.chunks_exact_mut(WORD).zip(state) {
                bytes.copy_from_slice(&word.to_be_bytes());
            }
            out
        }
    };
}
sha2!(sha256, u32, u64, 64, 64, 32, [2 13 22] [6 11 25] [7 18 3] [17 19 10]);
sha2!(sha512, u64, u128, 80, 128, 64, [28 34 39] [14 18 41] [1 8 7] [19 61 6]);

/// A number below 2^255 - 19, in digits of 16 bits.
type Field = [i64; 16];

const ZERO: Field = [0; 16];
const ONE: Field = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const D: Field = [
    0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070, 0xe898, 0x7779, 0x4079, 0x8cc7,
    0xfe73, 0x2b6f, 0x6cee, 0x5203,
];
const D2: Field = [
    0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0, 0xd130, 0xeef3, 0x80f2, 0x198e,
    0xfce7, 0x56df, 0xd9dc, 0x2406,
];
const ROOT: Field = [
    0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43, 0xd7a7, 0x3dfb, 0x0099, 0x2b4d,
    0xdf0b, 0x4fc1, 0x2480, 0x2b83,
];

fn carry(a: &mut Field) {
    let mut over = 0;
    for digit in a.iter_mut() {
        *digit += over;
        over = *digit >> 16;
        *digit -= over << 16;
    }
    a[0] += 38 * over;
}

fn add(a: &Field, b: &Field) -> Field {
    std::array::from_fn(|i| a[i] + b[i])
}

fn take(a: &Field, b: &Field) -> Field {
    std::array::from_fn(|i| a[i] - b[i])
}

fn mul(a: &Field, b: &Field) -> Field {
    let mut wide = [0i64; 32];
    for (i, a) in a.iter().enumerate() {
        for (sum, b) in wide[i..].iter_mut().zip(b) {
            *sum += a * b;
        }
    }
    let mut out = std::array::from_fn(|i| wide[i] + 38 * wide[i + 16]);
    for _ in 0..3 {
        carry(&mut out);
    }
    out
}

/// `a` to the power 2^`bits` - `less`, for the two powers that a check needs.
/// Above its low 8 bits such a number has only ones.
fn power(a: &Field, bits: u32, less: u32) -> Field {
    let mut out = ONE;
    for i in (0..bits).rev() {
        out = mul(&out, &out);
        if i >= 8 || (256 - less) >> i & 1 == 1 {
            out = mul(&out, a);
        }
    }
    out
}

/// The one way to write the number in 32 bytes.
fn pack(a: &Field) -> [u8; 32] {
    let mut whole = *a;
    for _ in 0..3 {
        carry(&mut whole);
    }
    for _ in 0..2 {
        let (mut less, mut borrow) = (ZERO, 0);
        for (i, digit) in less.iter_mut().enumerate() {
            let prime = [0xffff, 0xffed, 0x7fff][usize::from(i == 0) + 2 * usize::from(i == 15)];
            *digit = whole[i] - prime - borrow;
            borrow = i64::from(*digit < 0);
            *digit += borrow << 16;
        }
        if borrow == 0 {
            whole = less;
        }
    }
    let mut out = [0; 32];
    for (bytes, digit) in out.chunks_exact_mut(2).zip(whole) {
        bytes.copy_from_slice(&(digit as u16).to_le_bytes());
    }
    out
}

fn same(a: &Field, b: &Field) -> bool {
    pack(a) == pack(b)
}

fn is_odd(a: &Field) -> bool {
    pack(a)[0] & 1 == 1
}

/// A point of the curve as x/z, y/z and xy/z.
#[derive(Clone, Copy)]
struct Point {
    x: Field,
    y: Field,
    z: Field,
    t: Field,
}

const NOWHERE: Point = Point {
    x: ZERO,
    y: ONE,
    z: ONE,
    t: ZERO,
};
const BASE: Point = Point {
    x: [
        0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c, 0xdc5c, 0xfdd6, 0xe231,
        0xc0a4, 0x53fe, 0xcd6e, 0x36d3, 0x2169,
    ],
    y: [
        0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
        0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
    ],
    z: ONE,
    t: [
        0xdda3, 0xa5b7, 0x8ab3, 0x6dde, 0x52f5, 0x7751, 0x9f80, 0x20f0, 0xe37d, 0x64ab, 0x4e8e,
        0x66ea, 0x7665, 0xd78b, 0x5f0f, 0x6787,
    ],
};

impl Point {
    fn plus(&self, other: &Self) -> Self {
        let a = mul(&take(&self.y, &self.x), &take(&other.y, &other.x));
        let b = mul(&add(&self.x, &self.y), &add(&other.x, &other.y));
        let c = mul(&mul(&self.t, &other.t), &D2);
        let d = mul(&self.z, &other.z);
        let d = add(&d, &d);
        let (e, f, g, h) = (take(&b, &a), take(&d, &c), add(&d, &c), add(&b, &a));
        Self {
            x: mul(&e, &f),
            y: mul(&h, &g),
            z: mul(&g, &f),
            t: mul(&e, &h),
        }
    }

    fn is_nowhere(&self) -> bool {
        same(&self.x, &ZERO) && same(&self.y, &self.z)
    }

    /// Eight times such a point is nowhere: it stands for no one key.
    fn is_small(&self) -> bool {
        let mut point = *self;
        for _ in 0..3 {
            point = point.plus(&point);
        }
        point.is_nowhere()
    }

    fn minus(&self) -> Self {
        let mut out = *self;
        (out.x, out.t) = (take(&ZERO, &self.x), take(&ZERO, &self.t));
        carry(&mut out.x);
        carry(&mut out.t);
        out
    }

    /// The point in its one spelling.
    fn of(bytes: &[u8; 32]) -> Option<Self> {
        let mut y: Field = std::array::from_fn(|i| {
            i64::from(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
        });
        y[15] &= 0x7fff;
        let square = mul(&y, &y);
        let (over, under) = (take(&square, &ONE), add(&mul(&square, &D), &ONE));
        // x = over under^3 (over under^7)^((p - 5) / 8)
        let third = mul(&mul(&under, &under), &under);
        let seventh = mul(&mul(&third, &third), &under);
        let mut x = power(&mul(&seventh, &over), 252, 3);
        x = mul(&mul(&x, &over), &third);
        let fits = |x: &Field| same(&mul(&mul(x, x), &under), &over);
        if !fits(&x) {
            x = mul(&x, &ROOT);
        }
        let minus = bytes[31] >> 7 == 1;
        if !fits(&x) || (minus && same(&x, &ZERO)) {
            return None;
        }
        if is_odd(&x) != minus {
            x = take(&ZERO, &x);
        }
        let (z, t) = (ONE, mul(&x, &y));
        let point = Self { x, y, z, t };
        (written(&point.x, &point.y) == *bytes).then_some(point)
    }
}

/// A point in 32 bytes: y, and whether x is odd.
fn written(x: &Field, y: &Field) -> [u8; 32] {
    let mut out = pack(y);
    out[31] |= u8::from(is_odd(x)) << 7;
    out
}

/// How many points the main group of the curve has, least digit first.
const ORDER: [u32; 8] = [
    0x5cf5d3ed, 0x5812631a, 0xa2f79cd6, 0x14def9de, 0, 0, 0, 0x10000000,
];

/// `a` - ORDER when `a` is not below it.
fn less_the_order(a: &[u32; 8]) -> Option<[u32; 8]> {
    let (mut out, mut borrow) = ([0; 8], false);
    for i in 0..8 {
        let (less, one) = a[i].overflowing_sub(ORDER[i]);
        let (less, two) = less.overflowing_sub(u32::from(borrow));
        (out[i], borrow) = (less, one || two);
    }
    (!borrow).then_some(out)
}

fn bit(number: &[u32; 8], at: usize) -> bool {
    number[at / 32] >> (at % 32) & 1 == 1
}

/// A maker's public key, as Home takes one: a point of the main group.
#[derive(Clone, Copy)]
pub struct Key {
    bytes: [u8; 32],
    point: Point,
}

impl Key {
    pub fn of(bytes: &[u8; 32]) -> Option<Self> {
        let point = Point::of(bytes).filter(|point| !point.is_small())?;
        // Taken as often as the group has members, a member is nowhere.
        let mut sum = NOWHERE;
        for at in (0..256).rev() {
            sum = sum.plus(&sum);
            if bit(&ORDER, at) {
                sum = sum.plus(&point);
            }
        }
        let bytes = *bytes;
        sum.is_nowhere().then_some(Self { bytes, point })
    }

    /// The key in a public name, `did:key:z6Mk...`: 34 bytes in base 58.
    pub fn named(name: &str) -> Option<Self> {
        const DIGITS: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        let number = name.strip_prefix("did:key:z")?;
        if name.len() != 56 || !number.starts_with("6Mk") {
            return None;
        }
        let mut out = [0u8; 34];
        for sign in number.bytes() {
            let mut over = DIGITS.iter().position(|digit| *digit == sign)? as u32;
            for byte in out.iter_mut().rev() {
                over += u32::from(*byte) * 58;
                *byte = over as u8;
                over >>= 8;
            }
            if over != 0 {
                return None;
            }
        }
        match out.split_first_chunk() {
            Some(([0xed, 0x01], key)) => Self::of(key.first_chunk()?),
            _ => None,
        }
    }

    /// Whether the owner of this key signed `said`.
    pub fn signed(&self, signature: &[u8; 64], said: &[u8]) -> bool {
        let (first, second) = signature.split_at(32);
        let s = std::array::from_fn(|i| {
            let bytes = [0, 1, 2, 3].map(|more| second[4 * i + more]);
            u32::from_le_bytes(bytes)
        });
        // A number has one spelling: the one below the order.
        if less_the_order(&s).is_some() {
            return false;
        }
        let question = sha512(&[first, &self.bytes, said]);
        let mut k = [0u32; 8];
        for at in (0..512).rev() {
            let mut low = u32::from(question[at / 8] >> (at % 8) & 1);
            for digit in &mut k {
                (*digit, low) = (*digit << 1 | low, *digit >> 31);
            }
            k = less_the_order(&k).unwrap_or(k);
        }
        // s times the base less k times the key, both at once. It has to be the
        // point in the signature's first half.
        let owner = self.point.minus();
        let both = BASE.plus(&owner);
        let mut sum = NOWHERE;
        for at in (0..256).rev() {
            sum = sum.plus(&sum);
            match (bit(&s, at), bit(&k, at)) {
                (true, true) => sum = sum.plus(&both),
                (true, false) => sum = sum.plus(&BASE),
                (false, true) => sum = sum.plus(&owner),
                (false, false) => {}
            }
        }
        if sum.is_small() {
            return false;
        }
        let one = power(&sum.z, 255, 21);
        written(&mul(&sum.x, &one), &mul(&sum.y, &one)) == first
    }
}
