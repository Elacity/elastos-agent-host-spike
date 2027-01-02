/* How ElastOS runs a part: it asks for room, puts the input there and calls. */
#include <elastos_part.h>

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *input;
static size_t input_size;
static char *answer;
static size_t answer_size, answer_room;

const char *part_input(size_t *size)
{
    *size = input_size;
    return input;
}

static char *room_for(size_t size)
{
    if (size > answer_room - answer_size) {
        size_t wanted = 2 * answer_room + size + 256;
        if (wanted < size || !(answer = realloc(answer, wanted)))
            abort();
        answer_room = wanted;
    }
    return answer + answer_size;
}

void part_write(const void *bytes, size_t size)
{
    if (!size)
        return;
    memcpy(room_for(size), bytes, size);
    answer_size += size;
}

void part_printf(const char *format, ...)
{
    va_list list, again;
    va_start(list, format);
    va_copy(again, list);
    int size = vsnprintf(NULL, 0, format, again);
    va_end(again);
    if (size > 0) {
        vsnprintf(room_for((size_t)size + 1), (size_t)size + 1, format, list);
        answer_size += (size_t)size;
    }
    va_end(list);
}

__attribute__((export_name("alloc"))) void *elastos_part_alloc(uint32_t size)
{
    return calloc((size_t)size + 1, 1);
}

/* The answer's address is in the high half of the result, its size in the low. */
__attribute__((export_name("run"))) uint64_t elastos_part_run(const char *at, uint32_t size)
{
    input = at;
    input_size = size;
    if (elastos_main())
        abort();
    return (uint64_t)(uintptr_t)answer << 32 | (uint32_t)answer_size;
}
