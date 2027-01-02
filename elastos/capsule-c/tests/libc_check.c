/* The app's C library beside this computer's own: the same calls, the same
 * answers. Built with the computer's compiler; tests/run.sh starts it. */
#include <ctype.h>
#include <float.h>
#include <limits.h>
#include <math.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define ELASTOS_LIBC_TEST
#define MINE(name) mine_##name
static unsigned char arena[1 << 22];
static size_t arena_used;
static uintptr_t more(size_t size)
{
    uintptr_t base = ((uintptr_t)arena + 15) & ~(uintptr_t)15;
    if (size > sizeof arena - 16 - arena_used)
        return 0;
    arena_used += size;
    return base + arena_used - size;
}

/* The library's functions under names of their own, beside the computer's. */
#undef memcpy
#undef memmove
#undef memset
#undef strcpy
#undef strncpy
#undef strcat
#undef strncat
#undef snprintf
#undef vsnprintf
#define memcpy MINE(memcpy)
#define memmove MINE(memmove)
#define memset MINE(memset)
#define memcmp MINE(memcmp)
#define memchr MINE(memchr)
#define malloc MINE(malloc)
#define calloc MINE(calloc)
#define realloc MINE(realloc)
#define free MINE(free)
#define strlen MINE(strlen)
#define strnlen MINE(strnlen)
#define strcmp MINE(strcmp)
#define strncmp MINE(strncmp)
#define strcpy MINE(strcpy)
#define strncpy MINE(strncpy)
#define strcat MINE(strcat)
#define strncat MINE(strncat)
#define strchr MINE(strchr)
#define strrchr MINE(strrchr)
#define strstr MINE(strstr)
#define strspn MINE(strspn)
#define strcspn MINE(strcspn)
#define strpbrk MINE(strpbrk)
#define strtok MINE(strtok)
#define strtok_r MINE(strtok_r)
#define strdup MINE(strdup)
#define strtol MINE(strtol)
#define strtoll MINE(strtoll)
#define strtoul MINE(strtoul)
#define strtoull MINE(strtoull)
#define atoi MINE(atoi)
#define atol MINE(atol)
#define atoll MINE(atoll)
#define qsort MINE(qsort)
#define bsearch MINE(bsearch)
#define snprintf MINE(snprintf)
#define vsnprintf MINE(vsnprintf)
int vsnprintf(char *to, size_t room, const char *format, va_list list);
char *strtok_r(char *restrict text, const char *restrict between, char **restrict left);
#include "../src/libc.c"
#undef memcpy
#undef memmove
#undef memset
#undef memcmp
#undef memchr
#undef malloc
#undef calloc
#undef realloc
#undef free
#undef strlen
#undef strnlen
#undef strcmp
#undef strncmp
#undef strcpy
#undef strncpy
#undef strcat
#undef strncat
#undef strchr
#undef strrchr
#undef strstr
#undef strspn
#undef strcspn
#undef strpbrk
#undef strtok
#undef strtok_r
#undef strdup
#undef strtol
#undef strtoll
#undef strtoul
#undef strtoull
#undef atoi
#undef atol
#undef atoll
#undef qsort
#undef bsearch
#undef snprintf
#undef vsnprintf

static int checks, wrong;

static void check(bool right, const char *what)
{
    checks++;
    if (!right && ++wrong <= 20)
        printf("not the same: %s\n", what);
}

/* One format with one value, in rooms that are and are not large enough. */
#define FORMAT(format, value)                                                          \
    do {                                                                               \
        char a[2048], b[2048], said[600];                                              \
        for (size_t space = 0; space < 12; space += 3) {                               \
            size_t room = space ? space : sizeof a;                                    \
            int x = snprintf(a, room, format, value);                                  \
            int y = mine_snprintf(b, room, format, value);                             \
            snprintf(said, sizeof said, "%s gives %.200s, not %.200s", format, b, a);  \
            check(x == y && !strcmp(a, b), said);                                      \
        }                                                                              \
    } while (0)

static uint64_t seed = 88172645463325252u;
static uint64_t chance(void)
{
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed;
}

static void formats(void)
{
    const long long n[] = {0, 1, -1, 7, 42, -42, 100, 65535, 65536, -128, 200, INT_MAX, INT_MIN, LLONG_MAX, LLONG_MIN};
    for (size_t i = 0; i < sizeof n / sizeof *n; i++) {
        FORMAT("%d", (int)n[i]);
        FORMAT("[%5i]", (int)n[i]);
        FORMAT("[%-8d]", (int)n[i]);
        FORMAT("[%08d]", (int)n[i]);
        FORMAT("[%+d]", (int)n[i]);
        FORMAT("[% d]", (int)n[i]);
        FORMAT("[%.3d]", (int)n[i]);
        FORMAT("[%10.3d]", (int)n[i]);
        FORMAT("[%.0d]", (int)n[i]);
        FORMAT("%u", (unsigned)n[i]);
        FORMAT("%x", (unsigned)n[i]);
        FORMAT("%#X", (unsigned)n[i]);
        FORMAT("%#o", (unsigned)n[i]);
        FORMAT("[%#010x]", (unsigned)n[i]);
        FORMAT("%lld", n[i]);
        FORMAT("%llu", (unsigned long long)n[i]);
        FORMAT("%ld", (long)n[i]);
        FORMAT("%zu", (size_t)n[i]);
        FORMAT("%jd", (intmax_t)n[i]);
        FORMAT("%hhd", (signed char)n[i]);
        FORMAT("%hu", (unsigned short)n[i]);
    }
    for (int i = 32; i < 127; i++)
        FORMAT("[%3c]", i);
    const char *text[] = {"", "a", "hello", "a longer text than its room"};
    for (int i = 0; i < 4; i++) {
        FORMAT("%s", text[i]);
        FORMAT("[%10s]", text[i]);
        FORMAT("[%-10s]", text[i]);
        FORMAT("[%.3s]", text[i]);
    }
    FORMAT("100%% of %s", "it");
    const double r[] = {0.0, -0.0, 0.5, 1.5, 2.5, 0.125, 2.675, 1.005, 0.1, 1e-7, 9.9999995, 9.5, 99.95, 1e15, 1e22, 1e23,
                        123456789.123456789, DBL_MAX, -DBL_MAX, DBL_MIN, 4.9e-324, 1.0 / 3, INFINITY, -INFINITY};
    for (size_t i = 0; i < sizeof r / sizeof *r; i++) {
        FORMAT("%f", r[i]);
        FORMAT("%.0f", r[i]);
        FORMAT("%#.0f", r[i]);
        FORMAT("%.1f", r[i]);
        FORMAT("%.2f", r[i]);
        FORMAT("%.17f", r[i]);
        FORMAT("%.40f", r[i]);
        FORMAT("[%12.3f]", r[i]);
        FORMAT("[%-12.3f]", r[i]);
        FORMAT("[%+012.3f]", r[i]);
    }
    for (int i = 0; i < 20000; i++) {
        uint64_t bits = chance();
        double value;
        memcpy(&value, &bits, sizeof value);
        if (value == value) {
            FORMAT("%.3f", value);
            FORMAT("%.11f", value / 1e200);
        }
        FORMAT("%f", (double)(int64_t)bits / 65536.0);
        FORMAT("%.2f", (double)(bits % 100000) / 1000.0);
    }
    char a[64], b[64];
    check(snprintf(a, 64, "%*d|%-*d|%.*f", 6, 42, -5, 7, 2, 2.345) == mine_snprintf(b, 64, "%*d|%-*d|%.*f", 6, 42, -5, 7, 2, 2.345)
              && !strcmp(a, b), "a width from the list");
    check(mine_snprintf(NULL, 0, "%d", 12345) == 5, "a size without room");
    check(mine_snprintf(b, 64, "%.45f", 0.5) == 47 && !strcmp(b, "0.500000000000000000000000000000000000000000000"), "45 places");
}

static int order(const void *a, const void *b)
{
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

static int sign(int n) { return (n > 0) - (n < 0); }

static void texts(void)
{
    const char *t[] = {"", "a", "b", "ab", "abc", "abcabc", "hello world", "  -42abc", "\xc3\xa4z", "0x1F", "0x", "077", "+7", "- 7",
                       "99999999999999999999999", "-99999999999999999999999", "2147483648", "-2147483649", "zz"};
    enum { COUNT = sizeof t / sizeof *t };
    for (int i = 0; i < COUNT; i++) {
        check(strlen(t[i]) == mine_strlen(t[i]), "strlen");
        for (int j = 0; j < COUNT; j++) {
            check(sign(strcmp(t[i], t[j])) == sign(mine_strcmp(t[i], t[j])), "strcmp");
            check(sign(strncmp(t[i], t[j], 2)) == sign(mine_strncmp(t[i], t[j], 2)), "strncmp");
            check(strstr(t[i], t[j]) == mine_strstr(t[i], t[j]), "strstr");
            check(strspn(t[i], t[j]) == mine_strspn(t[i], t[j]), "strspn");
            check(strcspn(t[i], t[j]) == mine_strcspn(t[i], t[j]), "strcspn");
            check(strpbrk(t[i], t[j]) == mine_strpbrk(t[i], t[j]), "strpbrk");
            char a[80] = "x", b[80] = "x";
            strcat(a, t[i]), strncat(a, t[j], 3), mine_strcat(b, t[i]), mine_strncat(b, t[j], 3);
            check(!memcmp(a, b, sizeof a), "strcat and strncat");
            strncpy(a, t[i], 9), mine_strncpy(b, t[i], 9);
            check(!memcmp(a, b, sizeof a), "strncpy");
        }
        const char letters[] = {'a', 'l', 'z', 0};
        for (int c = 0; c < 4; c++) {
            check(strchr(t[i], letters[c]) == mine_strchr(t[i], letters[c]), "strchr");
            check(strrchr(t[i], letters[c]) == mine_strrchr(t[i], letters[c]), "strrchr");
        }
        for (int base = 0; base <= 36; base += base ? 1 : 2) {
            char *a, *b;
            check(strtoll(t[i], &a, base) == mine_strtoll(t[i], &b, base) && a == b, "strtoll");
            check(strtol(t[i], &a, base) == mine_strtol(t[i], &b, base) && a == b, "strtol");
            if (*t[i] != '-') {
                check(strtoull(t[i], &a, base) == mine_strtoull(t[i], &b, base) && a == b, "strtoull");
                check(strtoul(t[i], &a, base) == mine_strtoul(t[i], &b, base) && a == b, "strtoul");
            }
        }
    }
    char a[] = ",one,,two;three,", b[] = ",one,,two;three,", *x, *y, *p = NULL, *q = NULL;
    x = strtok_r(a, ",;", &p), y = mine_strtok_r(b, ",;", &q);
    for (; x && y; x = strtok_r(NULL, ",;", &p), y = mine_strtok_r(NULL, ",;", &q))
        check(!strcmp(x, y), "strtok_r");
    check(!x && !y, "the end of strtok_r");
    for (int count = 0; count < 200; count++) {
        int c[200], d[200];
        for (int i = 0; i < count; i++)
            c[i] = d[i] = (int)(chance() % 100) - 50;
        qsort(c, (size_t)count, sizeof *c, order);
        mine_qsort(d, (size_t)count, sizeof *d, order);
        check(!memcmp(c, d, (size_t)count * sizeof *c), "qsort");
        for (int key = -51; key < 51; key += 7) {
            int *found = mine_bsearch(&key, d, (size_t)count, sizeof *d, order);
            check(!found == !bsearch(&key, c, (size_t)count, sizeof *c, order) && (!found || *found == key), "bsearch");
        }
    }
}

/* Moves to both sides, also onto the block itself, and what looks at bytes. */
static void bytes(void)
{
    unsigned char a[80], b[80];
    for (size_t from = 0; from < 24; from++)
        for (size_t to = 0; to < 24; to++)
            for (size_t size = 0; size < 50; size += 7) {
                for (size_t i = 0; i < sizeof a; i++)
                    a[i] = b[i] = (unsigned char)(chance() % 4);
                memmove(a + to, a + from, size);
                mine_memmove(b + to, b + from, size);
                check(!memcmp(a, b, sizeof a), "memmove");
                int x = memcmp(a + to, a + from, size), y = mine_memcmp(b + to, b + from, size);
                check((x > 0) == (y > 0) && (x < 0) == (y < 0), "memcmp");
                unsigned char *found = memchr(a + from, 3, size), *mine = mine_memchr(b + from, 3, size);
                check(found ? mine && found - a == mine - b : !mine, "memchr");
                memset(a + to, 300, size);
                mine_memset(b + to, 300, size);
                if (from + size <= to || to + size <= from) {
                    memcpy(a + to, a + from, size);
                    mine_memcpy(b + to, b + from, size);
                }
                check(!memcmp(a, b, sizeof a), "memset and memcpy");
            }
}

/* Blocks do not touch each other, keep what they hold, and all come back. */
static void memory(void)
{
    static unsigned char *held[300];
    static size_t size[300];
    for (int round = 0; round < 60000; round++) {
        int i = (int)(chance() % 300);
        if (held[i]) {
            bool whole = true;
            for (size_t j = 0; j < size[i]; j++)
                whole &= held[i][j] == (unsigned char)i;
            check(whole, "what a block holds");
        }
        if (held[i] && chance() % 3) {
            mine_free(held[i]);
            held[i] = NULL;
            continue;
        }
        size_t wanted = chance() % 3000, had = held[i] ? size[i] : 0;
        unsigned char *made = held[i] ? mine_realloc(held[i], wanted) : chance() % 2 ? mine_calloc(wanted, 1) : mine_malloc(wanted);
        check(made && (uintptr_t)made % 16 == 0, "a new block");
        for (size_t j = 0; j < had && j < wanted; j++)
            check(made[j] == (unsigned char)i, "what realloc keeps");
        memset(made, i, wanted);
        held[i] = made;
        size[i] = wanted;
    }
    for (int i = 0; i < 300; i++)
        mine_free(held[i]);
    check(holes && !holes->next && holes->size == arena_used, "all blocks came back as one");
    check(!mine_malloc(SIZE_MAX) && !mine_calloc(SIZE_MAX, 2), "a size that is too large");
    check(!mine_malloc(sizeof arena), "more than there is");
}

int main(void)
{
    formats();
    texts();
    bytes();
    memory();
    printf("%d checks, %d wrong\n", checks, wrong);
    return wrong != 0;
}
