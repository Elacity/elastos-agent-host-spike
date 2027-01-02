/* A part that counts the words of a text and names the longest one. */
#include <elastos_part.h>
#include <ctype.h>

int main(void)
{
    size_t size, longest = 0;
    const char *text = part_input(&size), *longest_at = text;
    unsigned words = 0;

    for (size_t start = 0, end; start < size; start = end) {
        while (start < size && isspace(text[start]))
            start++;
        for (end = start; end < size && !isspace(text[end]);)
            end++;
        words += end > start;
        if (end - start > longest) {
            longest = end - start;
            longest_at = text + start;
        }
    }
    part_printf("%u word%s", words, words == 1 ? "" : "s");
    if (words > 1)
        part_printf(", the longest is \"%.*s\"", longest > 60 ? 60 : (int)longest, longest_at);
    return 0;
}
