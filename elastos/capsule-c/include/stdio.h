/* Text from numbers. It knows %d %i %u %x %X %o %c %s %p %f and %%, with flags,
 * width, precision and sizes; %e, %g and %a are not here. A program has no
 * files: an app draws with <elastos.h>, and a part answers with <elastos_part.h>. */
#ifndef ELASTOS_STDIO_H
#define ELASTOS_STDIO_H

#include <stdarg.h>
#include <stddef.h>

int snprintf(char *restrict to, size_t room, const char *restrict format, ...)
    __attribute__((format(printf, 3, 4)));
int vsnprintf(char *restrict to, size_t room, const char *restrict format, va_list list)
    __attribute__((format(printf, 3, 0)));

#endif
