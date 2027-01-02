/* The loader's own check. It reads the signed record inside the app's program
 * and compares every module that came along, by its name. The record has one
 * spelling, so whatever is not spelled that way is refused. */
#include "check.h"

#include <stdio.h>
#include <string.h>

enum { RECORD_MAX = 8192, MODULES_MAX = 32, NAME_MAX_BYTES = 128 };

static const char RECORD_NAME[] = "elastos.module.v1";

struct pin {
    struct bytes name;
    uint8_t content[32];
    bool found;
};

struct record {
    struct bytes maker;
    uint8_t key[32], program[32], signature[64];
    struct pin pins[MODULES_MAX];
    size_t count;
    size_t signed_size; /* the bytes before `,"signature":` */
};

static bool equal(struct bytes a, struct bytes b)
{
    return a.size == b.size && !memcmp(a.at, b.at, a.size);
}

/* A number as WebAssembly writes it: at most five bytes. */
static bool number(const uint8_t *at, size_t end, size_t *here, size_t *value)
{
    uint64_t sum = 0;
    for (int i = 0; i < 5 && *here < end; i++) {
        uint8_t byte = at[(*here)++];
        sum |= (uint64_t)(byte & 0x7f) << (7 * i);
        if (!(byte & 0x80)) {
            *value = (size_t)sum;
            return sum <= UINT32_MAX;
        }
    }
    return false;
}

/* The one section of `program` that holds the record: where the section begins
 * and ends, and the record in it. */
static const char *section(struct bytes program, size_t *from, size_t *to, struct bytes *record)
{
    size_t here = 8, name_size, size, found = 0;
    if (program.size < 8 || memcmp(program.at, "\0asm", 4))
        return "module is not wasm";
    while (here < program.size) {
        size_t begin = here++;
        if (!number(program.at, program.size, &here, &size) || size > program.size - here)
            return "module is not wasm";
        size_t end = here + size;
        if (program.at[begin] == 0) {
            if (!number(program.at, end, &here, &name_size) || name_size > end - here)
                return "module is not wasm";
            if (name_size == sizeof RECORD_NAME - 1
                && !memcmp(program.at + here, RECORD_NAME, name_size)) {
                *from = begin;
                *to = end;
                *record = (struct bytes){program.at + here + name_size, end - here - name_size};
                found++;
            }
        }
        here = end;
    }
    if (found > 1)
        return "duplicate elastos.module.v1 custom section";
    return found ? NULL : "missing module record section";
}

/* Go on when the record says exactly `text` here. */
static bool says(struct bytes *left, const char *text)
{
    size_t size = strlen(text);
    if (left->size < size || memcmp(left->at, text, size))
        return false;
    left->at += size;
    left->size -= size;
    return true;
}

/* A name of letters, digits, dots, dashes and underlines, up to its quote. */
static bool name(struct bytes *left, struct bytes *out)
{
    size_t size = 0;
    while (size < left->size && left->at[size] != '"') {
        uint8_t c = left->at[size++];
        bool letter = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9');
        if (!letter && c != '.' && c != '-' && c != '_')
            return false;
    }
    if (!size || size > NAME_MAX_BYTES || left->at[0] == '.' || left->at[size - 1] == '.')
        return false;
    *out = (struct bytes){left->at, size};
    left->at += size;
    left->size -= size;
    return true;
}

static bool hex(struct bytes *left, uint8_t *out, size_t size)
{
    if (left->size < 2 * size)
        return false;
    for (size_t i = 0; i < 2 * size; i++) {
        uint8_t c = left->at[i];
        int digit = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
        if (digit < 0)
            return false;
        out[i / 2] = (uint8_t)(i % 2 ? out[i / 2] | digit : digit << 4);
    }
    left->at += 2 * size;
    left->size -= 2 * size;
    return true;
}

/* The key in a maker's public name, `did:key:z6Mk...`: 34 bytes in base 58. */
static bool key_of(struct bytes maker, uint8_t key[32])
{
    static const char digits[] = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    uint8_t out[34] = {0};
    if (maker.size != 56 || memcmp(maker.at, "did:key:z6Mk", 12))
        return false;
    for (size_t i = 9; i < maker.size; i++) {
        const char *digit = maker.at[i] ? strchr(digits, maker.at[i]) : NULL;
        if (!digit)
            return false;
        uint32_t over = (uint32_t)(digit - digits);
        for (int j = 33; j >= 0; j--) {
            over += out[j] * 58u;
            out[j] = (uint8_t)over;
            over >>= 8;
        }
        if (over)
            return false;
    }
    memcpy(key, out + 2, 32);
    return out[0] == 0xed && out[1] == 0x01 && elastos_ed25519_key(key);
}

static const char *read_record(struct bytes all, struct record *out)
{
    struct bytes left = all, own;
    if (all.size > RECORD_MAX)
        return "oversize record";
    if (!says(&left, "{\"creator_did\":\"") || left.size < 56)
        return "record refused";
    out->maker = (struct bytes){left.at, 56};
    left.at += 56, left.size -= 56;
    if (!key_of(out->maker, out->key))
        return "noncanonical creator did";
    if (!says(&left, "\",\"dependencies\":["))
        return "record refused";
    for (out->count = 0; !says(&left, "]"); out->count++) {
        if (out->count == MODULES_MAX)
            return "too many dependencies";
        struct pin *pin = &out->pins[out->count];
        memset(pin, 0, sizeof *pin);
        if (!says(&left, out->count ? ",{\"name\":\"" : "{\"name\":\"") || !name(&left, &pin->name)
            || !says(&left, "\",\"sha256\":\"") || !hex(&left, pin->content, 32)
            || !says(&left, "\"}"))
            return "record refused";
        for (size_t i = 0; i < out->count; i++)
            if (equal(out->pins[i].name, pin->name))
                return "duplicate dependency";
    }
    if (!says(&left, ",\"module_sha256\":\"") || !hex(&left, out->program, 32)
        || !says(&left, "\",\"name\":\"") || !name(&left, &own)
        || !says(&left, "\",\"schema\":\"elastos.module.v1\""))
        return "record refused";
    out->signed_size = all.size - left.size;
    if (!says(&left, ",\"signature\":\"") || !hex(&left, out->signature, 64)
        || !says(&left, "\"}") || left.size)
        return "record refused";
    return NULL;
}

static bool refuse(char *why, size_t room, const char *text, struct bytes named)
{
    char shown[NAME_MAX_BYTES + 1];
    size_t size = 0;
    for (; size < named.size && size < NAME_MAX_BYTES; size++)
        shown[size] = named.at[size] < 0x20 || named.at[size] > 0x7e ? '?' : (char)named.at[size];
    shown[size] = 0;
    if (size)
        snprintf(why, room, "%s: %s", text, shown);
    else
        snprintf(why, room, "%s", text);
    return false;
}

bool elastos_check_modules(struct bytes program, const struct file *files, size_t count,
                   const struct bytes *makers, size_t maker_count, char *why, size_t room)
{
    static struct record record;
    static const struct bytes nobody = {0};
    struct bytes text = {0};
    size_t from = 0, to = 0;
    uint8_t got[32], key[32];
    const char *wrong = section(program, &from, &to, &text);
    if (wrong)
        return refuse(why, room, wrong, nobody);

    /* Home says which makers this app may come from. */
    bool known = false;
    for (size_t i = 0; i < maker_count; i++)
        if (!key_of(makers[i], key))
            return refuse(why, room, "noncanonical trusted creator", nobody);
    if (!maker_count)
        return refuse(why, room, "empty trusted creator set", nobody);
    if ((wrong = read_record(text, &record)))
        return refuse(why, room, wrong, nobody);
    for (size_t i = 0; i < maker_count; i++)
        known |= equal(makers[i], record.maker);
    if (!known)
        return refuse(why, room, "untrusted creator", nobody);

    /* The maker signed the record without its last field. */
    struct sha256 sum;
    elastos_sha256_start(&sum);
    elastos_sha256_add(&sum, RECORD_NAME, sizeof RECORD_NAME); /* with its closing zero byte */
    elastos_sha256_add(&sum, text.at, record.signed_size);
    elastos_sha256_add(&sum, "}", 1);
    elastos_sha256_end(&sum, got);
    if (!elastos_ed25519_signed(record.signature, got, record.key))
        return refuse(why, room, "bad signature", nobody);

    /* The record is about this program: all of it but the record's own section. */
    elastos_sha256_start(&sum);
    elastos_sha256_add(&sum, program.at, from);
    elastos_sha256_add(&sum, program.at + to, program.size - to);
    elastos_sha256_end(&sum, got);
    if (memcmp(got, record.program, 32))
        return refuse(why, room, "module hash mismatch", nobody);

    for (size_t i = 0; i < count; i++) {
        struct pin *pin = NULL;
        for (size_t j = 0; j < record.count && !pin; j++)
            if (equal(record.pins[j].name, files[i].name))
                pin = &record.pins[j];
        if (!pin)
            return refuse(why, room, "extra dependency", files[i].name);
        if (pin->found)
            return refuse(why, room, "duplicate supplied dependency", files[i].name);
        elastos_sha256_start(&sum);
        elastos_sha256_add(&sum, files[i].content.at, files[i].content.size);
        elastos_sha256_end(&sum, got);
        if (memcmp(got, pin->content, 32))
            return refuse(why, room, "dependency hash mismatch", files[i].name);
        pin->found = true;
    }
    for (size_t j = 0; j < record.count; j++)
        if (!record.pins[j].found)
            return refuse(why, room, "missing dependency", record.pins[j].name);
    return true;
}
