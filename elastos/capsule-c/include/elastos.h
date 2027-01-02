/* An ElastOS app in C.
 *
 * An app is a C program. main() draws the screen, shows it, waits for what the
 * person does, and goes round again. When main returns, the app has ended.
 *
 *     #include <elastos.h>
 *
 *     int main(void)
 *     {
 *         int presses = 0;
 *         elastos_event event;
 *         for (;;) {
 *             ui_heading(1, "Hello");
 *             ui_textf("Presses: %d", presses);
 *             ui_button("more", "Add one");
 *             elastos_show();
 *             if (!elastos_next(&event))
 *                 return 0;
 *             if (elastos_is(&event, ELASTOS_PRESSED, "more"))
 *                 presses++;
 *         }
 *     }
 *
 * The app keeps its memory for as long as it runs. It has no files and no way
 * out but the calls below, and Home answers each of them or refuses it. After a
 * refusal elastos_why() says the reason. */
#ifndef ELASTOS_H
#define ELASTOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* The program starts here. Home, not a command line, starts an app, so main has
 * no arguments. It returns 0, or anything else to end the app with the reason
 * that elastos_why() has. */
#define main elastos_main
int elastos_main(void);

/* ---- The screen. Each call adds one thing below the last one. ----
 *
 * A screen has at most 32 things, 8 buttons and fields, and 16384 bytes of
 * text. An action names a button or a field for the program: 1 to 64 characters
 * from a-z, 0-9, dot, dash and underline, each action once on a screen. */
void ui_heading(int level, const char *text); /* level 1 is the largest, 6 the smallest */
void ui_text(const char *text);
void ui_textf(const char *format, ...) __attribute__((format(printf, 1, 2)));
void ui_code(const char *text); /* at most 1000 bytes */
void ui_rule(void);
void ui_list(bool numbered, const char *const *items, size_t count);
void ui_table(const char *const *headers, size_t columns, const char *const *cells, size_t rows);
void ui_card(const char *title, const char *body);
void ui_badge(const char *label, const char *state);

void ui_button(const char *action, const char *label);
void ui_text_field(const char *action, const char *label);
void ui_toggle(const char *action, const char *label, bool on);
/* Options have the same letters as actions. `chosen` is one of them. */
void ui_select(const char *action, const char *label, const char *const *options, size_t count,
               const char *chosen);
/* A button that first asks `question`. */
void ui_confirm(const char *action, const char *label, const char *question);
/* A button with which the person chooses one file for the app. Copy the name
 * from ELASTOS_FILE_PICKED before the next elastos_next(). At the limit of 32
 * rights, the app first gets ELASTOS_GRANT_REVOKED for the oldest file, then
 * ELASTOS_FILE_PICKED for the new one. If none of the 32 is a file, the app
 * gets ELASTOS_FILE_REFUSED instead. */
void ui_file_picker(const char *action, const char *label);
/* The PNG, JPEG or WebP picture in a file that the app has read. At most 12 KiB,
 * and one on a screen. */
void ui_picture(const char *grant, const char *what);

/* Put the screen that was drawn in front of the person and start an empty one.
 * When it is false, Home did not take the screen, and the app ends at the next
 * elastos_next(). */
bool elastos_show(void);

/* ---- What happens ---- */

typedef enum {
    ELASTOS_NOTHING,
    ELASTOS_OPENED,        /* the screen is in front of the person */
    ELASTOS_CLOSED,        /* and no longer is */
    ELASTOS_PRESSED,       /* action */
    ELASTOS_TEXT,          /* action, and what the person wrote */
    ELASTOS_CONFIRMED,     /* action */
    ELASTOS_TOGGLED,       /* action, on */
    ELASTOS_SELECTED,      /* action, and the option in text */
    ELASTOS_FILE_PICKED,   /* action, and in text the grant to read this one file */
    ELASTOS_CANCELLED,     /* action: the person cancelled the choice */
    ELASTOS_GRANT_REVOKED, /* text is the grant that no longer holds */
    ELASTOS_MESSAGE,       /* text is what Home sends at the start, such as an item to open */
    /* The person did this on a screen that the app has replaced since by one that
     * says something else: the "Yes" of one question is no answer to the next.
     * action, and text and on when there are any, so an app can keep what
     * somebody wrote. */
    ELASTOS_LATE,
    ELASTOS_FILE_REFUSED,  /* action, and the reason in text and elastos_why() */
} elastos_kind;

typedef struct {
    elastos_kind kind;
    const char *action; /* never NULL; it and text hold until the next elastos_next() */
    const char *text;   /* ends with a zero byte, which text_size does not count */
    size_t text_size;
    bool on;
} elastos_event;

/* Wait for the next thing. False when the app ends: the person closed it, or
 * Home did. */
bool elastos_next(elastos_event *event);

static inline bool elastos_is(const elastos_event *event, elastos_kind kind, const char *action)
{
    const char *had = event->action;
    if (event->kind != kind || !had)
        return false;
    while (*had && *had == *action)
        had++, action++;
    return *had == *action;
}

/* ---- Calls. They wait for the answer. ---- */

/* Ask the person for one right: `action` is a word such as "read" or "write", and
 * capsule.json has to name the right under "asks". The answer is a name for the
 * grant, or NULL. The name is for this app alone and holds until the app ends
 * or gets ELASTOS_GRANT_REVOKED for that name. The 32 places include files.
 * When all are in use, a request for a new right returns NULL. */
const char *elastos_ask(const char *resource, const char *action, const char *reason);

/* Read all of what a grant is for into `to`. The answer is its size, or -1 when
 * it is refused or larger than `room`. */
long elastos_read(const char *grant, void *to, size_t room);

/* Call a service of Home with a JSON object, and with the grant for it: without
 * one there is no call. The answer in `to` is JSON too. */
long elastos_call(const char *grant, const char *resource, const char *operation,
                  const char *json, void *to, size_t room);

/* Run one of the app's own parts on some bytes. Before the first run the loader
 * checks every part of the app, by its name, against the record that the maker
 * signed, and it refuses all of them when one is not what the record says. */
long elastos_run_part(const char *name, const void *input, size_t size, void *to, size_t room);

typedef struct {
    const char *name;
    size_t size;
    char sha256[65]; /* of the content, as the maker signed it */
} elastos_part;

/* The app's own parts, after the loader has checked them: how many there are,
 * and the first `room` of them. -1 when the loader refuses them. */
long elastos_parts(elastos_part *to, size_t room);

/* The app's own clock. It starts at 0 and moves only while the app sleeps. */
uint64_t elastos_now_ms(void);
void elastos_sleep(uint64_t ms);
void elastos_random(void *to, size_t size);

typedef struct {
    const char *home_version;
    const char *app_id;     /* the content ID of the app, or empty */
    const char *person;     /* who uses the app, as Home names them for it */
    const char *person_id;  /* their public name, or empty */
} elastos_about;
elastos_about elastos_info(void);

/* Why the last call was refused. */
const char *elastos_why(void);

#endif
