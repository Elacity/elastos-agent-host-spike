/* The C library that every app brings along: small, and the same on every
 * computer. The headers in include/ say what it has. */
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---- Memory. The engine copies and fills by itself; the rest are loops. ---- */

void *memcpy(void *restrict to, const void *restrict from, size_t size)
{
    return __builtin_memcpy(to, from, size);
}

void *memmove(void *to, const void *from, size_t size)
{
    return __builtin_memmove(to, from, size);
}

void *memset(void *at, int byte, size_t size)
{
    return __builtin_memset(at, byte, size);
}

int memcmp(const void *a, const void *b, size_t size)
{
    const unsigned char *x = a, *y = b;
    for (; size; size--, x++, y++)
        if (*x != *y)
            return *x - *y;
    return 0;
}

void *memchr(const void *at, int byte, size_t size)
{
    for (const unsigned char *x = at; size; size--, x++)
        if (*x == (unsigned char)byte)
            return (void *)(uintptr_t)x;
    return NULL;
}

/* A block of memory: its size with this head, and the next free one while it is
 * free. Free blocks are in the order of their places, and neighbours are one. */
struct block {
    size_t size;
    struct block *next;
};

enum { UNIT = 16 };

#ifndef ELASTOS_LIBC_TEST
extern unsigned char __heap_base;

/* `size` more bytes at the end of the memory, or 0. */
static uintptr_t more(size_t size)
{
    static uintptr_t top;
    if (!top)
        top = ((uintptr_t)&__heap_base + UNIT - 1) & ~(uintptr_t)(UNIT - 1);
    uintptr_t end = __builtin_wasm_memory_size(0) * 65536;
    if (size > end - top) {
        size_t pages = (size - (end - top) + 65535) / 65536;
        if (__builtin_wasm_memory_grow(0, pages) == (size_t)-1)
            return 0;
    }
    top += size;
    return top - size;
}
#endif

static struct block *holes;

void *malloc(size_t size)
{
    if (size > PTRDIFF_MAX - 2 * UNIT)
        return NULL;
    size = (size + 2 * UNIT - 1) & ~(size_t)(UNIT - 1);
    if (size < 2 * UNIT)
        size = 2 * UNIT;
    for (struct block **at = &holes; *at; at = &(*at)->next) {
        struct block *found = *at;
        if (found->size < size)
            continue;
        if (found->size - size >= 2 * UNIT) {
            struct block *rest = (struct block *)((char *)found + size);
            rest->size = found->size - size;
            rest->next = found->next;
            *at = rest;
            found->size = size;
        } else {
            *at = found->next;
        }
        return (char *)found + UNIT;
    }
    struct block *made = (struct block *)more(size);
    if (!made)
        return NULL;
    made->size = size;
    return (char *)made + UNIT;
}

static bool touches(const struct block *a, const struct block *b)
{
    return (uintptr_t)a + a->size == (uintptr_t)b;
}

void free(void *at)
{
    if (!at)
        return;
    struct block *back = (struct block *)((char *)at - UNIT), *before = NULL, *after = holes;
    while (after && (uintptr_t)after < (uintptr_t)back)
        before = after, after = after->next;
    back->next = after;
    if (after && touches(back, after)) {
        back->size += after->size;
        back->next = after->next;
    }
    if (!before) {
        holes = back;
    } else if (touches(before, back)) {
        before->size += back->size;
        before->next = back->next;
    } else {
        before->next = back;
    }
}

void *calloc(size_t count, size_t size)
{
    size_t whole;
    if (__builtin_mul_overflow(count, size, &whole))
        return NULL;
    void *made = malloc(whole);
    return made ? memset(made, 0, whole) : NULL;
}

void *realloc(void *at, size_t size)
{
    if (!at)
        return malloc(size);
    size_t had = ((struct block *)((char *)at - UNIT))->size - UNIT;
    if (size <= had)
        return at;
    void *made = malloc(size);
    if (made) {
        memcpy(made, at, had);
        free(at);
    }
    return made;
}

/* ---- Text ---- */

size_t strlen(const char *text)
{
    const char *end = text;
    while (*end)
        end++;
    return (size_t)(end - text);
}

size_t strnlen(const char *text, size_t most)
{
    size_t size = 0;
    while (size < most && text[size])
        size++;
    return size;
}

int strncmp(const char *a, const char *b, size_t most)
{
    for (; most; most--, a++, b++)
        if (*a != *b || !*a)
            return (unsigned char)*a - (unsigned char)*b;
    return 0;
}

int strcmp(const char *a, const char *b)
{
    return strncmp(a, b, SIZE_MAX);
}

char *strcpy(char *restrict to, const char *restrict from)
{
    return memcpy(to, from, strlen(from) + 1);
}

char *strncpy(char *restrict to, const char *restrict from, size_t size)
{
    size_t took = strnlen(from, size);
    memcpy(to, from, took);
    memset(to + took, 0, size - took);
    return to;
}

char *strcat(char *restrict to, const char *restrict from)
{
    strcpy(to + strlen(to), from);
    return to;
}

char *strncat(char *restrict to, const char *restrict from, size_t most)
{
    size_t took = strnlen(from, most), had = strlen(to);
    memcpy(to + had, from, took);
    to[had + took] = 0;
    return to;
}

char *strchr(const char *text, int c)
{
    for (;; text++) {
        if (*text == (char)c)
            return (char *)(uintptr_t)text;
        if (!*text)
            return NULL;
    }
}

char *strrchr(const char *text, int c)
{
    for (size_t left = strlen(text) + 1; left; left--)
        if (text[left - 1] == (char)c)
            return (char *)(uintptr_t)(text + left - 1);
    return NULL;
}

char *strstr(const char *text, const char *word)
{
    size_t size = strlen(word);
    for (;; text++) {
        if (!strncmp(text, word, size))
            return (char *)(uintptr_t)text;
        if (!*text)
            return NULL;
    }
}

size_t strspn(const char *text, const char *of)
{
    size_t size = 0;
    while (text[size] && strchr(of, text[size]))
        size++;
    return size;
}

size_t strcspn(const char *text, const char *until)
{
    size_t size = 0;
    while (!strchr(until, text[size]))
        size++;
    return size;
}

char *strpbrk(const char *text, const char *of)
{
    text += strcspn(text, of);
    return *text ? (char *)(uintptr_t)text : NULL;
}

char *strtok_r(char *restrict text, const char *restrict between, char **restrict left)
{
    if (!text)
        text = *left;
    text += strspn(text, between);
    char *end = text + strcspn(text, between);
    *left = *end ? end + 1 : end;
    bool some = end != text;
    *end = 0;
    return some ? text : NULL;
}

char *strtok(char *restrict text, const char *restrict between)
{
    static char *left;
    return strtok_r(text, between, &left);
}

char *strdup(const char *text)
{
    size_t size = strlen(text) + 1;
    char *made = malloc(size);
    return made ? memcpy(made, text, size) : NULL;
}

/* ---- Numbers from text ---- */

/* The number at `text`, at most `most`. `below` says that it has a minus. */
static unsigned long long number(const char *text, char **end, int base,
                                 unsigned long long most, unsigned long long least, bool *below)
{
    const char *at = text, *last = text;
    unsigned long long sum = 0;
    bool over = false;
    while (*at == ' ' || (*at >= '\t' && *at <= '\r'))
        at++;
    *below = *at == '-';
    if (*at == '-' || *at == '+')
        at++;
    unsigned long long top = *below ? least : most;
    if ((base == 0 || base == 16) && at[0] == '0' && (at[1] | 32) == 'x') {
        char c = at[2];
        if ((c >= '0' && c <= '9') || ((c | 32) >= 'a' && (c | 32) <= 'f'))
            base = 16, at += 2;
    }
    if (base == 0)
        base = *at == '0' ? 8 : 10;
    for (;; at++) {
        char low = (char)(*at | 32);
        int digit = *at >= '0' && *at <= '9' ? *at - '0' : low >= 'a' && low <= 'z' ? low - 'a' + 10 : 99;
        if (digit >= base)
            break;
        last = at + 1;
        if (over || sum > (top - (unsigned)digit) / (unsigned)base)
            over = true;
        else
            sum = sum * (unsigned)base + (unsigned)digit;
    }
    if (end)
        *end = (char *)(uintptr_t)last;
    return over ? top : sum;
}

long long strtoll(const char *restrict text, char **restrict end, int base)
{
    bool below;
    unsigned long long n = number(text, end, base, LLONG_MAX, LLONG_MAX + 1ull, &below);
    return (long long)(below ? 0 - n : n);
}

long strtol(const char *restrict text, char **restrict end, int base)
{
    bool below;
    unsigned long long n = number(text, end, base, LONG_MAX, LONG_MAX + 1ull, &below);
    return (long)(below ? 0 - n : n);
}

unsigned long long strtoull(const char *restrict text, char **restrict end, int base)
{
    bool below;
    unsigned long long n = number(text, end, base, ULLONG_MAX, ULLONG_MAX, &below);
    return below && n != ULLONG_MAX ? 0 - n : n;
}

unsigned long strtoul(const char *restrict text, char **restrict end, int base)
{
    bool below;
    unsigned long long n = number(text, end, base, ULONG_MAX, ULONG_MAX, &below);
    return (unsigned long)(below && n != ULONG_MAX ? 0 - n : n);
}

int atoi(const char *text) { return (int)strtol(text, NULL, 10); }
long atol(const char *text) { return strtol(text, NULL, 10); }
long long atoll(const char *text) { return strtoll(text, NULL, 10); }

/* ---- Order ---- */

static void swap(char *a, char *b, size_t size)
{
    for (; size; size--, a++, b++) {
        char kept = *a;
        *a = *b;
        *b = kept;
    }
}

/* Heapsort: it needs no memory, and no order of the input makes it slow. */
void qsort(void *at, size_t count, size_t size, int (*compare)(const void *, const void *))
{
    char *base = at;
    if (count < 2)
        return;
    for (size_t start = count / 2, end = count; end > 1;) {
        if (start)
            start--;
        else
            swap(base, base + --end * size, size);
        for (size_t up = start, child; (child = 2 * up + 1) < end; up = child) {
            if (child + 1 < end && compare(base + child * size, base + (child + 1) * size) < 0)
                child++;
            if (compare(base + up * size, base + child * size) >= 0)
                break;
            swap(base + up * size, base + child * size, size);
        }
    }
}

void *bsearch(const void *key, const void *at, size_t count, size_t size,
              int (*compare)(const void *, const void *))
{
    const char *base = at;
    while (count) {
        const char *middle = base + count / 2 * size;
        int way = compare(key, middle);
        if (!way)
            return (void *)(uintptr_t)middle;
        if (way > 0)
            base = middle + size, count -= count / 2 + 1;
        else
            count /= 2;
    }
    return NULL;
}

/* ---- Text from numbers ---- */

struct out {
    char *to;
    size_t room, size;
};

static void put(struct out *out, char c)
{
    if (out->size + 1 < out->room)
        out->to[out->size] = c;
    out->size++;
}

struct how {
    bool left, zero, plus, space, other;
    int width, places; /* places: -1 when the format names none */
};

/* `before` is the sign or 0x, `zeros` stand after it, then the text itself. */
static void padded(struct out *out, const struct how *how, const char *before, int zeros,
                   const char *text, int size)
{
    int head = (int)strlen(before);
    int empty = how->width - head - zeros - size;
    if (how->zero && !how->left && empty > 0)
        zeros += empty, empty = 0;
    for (; !how->left && empty > 0; empty--)
        put(out, ' ');
    for (; *before; before++)
        put(out, *before);
    for (; zeros > 0; zeros--)
        put(out, '0');
    for (; size > 0; size--)
        put(out, *text++);
    for (; empty > 0; empty--)
        put(out, ' ');
}

static void whole(struct out *out, struct how *how, uint64_t n, const char *before, char kind)
{
    const char *digits = kind == 'X' ? "0123456789ABCDEF" : "0123456789abcdef";
    unsigned base = kind == 'o' ? 8 : kind == 'x' || kind == 'X' || kind == 'p' ? 16 : 10;
    char text[24];
    int at = sizeof text;
    if (how->other && base == 16 && n)
        before = kind == 'X' ? "0X" : "0x";
    for (uint64_t left = n; left; left /= base)
        text[--at] = digits[left % base];
    int size = (int)sizeof text - at;
    int wanted = how->places < 0 ? 1 : how->places;
    if (how->other && base == 8 && wanted <= size)
        wanted = size + 1;
    if (how->places >= 0)
        how->zero = false;
    padded(out, how, before, wanted > size ? wanted - size : 0, text + at, size);
}

/* A double exactly: 1024 bits before the point and 1088 after it. */
enum { AFTER = 34, LIMBS = 66 };

static void real(struct out *out, struct how *how, double value)
{
    uint32_t n[LIMBS + 1] = {0};
    char text[330 + 40];
    uint64_t bits;
    memcpy(&bits, &value, sizeof bits);
    const char *before = bits >> 63 ? "-" : how->plus ? "+" : how->space ? " " : "";
    int power = (int)(bits >> 52 & 2047);
    if (power == 2047) {
        how->zero = false;
        padded(out, how, before, 0, bits << 12 ? "nan" : "inf", 3);
        return;
    }
    uint64_t digits = (bits & 0xfffffffffffffull) | (uint64_t)!!power << 52;
    int shift = (power ? power : 1) - 1075 + 32 * AFTER;
    for (int i = 0; i < 3; i++) {
        int by = 32 * i - shift % 32;
        uint64_t part = by < 0 ? digits << -by : by < 64 ? digits >> by : 0;
        n[shift / 32 + i] = (uint32_t)part;
    }
    int places = how->places < 0 ? 6 : how->places;
    int shown = places > 40 ? 40 : places;
    /* What is after the point, one digit after the other. */
    char *point = text + 329;
    for (int i = 0; i < shown; i++) {
        uint64_t over = 0;
        for (int j = 0; j < AFTER; j++) {
            over += (uint64_t)n[j] * 10;
            n[j] = (uint32_t)over;
            over >>= 32;
        }
        point[i] = (char)('0' + over);
    }
    /* The rest: more than a half goes up, a half goes to the even digit. */
    bool more_left = false;
    for (int j = 0; j < AFTER - 1; j++)
        more_left |= n[j] != 0;
    more_left |= (n[AFTER - 1] & 0x7fffffff) != 0;
    bool last_odd = shown ? point[shown - 1] & 1 : n[AFTER] & 1;
    bool up = n[AFTER - 1] >> 31 && (more_left || last_odd);
    for (int i = shown - 1; up && i >= 0; i--) {
        up = point[i] == '9';
        point[i] = up ? '0' : (char)(point[i] + 1);
    }
    for (int j = AFTER; up; j++)
        up = ++n[j] == 0;
    /* What is before the point, from its end. */
    char *at = point;
    for (bool some = true; some;) {
        uint64_t rest = 0;
        some = false;
        for (int j = LIMBS; j >= AFTER; j--) {
            rest = rest << 32 | n[j];
            n[j] = (uint32_t)(rest / 10);
            rest %= 10;
            some |= n[j] != 0;
        }
        *--at = (char)('0' + rest);
    }
    /* The point goes between the two, after the digits before it moved down. */
    int head = (int)(point - at), size = head + shown;
    if (places || how->other) {
        memmove(at - 1, at, (size_t)head);
        at--;
        at[head] = '.';
        size++;
    }
    int tail = places - shown;
    if (!tail) {
        padded(out, how, before, 0, at, size);
        return;
    }
    /* Places past 40 are written as zeros. */
    char *wide = malloc((size_t)size + (size_t)tail);
    if (!wide)
        return;
    memcpy(wide, at, (size_t)size);
    memset(wide + size, '0', (size_t)tail);
    padded(out, how, before, 0, wide, size + tail);
    free(wide);
}

static int read_int(const char **format)
{
    int n = 0;
    for (; **format >= '0' && **format <= '9'; (*format)++)
        n = n > 99999 ? n : n * 10 + (**format - '0');
    return n;
}

int vsnprintf(char *to, size_t room, const char *format, va_list list)
{
    struct out out = {to, room, 0};
    for (; *format; format++) {
        if (*format != '%') {
            put(&out, *format);
            continue;
        }
        const char *start = format++;
        struct how how;
        memset(&how, 0, sizeof how); /* also its gaps: see home.c */
        how.places = -1;
        for (bool flag = true; flag; format += flag) {
            how.left |= *format == '-';
            how.zero |= *format == '0';
            how.plus |= *format == '+';
            how.space |= *format == ' ';
            how.other |= *format == '#';
            flag = *format && strchr("-0+ #", *format);
        }
        if (*format == '*') {
            format++;
            how.width = va_arg(list, int);
            if (how.width < 0)
                how.left = true, how.width = -how.width;
        } else {
            how.width = read_int(&format);
        }
        if (*format == '.') {
            format++;
            if (*format == '*') {
                format++;
                how.places = va_arg(list, int);
                if (how.places < 0)
                    how.places = -1;
            } else {
                how.places = read_int(&format);
            }
        }
        /* The size of the number: -2 char, -1 short, 0 int, 1 long, 2 long long. */
        int size = 0;
        for (;; format++) {
            if (*format == 'h')
                size--;
            else if (*format == 'l')
                size++;
            else if (*format == 'z' || *format == 't')
                size = 1;
            else if (*format == 'j')
                size = 2;
            else
                break;
        }
        switch (*format) {
        case 'd':
        case 'i': {
            int64_t n = size >= 2 ? va_arg(list, long long) : size == 1 ? va_arg(list, long) : va_arg(list, int);
            n = size == -1 ? (short)n : size <= -2 ? (signed char)n : n;
            whole(&out, &how, n < 0 ? 0 - (uint64_t)n : (uint64_t)n,
                  n < 0 ? "-" : how.plus ? "+" : how.space ? " " : "", 'd');
            break;
        }
        case 'u':
        case 'x':
        case 'X':
        case 'o': {
            uint64_t n = size >= 2 ? va_arg(list, unsigned long long)
                       : size == 1 ? va_arg(list, unsigned long) : va_arg(list, unsigned);
            n = size == -1 ? (unsigned short)n : size <= -2 ? (unsigned char)n : n;
            whole(&out, &how, n, "", *format);
            break;
        }
        case 'p':
            how.other = true;
            whole(&out, &how, (uintptr_t)va_arg(list, void *), "", 'p');
            break;
        case 'f':
        case 'F':
            real(&out, &how, va_arg(list, double));
            break;
        case 'c': {
            char c = (char)va_arg(list, int);
            how.zero = false;
            padded(&out, &how, "", 0, &c, 1);
            break;
        }
        case 's': {
            const char *text = va_arg(list, const char *);
            if (!text)
                text = "(null)";
            how.zero = false;
            size_t had = how.places < 0 ? strlen(text) : strnlen(text, (size_t)how.places);
            padded(&out, &how, "", 0, text, (int)had);
            break;
        }
        case '%':
            put(&out, '%');
            break;
        default: /* not one of ours: it is shown as it was written */
            for (; start < format; start++)
                put(&out, *start);
            if (!*format)
                format--;
            else
                put(&out, *format);
        }
    }
    if (room)
        to[out.size < room ? out.size : room - 1] = 0;
    return out.size > INT_MAX ? -1 : (int)out.size;
}

int snprintf(char *to, size_t room, const char *format, ...)
{
    va_list list;
    va_start(list, format);
    int size = vsnprintf(to, room, format, list);
    va_end(list);
    return size;
}
