/* SHA-256, and Ed25519 signatures checked with it. The loader uses them to know a
 * module by its content. Nothing here is secret, so the code is short rather
 * than equal in time. The numbers follow FIPS 180-4 and RFC 8032; the field
 * keeps 16 digits of 16 bits, as the public domain TweetNaCl does. */
#include "check.h"

#include <string.h>

static uint32_t turn32(uint32_t x, int by) { return x >> by | x << (32 - by); }

static const uint32_t K256[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
};

static void block256(uint32_t state[8], const uint8_t *in)
{
    uint32_t w[64], s[8];
    for (int i = 0; i < 16; i++)
        w[i] = (uint32_t)in[4 * i] << 24 | (uint32_t)in[4 * i + 1] << 16
             | (uint32_t)in[4 * i + 2] << 8 | in[4 * i + 3];
    for (int i = 16; i < 64; i++) {
        uint32_t a = w[i - 15], b = w[i - 2];
        w[i] = w[i - 16] + (turn32(a, 7) ^ turn32(a, 18) ^ a >> 3) + w[i - 7]
             + (turn32(b, 17) ^ turn32(b, 19) ^ b >> 10);
    }
    memcpy(s, state, sizeof s);
    for (int i = 0; i < 64; i++) {
        uint32_t e = s[4], a = s[0];
        uint32_t one = s[7] + (turn32(e, 6) ^ turn32(e, 11) ^ turn32(e, 25))
                     + ((e & s[5]) ^ (~e & s[6])) + K256[i] + w[i];
        uint32_t two = (turn32(a, 2) ^ turn32(a, 13) ^ turn32(a, 22))
                     + ((a & s[1]) ^ (a & s[2]) ^ (s[1] & s[2]));
        memmove(s + 1, s, 7 * sizeof *s);
        s[4] += one;
        s[0] = one + two;
    }
    for (int i = 0; i < 8; i++)
        state[i] += s[i];
}

void elastos_sha256_start(struct sha256 *it)
{
    static const uint32_t first[8] = {
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    };
    memcpy(it->state, first, sizeof first);
    it->size = 0;
}

void elastos_sha256_add(struct sha256 *it, const void *bytes, size_t size)
{
    const uint8_t *in = bytes;
    while (size) {
        size_t held = it->size % 64;
        if (!held && size >= 64) {
            block256(it->state, in);
            it->size += 64, in += 64, size -= 64;
            continue;
        }
        size_t take = size < 64 - held ? size : 64 - held;
        memcpy(it->held + held, in, take);
        it->size += take, in += take, size -= take;
        if (it->size % 64 == 0)
            block256(it->state, it->held);
    }
}

void elastos_sha256_end(struct sha256 *it, uint8_t out[32])
{
    static const uint8_t pad[64] = {0x80};
    uint8_t bits[8];
    uint64_t size = it->size * 8;
    for (int i = 0; i < 8; i++)
        bits[i] = (uint8_t)(size >> (56 - 8 * i));
    elastos_sha256_add(it, pad, 1 + (119 - it->size % 64) % 64);
    elastos_sha256_add(it, bits, 8);
    for (int i = 0; i < 32; i++)
        out[i] = (uint8_t)(it->state[i / 4] >> (24 - 8 * (i % 4)));
}

static uint64_t turn64(uint64_t x, int by) { return x >> by | x << (64 - by); }

static const uint64_t K512[80] = {
    0x428a2f98d728ae22u, 0x7137449123ef65cdu, 0xb5c0fbcfec4d3b2fu, 0xe9b5dba58189dbbcu,
    0x3956c25bf348b538u, 0x59f111f1b605d019u, 0x923f82a4af194f9bu, 0xab1c5ed5da6d8118u,
    0xd807aa98a3030242u, 0x12835b0145706fbeu, 0x243185be4ee4b28cu, 0x550c7dc3d5ffb4e2u,
    0x72be5d74f27b896fu, 0x80deb1fe3b1696b1u, 0x9bdc06a725c71235u, 0xc19bf174cf692694u,
    0xe49b69c19ef14ad2u, 0xefbe4786384f25e3u, 0x0fc19dc68b8cd5b5u, 0x240ca1cc77ac9c65u,
    0x2de92c6f592b0275u, 0x4a7484aa6ea6e483u, 0x5cb0a9dcbd41fbd4u, 0x76f988da831153b5u,
    0x983e5152ee66dfabu, 0xa831c66d2db43210u, 0xb00327c898fb213fu, 0xbf597fc7beef0ee4u,
    0xc6e00bf33da88fc2u, 0xd5a79147930aa725u, 0x06ca6351e003826fu, 0x142929670a0e6e70u,
    0x27b70a8546d22ffcu, 0x2e1b21385c26c926u, 0x4d2c6dfc5ac42aedu, 0x53380d139d95b3dfu,
    0x650a73548baf63deu, 0x766a0abb3c77b2a8u, 0x81c2c92e47edaee6u, 0x92722c851482353bu,
    0xa2bfe8a14cf10364u, 0xa81a664bbc423001u, 0xc24b8b70d0f89791u, 0xc76c51a30654be30u,
    0xd192e819d6ef5218u, 0xd69906245565a910u, 0xf40e35855771202au, 0x106aa07032bbd1b8u,
    0x19a4c116b8d2d0c8u, 0x1e376c085141ab53u, 0x2748774cdf8eeb99u, 0x34b0bcb5e19b48a8u,
    0x391c0cb3c5c95a63u, 0x4ed8aa4ae3418acbu, 0x5b9cca4f7763e373u, 0x682e6ff3d6b2b8a3u,
    0x748f82ee5defb2fcu, 0x78a5636f43172f60u, 0x84c87814a1f0ab72u, 0x8cc702081a6439ecu,
    0x90befffa23631e28u, 0xa4506cebde82bde9u, 0xbef9a3f7b2c67915u, 0xc67178f2e372532bu,
    0xca273eceea26619cu, 0xd186b8c721c0c207u, 0xeada7dd6cde0eb1eu, 0xf57d4f7fee6ed178u,
    0x06f067aa72176fbau, 0x0a637dc5a2c898a6u, 0x113f9804bef90daeu, 0x1b710b35131c471bu,
    0x28db77f523047d84u, 0x32caab7b40c72493u, 0x3c9ebe0a15c9bebcu, 0x431d67c49c100d4cu,
    0x4cc5d4becb3e42b6u, 0x597f299cfc657e2au, 0x5fcb6fab3ad6faecu, 0x6c44198c4a475817u,
};

/* SHA-512 of the two halves of a signature's question: at most 111 bytes. */
static void sha512_short(const uint8_t *in, size_t size, uint8_t out[64])
{
    uint8_t held[128] = {0};
    uint64_t w[80], s[8], state[8] = {
        0x6a09e667f3bcc908u, 0xbb67ae8584caa73bu, 0x3c6ef372fe94f82bu, 0xa54ff53a5f1d36f1u,
        0x510e527fade682d1u, 0x9b05688c2b3e6c1fu, 0x1f83d9abfb41bd6bu, 0x5be0cd19137e2179u,
    };
    memcpy(held, in, size);
    held[size] = 0x80;
    held[126] = (uint8_t)(size * 8 >> 8), held[127] = (uint8_t)(size * 8);
    for (int i = 0; i < 16; i++) {
        w[i] = 0;
        for (int j = 0; j < 8; j++)
            w[i] = w[i] << 8 | held[8 * i + j];
    }
    for (int i = 16; i < 80; i++) {
        uint64_t a = w[i - 15], b = w[i - 2];
        w[i] = w[i - 16] + (turn64(a, 1) ^ turn64(a, 8) ^ a >> 7) + w[i - 7]
             + (turn64(b, 19) ^ turn64(b, 61) ^ b >> 6);
    }
    memcpy(s, state, sizeof s);
    for (int i = 0; i < 80; i++) {
        uint64_t e = s[4], a = s[0];
        uint64_t one = s[7] + (turn64(e, 14) ^ turn64(e, 18) ^ turn64(e, 41))
                     + ((e & s[5]) ^ (~e & s[6])) + K512[i] + w[i];
        uint64_t two = (turn64(a, 28) ^ turn64(a, 34) ^ turn64(a, 39))
                     + ((a & s[1]) ^ (a & s[2]) ^ (s[1] & s[2]));
        memmove(s + 1, s, 7 * sizeof *s);
        s[4] += one;
        s[0] = one + two;
    }
    for (int i = 0; i < 64; i++)
        out[i] = (uint8_t)((state[i / 8] + s[i / 8]) >> (56 - 8 * (i % 8)));
}

/* A number below 2^255 - 19, in digits of 16 bits. */
typedef int64_t field[16];

static const field ONE = {1};
static const field D = {
    0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070,
    0xe898, 0x7779, 0x4079, 0x8cc7, 0xfe73, 0x2b6f, 0x6cee, 0x5203,
};
static const field D2 = {
    0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0,
    0xd130, 0xeef3, 0x80f2, 0x198e, 0xfce7, 0x56df, 0xd9dc, 0x2406,
};
static const field ROOT = {
    0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43,
    0xd7a7, 0x3dfb, 0x0099, 0x2b4d, 0xdf0b, 0x4fc1, 0x2480, 0x2b83,
};

static void carry(field a)
{
    for (int i = 0; i < 16; i++) {
        int64_t over = a[i] >> 16;
        a[i] -= over * 65536;
        if (i < 15)
            a[i + 1] += over;
        else
            a[0] += 38 * over;
    }
}

static void add(field out, const field a, const field b)
{
    for (int i = 0; i < 16; i++)
        out[i] = a[i] + b[i];
}

static void take(field out, const field a, const field b)
{
    for (int i = 0; i < 16; i++)
        out[i] = a[i] - b[i];
}

static void mul(field out, const field a, const field b)
{
    int64_t t[31] = {0};
    for (int i = 0; i < 16; i++)
        for (int j = 0; j < 16; j++)
            t[i + j] += a[i] * b[j];
    for (int i = 0; i < 15; i++)
        t[i] += 38 * t[i + 16];
    memcpy(out, t, sizeof(field));
    carry(out);
    carry(out);
    carry(out);
}

/* a to the power 2^bits - `less`, for the two powers that a check needs. */
static void power(field out, const field a, int bits, int less)
{
    field r;
    memcpy(r, ONE, sizeof r);
    /* 2^bits - less has only ones above the low 8 bits. */
    int low = 256 - less;
    for (int i = bits - 1; i >= 0; i--) {
        mul(r, r, r);
        if (i >= 8 || low >> i & 1)
            mul(r, r, a);
    }
    memcpy(out, r, sizeof r);
}

/* The one way to write the number in 32 bytes. */
static void pack(uint8_t out[32], const field a)
{
    field t;
    memcpy(t, a, sizeof t);
    for (int i = 0; i < 3; i++)
        carry(t);
    for (int round = 0; round < 2; round++) {
        field less;
        int64_t borrow = 0;
        for (int i = 0; i < 16; i++) {
            int64_t p = i == 0 ? 0xffed : i == 15 ? 0x7fff : 0xffff;
            less[i] = t[i] - p - borrow;
            borrow = less[i] < 0;
            less[i] += borrow * 65536;
        }
        if (!borrow)
            memcpy(t, less, sizeof t);
    }
    for (int i = 0; i < 16; i++)
        out[2 * i] = (uint8_t)t[i], out[2 * i + 1] = (uint8_t)(t[i] >> 8);
}

static bool same(const field a, const field b)
{
    uint8_t x[32], y[32];
    pack(x, a);
    pack(y, b);
    return !memcmp(x, y, 32);
}

static bool odd(const field a)
{
    uint8_t x[32];
    pack(x, a);
    return x[0] & 1;
}

/* A point of the curve as x/z, y/z and xy/z. */
struct point { field x, y, z, t; };

static void point_add(struct point *p, const struct point *q)
{
    field a, b, c, d, e, f, g, h, k;
    take(a, p->y, p->x), take(k, q->y, q->x), mul(a, a, k);
    add(b, p->x, p->y), add(k, q->x, q->y), mul(b, b, k);
    mul(c, p->t, q->t), mul(c, c, D2);
    mul(d, p->z, q->z), add(d, d, d);
    take(e, b, a), take(f, d, c), add(g, d, c), add(h, b, a);
    mul(p->x, e, f), mul(p->y, h, g), mul(p->z, g, f), mul(p->t, e, h);
}

/* The zero point of the curve. */
static bool is_zero(const struct point *p)
{
    static const field zero = {0};
    return same(p->x, zero) && same(p->y, p->z);
}

/* Eight times such a point is the zero point: it stands for no one key. */
static bool small_order(const struct point *p)
{
    struct point q = *p;
    for (int i = 0; i < 3; i++) {
        struct point twice = q;
        point_add(&q, &twice);
    }
    return is_zero(&q);
}

static bool ed25519_point(const uint8_t in[32], struct point *out)
{
    field num, den, den3, x, check;
    uint8_t back[32];
    memcpy(out->z, ONE, sizeof(field));
    for (int i = 0; i < 16; i++)
        out->y[i] = in[2 * i] | (int64_t)in[2 * i + 1] << 8;
    out->y[15] &= 0x7fff;
    mul(num, out->y, out->y);
    mul(den, num, D);
    take(num, num, ONE), add(den, den, ONE);
    /* x = num den^3 (num den^7)^((p - 5) / 8) */
    mul(den3, den, den), mul(den3, den3, den);
    mul(x, den3, den3), mul(x, x, den), mul(x, x, num);
    power(x, x, 252, 3);
    mul(x, x, num), mul(x, x, den3);
    mul(check, x, x), mul(check, check, den);
    if (!same(check, num))
        mul(x, x, ROOT);
    mul(check, x, x), mul(check, check, den);
    if (!same(check, num))
        return false;
    static const field zero = {0};
    bool sign = in[31] >> 7;
    if (same(x, zero) && sign)
        return false;
    if (odd(x) != sign)
        take(x, zero, x);
    memcpy(out->x, x, sizeof(field));
    mul(out->t, out->x, out->y);
    pack(back, out->y);
    back[31] |= (uint8_t)(sign << 7);
    return !memcmp(back, in, 32); /* the point has one spelling */
}

static const uint32_t ORDER[8] = {
    0x5cf5d3ed, 0x5812631a, 0xa2f79cd6, 0x14def9de, 0, 0, 0, 0x10000000,
};

/* A key as Home takes it: a point of the curve that is in its main group. Such a
 * point, taken as often as the group has members, is the zero point. */
static bool key_point(const uint8_t key[32], struct point *out)
{
    struct point sum = {.y = {1}, .z = {1}};
    if (!ed25519_point(key, out) || small_order(out))
        return false;
    for (int i = 255; i >= 0; i--) {
        struct point twice = sum;
        point_add(&sum, &twice);
        if (ORDER[i / 32] >> (i % 32) & 1)
            point_add(&sum, out);
    }
    return is_zero(&sum);
}

bool elastos_ed25519_key(const uint8_t key[32])
{
    struct point p;
    return key_point(key, &p);
}

/* a - ORDER, when a is not below it. */
static bool order_less(uint32_t a[8])
{
    uint32_t out[8];
    uint64_t borrow = 0;
    for (int i = 0; i < 8; i++) {
        uint64_t d = (uint64_t)a[i] - ORDER[i] - borrow;
        out[i] = (uint32_t)d;
        borrow = d >> 63;
    }
    if (borrow)
        return false;
    memcpy(a, out, sizeof out);
    return true;
}

static void words(uint32_t out[8], const uint8_t in[32])
{
    for (int i = 0; i < 8; i++)
        out[i] = in[4 * i] | (uint32_t)in[4 * i + 1] << 8 | (uint32_t)in[4 * i + 2] << 16
               | (uint32_t)in[4 * i + 3] << 24;
}

/* Whether the owner of `key` signed these 32 bytes. */
bool elastos_ed25519_signed(const uint8_t signature[64], const uint8_t said[32], const uint8_t key[32])
{
    static const struct point base = {
        {
            0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c,
            0xdc5c, 0xfdd6, 0xe231, 0xc0a4, 0x53fe, 0xcd6e, 0x36d3, 0x2169,
        },
        {
            0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
            0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
        },
        {1},
        {
            0xdda3, 0xa5b7, 0x8ab3, 0x6dde, 0x52f5, 0x7751, 0x9f80, 0x20f0,
            0xe37d, 0x64ab, 0x4e8e, 0x66ea, 0x7665, 0xd78b, 0x5f0f, 0x6787,
        },
    };
    struct point owner, sum = {.y = {1}, .z = {1}};
    uint32_t s[8], k[8] = {0};
    uint8_t question[96], hash[64], got[32];
    field one;
    words(s, signature + 32);
    if (order_less(s) || !key_point(key, &owner))
        return false;
    memcpy(question, signature, 32);
    memcpy(question + 32, key, 32);
    memcpy(question + 64, said, 32);
    sha512_short(question, 96, hash);
    for (int i = 511; i >= 0; i--) { /* the hash, less the order as often as it goes */
        for (int j = 7; j > 0; j--)
            k[j] = k[j] << 1 | k[j - 1] >> 31;
        k[0] = k[0] << 1 | (hash[i / 8] >> (i % 8) & 1);
        order_less(k);
    }
    /* s base - k owner, both at once. It has to be the signature's first half. */
    static const field zero = {0};
    take(owner.x, zero, owner.x);
    take(owner.t, zero, owner.t);
    carry(owner.x), carry(owner.t);
    struct point pick[4] = {[1] = base, [2] = owner, [3] = base};
    point_add(&pick[3], &owner);
    for (int i = 255; i >= 0; i--) {
        struct point twice = sum;
        point_add(&sum, &twice);
        int which = (int)(s[i / 32] >> (i % 32) & 1) | (int)(k[i / 32] >> (i % 32) & 1) << 1;
        if (which)
            point_add(&sum, &pick[which]);
    }
    if (small_order(&sum))
        return false;
    power(one, sum.z, 255, 21);
    mul(sum.x, sum.x, one);
    mul(sum.y, sum.y, one);
    pack(got, sum.y);
    got[31] |= (uint8_t)(odd(sum.x) << 7);
    return !memcmp(got, signature, 32);
}
