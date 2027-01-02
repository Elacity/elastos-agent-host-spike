/* A part of an ElastOS app in C: a small program that gets some bytes and gives
 * some bytes back. It cannot call Home, and every run starts with fresh memory.
 *
 *     #include <elastos_part.h>
 *
 *     int main(void)
 *     {
 *         size_t size;
 *         const char *text = part_input(&size);
 *         part_printf("I got %zu bytes", size);
 *         return 0;
 *     }
 *
 * When main returns anything but 0, the app hears that the part stopped. */
#ifndef ELASTOS_PART_H
#define ELASTOS_PART_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define main elastos_main
int elastos_main(void);

/* What the app sent. A zero byte stands after it. */
const char *part_input(size_t *size);

/* Add to the answer, which holds at most 1048576 bytes. */
void part_write(const void *bytes, size_t size);
void part_printf(const char *format, ...) __attribute__((format(printf, 1, 2)));

#endif
