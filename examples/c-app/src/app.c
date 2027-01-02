/* A small desk, written in C: it works out sums and counts words.
 *
 * This program draws the screen and keeps what was asked. The work is done by
 * two parts, `sums` and `words`, each a program of its own. The loader in
 * lib/elastos-c checks both by name before the first of them runs. */
#include <elastos.h>
#include <stdio.h>
#include <string.h>

enum { KEPT = 6, TEXT = 1001 };

/* The last answers, the newest first. */
static char asked[KEPT][TEXT], answered[KEPT][TEXT];
static size_t kept;

static bool ask(const char *part, const char *text)
{
    static char answer[TEXT];
    long size = elastos_run_part(part, text, strlen(text), answer, sizeof answer - 1);
    if (size < 0)
        return false;
    answer[size] = 0;
    kept += kept < KEPT;
    memmove(asked[1], asked[0], sizeof asked - sizeof asked[0]);
    memmove(answered[1], answered[0], sizeof answered - sizeof answered[0]);
    strncpy(asked[0], text, TEXT - 1);
    strncpy(answered[0], answer, TEXT - 1);
    return true;
}

static void draw(bool with_parts)
{
    ui_heading(1, "A desk in C");
    ui_text_field("sum", "Work out a sum, such as (2 + 3) * 4.5");
    ui_text_field("words", "Count the words of a text");
    if (kept) {
        const char *headers[] = {"You wrote", "Answer"};
        const char *cells[KEPT][2];
        for (size_t i = 0; i < kept; i++) {
            cells[i][0] = asked[i];
            cells[i][1] = answered[i];
        }
        ui_table(headers, 2, cells[0], kept);
        ui_confirm("clear", "Clear the desk", "Forget all answers?");
    }
    ui_toggle("parts", "Show the parts of this app", with_parts);
    if (with_parts) {
        elastos_part parts[8];
        long count = elastos_parts(parts, 8);
        for (long i = 0; i < count && i < 8; i++)
            ui_textf("%s: %zu bytes, checked by name. Fingerprint %.16s", parts[i].name,
                     parts[i].size, parts[i].sha256);
        if (count < 0)
            ui_textf("The loader refuses the parts: %s", elastos_why());
    }
}

int main(void)
{
    bool with_parts = false;
    elastos_event event;

    for (;;) {
        draw(with_parts);
        elastos_show();
        if (!elastos_next(&event))
            return 0;
        if (event.kind == ELASTOS_TEXT && event.text_size && !ask(event.action[0] == 's' ? "sums" : "words", event.text))
            return 1; /* the app ends, and Home shows the loader's reason */
        if (elastos_is(&event, ELASTOS_CONFIRMED, "clear"))
            kept = 0;
        if (elastos_is(&event, ELASTOS_TOGGLED, "parts"))
            with_parts = event.on;
    }
}
