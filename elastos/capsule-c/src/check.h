/* What the loader needs to know a module: its content and who signed it. */
#ifndef ELASTOS_CHECK_H
#define ELASTOS_CHECK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct sha256 {
    uint32_t state[8];
    uint64_t size;
    uint8_t held[64];
};
void elastos_sha256_start(struct sha256 *it);
void elastos_sha256_add(struct sha256 *it, const void *bytes, size_t size);
void elastos_sha256_end(struct sha256 *it, uint8_t out[32]);

bool elastos_ed25519_key(const uint8_t key[32]);
bool elastos_ed25519_signed(const uint8_t signature[64], const uint8_t said[32], const uint8_t key[32]);

/* A text or some bytes, and one file of the app, as Home gives them. */
struct bytes {
    const uint8_t *at;
    size_t size;
};
struct file {
    struct bytes name, content;
};

/* Whether `files` are exactly the modules that the signed record in `program`
 * names, each with its content, signed by one of `makers`. When they are not,
 * `why` says it and names the module. */
bool elastos_check_modules(struct bytes program, const struct file *files, size_t count,
                   const struct bytes *makers, size_t maker_count, char *why, size_t room);

#endif
