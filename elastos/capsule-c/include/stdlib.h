/* There is no exit(): a program ends when main returns. */
#ifndef ELASTOS_STDLIB_H
#define ELASTOS_STDLIB_H

#include <stddef.h>

#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1

typedef struct { int quot, rem; } div_t;
typedef struct { long quot, rem; } ldiv_t;

void *malloc(size_t size);
void *calloc(size_t count, size_t size);
void *realloc(void *at, size_t size);
void free(void *at);

/* These stop at the largest number they can give. There is no errno. */
int atoi(const char *text);
long atol(const char *text);
long long atoll(const char *text);
long strtol(const char *restrict text, char **restrict end, int base);
long long strtoll(const char *restrict text, char **restrict end, int base);
unsigned long strtoul(const char *restrict text, char **restrict end, int base);
unsigned long long strtoull(const char *restrict text, char **restrict end, int base);

/* Not in the order they had when two are equal. */
void qsort(void *at, size_t count, size_t size, int (*compare)(const void *, const void *));
void *bsearch(const void *key, const void *at, size_t count, size_t size,
              int (*compare)(const void *, const void *));

static inline int abs(int n) { return n < 0 ? -n : n; }
static inline long labs(long n) { return n < 0 ? -n : n; }
static inline long long llabs(long long n) { return n < 0 ? -n : n; }
static inline div_t div(int a, int b) { return (div_t){a / b, a % b}; }
static inline ldiv_t ldiv(long a, long b) { return (ldiv_t){a / b, a % b}; }

_Noreturn static inline void abort(void) { __builtin_trap(); }

#endif
