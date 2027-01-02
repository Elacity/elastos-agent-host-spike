/* The loader's check on this computer. Input: numbers of four bytes, least
 * first, and bytes: the program; the count of files, then name and content of
 * each; the count of makers, then each one. Output: "ok", or the refusal. */
#include "../src/check.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint32_t number(void)
{
    uint8_t in[4];
    if (fread(in, 1, 4, stdin) != 4)
        exit(2);
    return in[0] | (uint32_t)in[1] << 8 | (uint32_t)in[2] << 16 | (uint32_t)in[3] << 24;
}

/* Each text in memory of its exact size, so a read past its end is seen. */
static uint8_t *held[200];
static size_t held_count;

static struct bytes bytes(void)
{
    uint32_t size = number();
    uint8_t *at = malloc(size ? size : 1);
    if (!at || held_count == 200 || fread(at, 1, size, stdin) != size)
        exit(2);
    held[held_count++] = at;
    return (struct bytes){at, size};
}

int main(void)
{
    static struct file files[64];
    static struct bytes makers[64];
    char why[200] = "";
    for (uint32_t cases = number(); cases; cases--) {
        struct bytes program = bytes();
        uint32_t count = number(), maker_count;
        for (uint32_t i = 0; i < count; i++) {
            files[i % 64].name = bytes();
            files[i % 64].content = bytes();
        }
        maker_count = number();
        for (uint32_t i = 0; i < maker_count; i++)
            makers[i % 64] = bytes();
        bool right = count <= 64 && maker_count <= 64
                  && elastos_check_modules(program, files, count, makers, maker_count, why, sizeof why);
        puts(right ? "ok" : why);
        while (held_count)
            free(held[--held_count]);
    }
    return 0;
}
