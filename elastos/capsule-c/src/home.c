/* How a C program speaks with Home. The structures below are the ones of the
 * interface packages in wit/, laid out as the component model says, so a list of
 * them can be handed over as it is. Every call waits for its answer.
 *
 * Compilers differ in what they put into the gaps of a structure that is filled
 * by an initialiser. So here such structures are filled field by field, and the
 * library is the same program with every compiler. */
#include <elastos.h>

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "check.h"

#define CORE "elastos:core/"
#define HOME(module, name) __attribute__((import_module(module), import_name(name)))

typedef struct { const char *at; uint32_t size; } str;
typedef struct { const void *at; uint32_t count; } list;
typedef struct { uint8_t some; str value; } maybe;
typedef struct { uint8_t some; uint32_t value; } maybe_handle;
typedef struct { uint8_t kind; str why; } refusal;

/* ---- The errors ---- */

static char why[512];
static uint8_t why_kind;

const char *elastos_why(void)
{
    return why;
}

enum { DENIED, NOT_FOUND, INVALID, UNAVAILABLE, INTERNAL = 6 };

static void refused(uint8_t kind, str text)
{
    size_t size = text.size < sizeof why ? text.size : sizeof why - 1;
    while (size < text.size && size && (text.at[size] & 0xc0) == 0x80)
        size--; /* not in the middle of a letter */
    memcpy(why, text.at, size);
    why[size] = 0;
    why_kind = kind;
}

static void refused_text(uint8_t kind, const char *text)
{
    refused(kind, (str){text, (uint32_t)strlen(text)});
}

/* Home puts texts and lists that it hands over in memory it asks for here. One
 * more byte, a zero, makes a C string of each text. */
__attribute__((export_name("cabi_realloc"))) void *elastos_realloc(void *at, size_t had,
                                                                   size_t align, size_t size)
{
    if (!size)
        return (void *)align;
    char *made = size < SIZE_MAX ? realloc(had ? at : NULL, size + 1) : NULL;
    if (!made)
        abort();
    made[size] = 0;
    return made;
}

static const char *text_of(str text)
{
    return text.size ? text.at : "";
}

static void drop(str text)
{
    if (text.size)
        free((void *)(uintptr_t)text.at);
}

static str string(const char *text)
{
    return (str){text, (uint32_t)strlen(text)};
}

/* A screen that Home did not take ends the app, with the reason of that moment. */
static struct { bool ended; uint8_t kind; char why[sizeof why]; } fault;

static void keep_fault(void)
{
    fault.kind = why_kind;
    strcpy(fault.why, why);
}

/* ---- Waiting ---- */

enum { BLOCKED = 0xffffffff, DROPPED = 1 };

HOME("$root", "[waitable-set-new]") uint32_t elastos_set_new(void);
HOME("$root", "[waitable-join]") void elastos_set_join(uint32_t waitable, uint32_t set);
HOME("$root", "[waitable-set-wait]") uint32_t elastos_set_wait(uint32_t set, uint32_t event[2]);

/* The result of a read that may still go on. */
static uint32_t finished(uint32_t end, uint32_t code)
{
    static uint32_t set;
    uint32_t event[2];
    if (code != BLOCKED)
        return code;
    if (!set)
        set = elastos_set_new();
    elastos_set_join(end, set);
    elastos_set_wait(set, event);
    elastos_set_join(end, 0);
    return event[1];
}

/* ---- What the app holds ---- */

/* A right is a handle: a number that means something for this app and this run
 * alone. The app knows each by a name that this library made, and the name does
 * nothing for anybody else. */
#define HANDLES CORE "handles@0.1.0"
HOME(HANDLES, "[method]grant.key") uint64_t elastos_grant_key(uint32_t grant);
HOME(HANDLES, "[method]grant.resource") void elastos_grant_resource(uint32_t grant, str *out);
HOME(HANDLES, "[resource-drop]grant") void elastos_grant_drop(uint32_t grant);

enum { RIGHTS_MAX = 32, NAME_MAX = 32 };
struct right { uint32_t handle; uint64_t since; bool file; str resource; char name[NAME_MAX]; };
static struct right rights[RIGHTS_MAX];
static char replaced[NAME_MAX];
static const char FULL[] = "an app can hold at most 32 rights";

static struct right *held_right(const char *name)
{
    for (size_t i = 0; i < RIGHTS_MAX; i++)
        if (rights[i].handle && !strcmp(rights[i].name, name))
            return &rights[i];
    return NULL;
}

static void let_go(struct right *right)
{
    elastos_grant_drop(right->handle);
    drop(right->resource);
    memset(right, 0, sizeof *right);
}

static void right_name(char to[NAME_MAX], uint64_t key)
{
    snprintf(to, NAME_MAX, "right-%llu", (unsigned long long)key);
}

/* Keeps a handle, and gives its name. A file that the person handed over makes
 * room for a newer one. NULL when all places are taken by other rights. */
static const char *keep_right(uint32_t handle, bool file)
{
    static uint64_t count;
    char name[NAME_MAX];
    right_name(name, elastos_grant_key(handle));
    struct right *place = held_right(name);
    if (place)
        let_go(place); /* the same right again, with a new handle */
    for (size_t i = 0; i < RIGHTS_MAX && !place; i++)
        if (!rights[i].handle)
            place = &rights[i];
    for (size_t i = 0; i < RIGHTS_MAX && file; i++)
        if (rights[i].file && (!place || (place->handle && rights[i].since < place->since)))
            place = &rights[i];
    if (!place) {
        elastos_grant_drop(handle);
        refused_text(INVALID, FULL);
        return NULL;
    }
    if (place->handle) {
        strcpy(replaced, place->name);
        let_go(place);
    }
    place->handle = handle;
    place->since = ++count;
    place->file = file;
    elastos_grant_resource(handle, &place->resource);
    strcpy(place->name, name);
    return place->name;
}

static const char NOT_HELD[] = "the app does not hold this right, or it is over";

/* ---- The screen ---- */

typedef struct { uint8_t kind; str text; } span;
typedef struct { str action; list label; maybe_handle grant; } button;
typedef struct {
    button control;
    uint8_t kind;
    union {
        uint8_t on;
        struct { list options; str chosen; } select;
    } state;
} choice;
typedef struct {
    uint8_t kind;
    union {
        struct { uint8_t level; list spans; } heading; /* also a list: its flag and its items */
        list spans;
        str text;
        button button;
        choice choice;
        struct { button opener; list question; } confirm;
        struct { list headers, rows; } table;
        struct { str first, second; } pair;
        struct { uint32_t grant; str what; } picture;
    } as;
} block;
typedef struct { uint8_t kind; list spans; } item;

_Static_assert(sizeof(span) == 12 && sizeof(button) == 24 && sizeof(choice) == 44, "as the interface");
_Static_assert(sizeof(block) == 48 && sizeof(item) == 12, "as the interface");

enum {
    HEADING, PARAGRAPH, CODE, LIST = 4, RULE, BUTTON = 7, FIELD, CONFIRM = 10, CHOICE, TABLE, CARD,
    BADGE, FILE_PICKER, PICTURE
};
enum { BLOCKS_MAX = 32, SPAN_MAX = 1000, PAGE = 48 * 1024 };

/* One screen. Everything it points to is in `room`, so two screens that say the
 * same are the same bytes. */
struct page {
    uint32_t count, used;
    str picture;
    const char *wrong;
    block blocks[BLOCKS_MAX];
    uint32_t room[PAGE / 4];
};
static struct page page, shown;

static void *room(size_t size)
{
    static uint32_t nowhere[PAGE / 4];
    size = (size + 3) & ~(size_t)3;
    if (size > sizeof page.room - page.used) {
        page.wrong = "the screen is too large";
        return size <= sizeof nowhere ? nowhere : NULL;
    }
    void *made = (char *)page.room + page.used;
    page.used += (uint32_t)size;
    return made;
}

/* How many bytes the letter at `at` has, or 0 when it is none. */
static size_t letter(const unsigned char *at, size_t left)
{
    if (at[0] < 0x80)
        return at[0] >= 0x20 || at[0] == '\n' || at[0] == '\t';
    size_t size = at[0] >= 0xf0 ? 4 : at[0] >= 0xe0 ? 3 : 2;
    if (at[0] < 0xc2 || at[0] > 0xf4 || size > left)
        return 0;
    for (size_t i = 1; i < size; i++)
        if ((at[i] & 0xc0) != 0x80)
            return 0;
    if ((at[0] == 0xe0 && at[1] < 0xa0) || (at[0] == 0xed && at[1] > 0x9f)
        || (at[0] == 0xf0 && at[1] < 0x90) || (at[0] == 0xf4 && at[1] > 0x8f))
        return 0;
    return size;
}

/* A copy of the text without what Home does not show: control characters, and
 * bytes that are no letter, which become a question mark. */
static str copy(const char *text)
{
    size_t size = strlen(text), kept = 0;
    char *made = size <= PAGE ? room(size) : NULL;
    if (!made) {
        page.wrong = "the screen is too large";
        return (str){0};
    }
    for (size_t at = 0, step; at < size; at += step) {
        step = letter((const unsigned char *)text + at, size - at);
        if (step) {
            memcpy(made + kept, text + at, step);
            kept += step;
        } else {
            step = 1;
            if ((unsigned char)text[at] >= 0x80)
                made[kept++] = '?';
        }
    }
    return (str){kept ? made : NULL, (uint32_t)kept};
}

/* One text holds at most 1000 bytes, so a longer one is several. */
static list spans(const char *text)
{
    str whole = copy(text);
    span *made = room((whole.size / (SPAN_MAX - 3) + 1) * sizeof *made);
    list out = {made, 0};
    while (whole.size && made && !page.wrong) {
        uint32_t size = whole.size < SPAN_MAX ? whole.size : SPAN_MAX;
        while (size < whole.size && (whole.at[size] & 0xc0) == 0x80)
            size--;
        made[out.count++].text = (str){whole.at, size};
        whole.at += size;
        whole.size -= size;
    }
    return out;
}

static block *next(uint8_t kind)
{
    static block spare;
    if (page.count == BLOCKS_MAX) {
        page.wrong = "a screen has at most 32 things";
        memset(&spare, 0, sizeof spare);
        return &spare;
    }
    block *made = &page.blocks[page.count++];
    made->kind = kind;
    return made;
}

static void control(button *made, const char *action, const char *label)
{
    made->action = copy(action);
    made->label = spans(label);
}

void ui_heading(int level, const char *text)
{
    block *made = next(HEADING);
    made->as.heading.level = (uint8_t)(level < 1 ? 1 : level > 6 ? 6 : level);
    made->as.heading.spans = spans(text);
}

void ui_text(const char *text)
{
    next(PARAGRAPH)->as.spans = spans(text);
}

void ui_textf(const char *format, ...)
{
    va_list list, again;
    va_start(list, format);
    va_copy(again, list);
    int size = vsnprintf(NULL, 0, format, again);
    va_end(again);
    char *text = size < 0 ? NULL : malloc((size_t)size + 1);
    if (text) {
        vsnprintf(text, (size_t)size + 1, format, list);
        ui_text(text);
        free(text);
    } else {
        page.wrong = "the screen is too large";
    }
    va_end(list);
}

void ui_code(const char *text)
{
    next(CODE)->as.text = copy(text);
}

void ui_rule(void)
{
    next(RULE);
}

void ui_list(bool numbered, const char *const *items, size_t count)
{
    block *made = next(LIST);
    item *all = count <= PAGE / sizeof *all ? room(count * sizeof *all) : NULL;
    if (!all) {
        page.wrong = "the screen is too large";
        return;
    }
    made->as.heading.level = numbered;
    made->as.heading.spans = (list){all, (uint32_t)count};
    for (size_t i = 0; i < count && !page.wrong; i++)
        all[i].spans = spans(items[i]);
}

static list strings(const char *const *texts, size_t count)
{
    str *made = count <= PAGE / sizeof *made ? room(count * sizeof *made) : NULL;
    if (!made)
        page.wrong = "the screen is too large";
    for (size_t i = 0; i < count && !page.wrong; i++)
        made[i] = copy(texts[i]);
    return (list){made, (uint32_t)count};
}

void ui_table(const char *const *headers, size_t columns, const char *const *cells, size_t rows)
{
    block *made = next(TABLE);
    made->as.table.headers = strings(headers, columns);
    list *all = rows <= PAGE / sizeof *all ? room(rows * sizeof *all) : NULL;
    if (!all) {
        page.wrong = "the screen is too large";
        return;
    }
    made->as.table.rows = (list){all, (uint32_t)rows};
    for (size_t i = 0; i < rows && !page.wrong; i++)
        all[i] = strings(cells + i * columns, columns);
}

static void pair(uint8_t kind, const char *first, const char *second)
{
    block *made = next(kind);
    made->as.pair.first = copy(first);
    made->as.pair.second = copy(second);
}

void ui_card(const char *title, const char *body)
{
    pair(CARD, title, body);
}

void ui_badge(const char *label, const char *state)
{
    pair(BADGE, label, state);
}

void ui_picture(const char *grant, const char *what)
{
    const struct right *right = held_right(grant);
    if (!right) {
        page.wrong = NOT_HELD;
        return;
    }
    block *made = next(PICTURE);
    made->as.picture.grant = right->handle;
    made->as.picture.what = copy(what);
    page.picture = copy(grant);
}

void ui_button(const char *action, const char *label)
{
    control(&next(BUTTON)->as.button, action, label);
}

void ui_text_field(const char *action, const char *label)
{
    control(&next(FIELD)->as.button, action, label);
}

void ui_file_picker(const char *action, const char *label)
{
    control(&next(FILE_PICKER)->as.button, action, label);
}

void ui_toggle(const char *action, const char *label, bool on)
{
    choice *made = &next(CHOICE)->as.choice;
    control(&made->control, action, label);
    made->state.on = on;
}

void ui_select(const char *action, const char *label, const char *const *options, size_t count,
               const char *chosen)
{
    choice *made = &next(CHOICE)->as.choice;
    control(&made->control, action, label);
    made->kind = 1;
    made->state.select.options = strings(options, count);
    made->state.select.chosen = copy(chosen);
}

void ui_confirm(const char *action, const char *label, const char *question)
{
    block *made = next(CONFIRM);
    control(&made->as.confirm.opener, action, label);
    made->as.confirm.question = spans(question);
}

typedef struct { uint8_t refused; refusal error; } done;
typedef struct { uint8_t refused; union { uint64_t revision; refusal error; } as; } drawn;
_Static_assert(sizeof(drawn) == 24, "as the interface");

HOME("elastos:ui/ui@0.2.0", "present")
void elastos_home_present(const block *blocks, uint32_t count, drawn *answer);

/* The first screen of those that say the same as the newest one. What a person
 * did on an older one is not meant for it. */
static uint64_t since;

/* Home waits for a new screen after everything a person does. What Home tells by
 * itself can come while a press is under way, so a screen that says the same as
 * before is not sent again then. */
static bool by_home, ending;
/* A right can end just before the app shows its picture. Home then refuses the
 * screen, and the next event says why. Only the end of this very right is a
 * reason to go on. */
static char owed[256];

static size_t taken(const struct page *of)
{
    return offsetof(struct page, room) + of->used;
}

bool elastos_show(void)
{
    drawn answer = {0};
    size_t size = taken(&page);
    bool same = size == taken(&shown) && !memcmp(&page, &shown, size);
    if (page.wrong) {
        refused_text(INVALID, page.wrong);
        keep_fault();
        fault.ended = ending = true;
    } else if (!by_home || !same || owed[0]) {
        elastos_home_present(page.blocks, page.count, &answer);
        if (answer.refused) {
            refused(answer.as.error.kind, answer.as.error.why);
            drop(answer.as.error.why);
            keep_fault();
            bool picture = answer.as.error.kind == DENIED && page.picture.size
                        && page.picture.size < sizeof owed;
            if (picture) {
                memcpy(owed, page.picture.at, page.picture.size);
                owed[page.picture.size] = 0;
            } else {
                fault.ended = ending = true;
            }
        } else {
            if (!same)
                since = answer.as.revision;
            memcpy(&shown, &page, size);
            owed[0] = 0;
            by_home = true;
        }
    }
    bool fine = !ending && !owed[0];
    memset(&page, 0, size);
    return fine;
}

/* ---- Events ---- */

typedef struct {
    uint8_t kind;
    union {
        str message;
        uint64_t ended;
        struct {
            uint64_t revision;
            str action;
            uint8_t deed;
            union { str text; uint8_t on; uint32_t file; } more;
        } input;
    } as;
} raw;
_Static_assert(sizeof(raw) == 40, "as the interface");

#define LIFECYCLE "[export]" CORE "lifecycle@0.1.0"
HOME(LIFECYCLE, "[async-lower][stream-read-0]run")
uint32_t elastos_events_read(uint32_t events, raw *to, uint32_t count);
HOME(LIFECYCLE, "[stream-drop-readable-0]run") void elastos_events_drop(uint32_t events);

static uint32_t events;
static raw held;

enum { STOP, OPENED, CLOSED, MESSAGE, ENDED, INPUT };
enum { PRESSED, TEXT, TAB, CONFIRMED, TOGGLED, SELECTED, FILE_CHOSEN, CANCELLED };

static void drop_event(void)
{
    if (held.kind == MESSAGE)
        drop(held.as.message);
    if (held.kind == INPUT) {
        drop(held.as.input.action);
        if (held.as.input.deed == TEXT || held.as.input.deed == SELECTED)
            drop(held.as.input.more.text);
    }
    memset(&held, 0, sizeof held);
}

/* What a person did. Nothing for a tab, which this library cannot draw. */
static elastos_kind input(elastos_event *event)
{
    static const elastos_kind kinds[] = {
        ELASTOS_PRESSED, ELASTOS_TEXT, ELASTOS_NOTHING, ELASTOS_CONFIRMED,
        ELASTOS_TOGGLED, ELASTOS_SELECTED, ELASTOS_FILE_PICKED, ELASTOS_CANCELLED,
    };
    uint8_t deed = held.as.input.deed;
    event->action = text_of(held.as.input.action);
    if (deed == TEXT || deed == SELECTED) {
        event->text = text_of(held.as.input.more.text);
        event->text_size = held.as.input.more.text.size;
    } else if (deed == TOGGLED) {
        event->on = held.as.input.more.on;
    } else if (deed == FILE_CHOSEN) {
        const char *name = keep_right(held.as.input.more.file, true);
        if (!name) {
            event->text = FULL;
            event->text_size = strlen(FULL);
            return ELASTOS_FILE_REFUSED;
        }
        event->text = name;
        event->text_size = strlen(name);
    }
    elastos_kind kind = deed < sizeof kinds / sizeof *kinds ? kinds[deed] : ELASTOS_NOTHING;
    /* The person chose the file, whatever stands there now. */
    bool late = held.as.input.revision < since && deed != FILE_CHOSEN && deed != CANCELLED;
    return kind != ELASTOS_NOTHING && late ? ELASTOS_LATE : kind;
}

bool elastos_next(elastos_event *event)
{
    static char ended[NAME_MAX];
    static elastos_event picked;
    static char picked_action[65];
    do {
        event->kind = ELASTOS_NOTHING;
        event->action = event->text = "";
        event->text_size = 0;
        event->on = false;
        if (ending)
            return false;
        /* Home's answer to a refused picture comes before the saved pick. */
        if (replaced[0] && !owed[0]) {
            *event = picked;
            replaced[0] = 0;
            by_home = false;
            return true;
        }
        drop_event();
        uint32_t code = finished(events, elastos_events_read(events, &held, 1));
        if (code >> 4 == 0 || held.kind == STOP || held.kind > INPUT) {
            fault.ended |= owed[0] != 0;
            ending = true;
            return false;
        }
        switch (held.kind) {
        case OPENED:
            event->kind = ELASTOS_OPENED;
            break;
        case CLOSED:
            event->kind = ELASTOS_CLOSED;
            break;
        case MESSAGE:
            event->kind = ELASTOS_MESSAGE;
            event->text = text_of(held.as.message);
            event->text_size = held.as.message.size;
            break;
        case ENDED:
            event->kind = ELASTOS_GRANT_REVOKED;
            right_name(ended, held.as.ended);
            if (held_right(ended))
                let_go(held_right(ended));
            event->text = ended;
            event->text_size = strlen(ended);
            break;
        default:
            event->kind = input(event);
            if (replaced[0] && !owed[0]) {
                picked = *event;
                snprintf(picked_action, sizeof picked_action, "%s", event->action);
                picked.action = picked_action;
                *event = (elastos_event){ELASTOS_GRANT_REVOKED, "", replaced, strlen(replaced), false};
            }
        }
    } while (event->kind == ELASTOS_NOTHING);
    by_home = held.kind != INPUT || event->kind == ELASTOS_LATE
           || event->kind == ELASTOS_GRANT_REVOKED;
    if (owed[0] && !(event->kind == ELASTOS_GRANT_REVOKED && !strcmp(event->text, owed))) {
        fault.ended = ending = true;
        return false;
    }
    return true;
}

/* ---- Calls ---- */

typedef struct { uint8_t refused; union { uint32_t grant; refusal error; } as; } asked;
_Static_assert(sizeof(asked) == 16, "as the interface");

HOME(HANDLES, "request")
void elastos_home_request(const char *resource, uint32_t resource_size, const str *actions, uint32_t count,
                  const char *reason, uint32_t reason_size, asked *answer);

const char *elastos_ask(const char *resource, const char *action, const char *reason)
{
    str word = string(action); /* Home takes one action with each question */
    asked answer = {0};
    elastos_home_request(resource, (uint32_t)strlen(resource), &word, 1, reason, (uint32_t)strlen(reason), &answer);
    if (answer.refused) {
        refused(answer.as.error.kind, answer.as.error.why);
        drop(answer.as.error.why);
        return NULL;
    }
    return keep_right(answer.as.grant, false);
}

typedef struct {
    uint8_t refused;
    union {
        struct { str status; maybe audit; uint32_t bytes, end; } went;
        refusal error;
    } as;
} invoked;
_Static_assert(sizeof(invoked) == 32, "as the interface");

#define PROVIDERS CORE "providers@0.1.0"
HOME(PROVIDERS, "invoke")
void elastos_home_invoke(uint32_t grant, const char *resource, uint32_t resource_size,
                 const char *operation, uint32_t operation_size, const char *params, uint32_t params_size, uint32_t has_body, uint32_t body, invoked *answer);
HOME(PROVIDERS, "[async-lower][stream-read-1]invoke") uint32_t elastos_bytes_read(uint32_t bytes, char *to, uint32_t size);
HOME(PROVIDERS, "[stream-drop-readable-1]invoke") void elastos_bytes_drop(uint32_t bytes);
HOME(PROVIDERS, "[async-lower][future-read-2]invoke") uint32_t elastos_end_read(uint32_t end, done *to);
HOME(PROVIDERS, "[future-drop-readable-2]invoke") void elastos_end_drop(uint32_t end);

long elastos_call(const char *grant, const char *resource, const char *operation,
                  const char *json, void *to, size_t space)
{
    invoked answer = {0};
    done end = {0};
    size_t size = 0;
    char *out = to;
    const struct right *right = grant ? held_right(grant) : NULL;
    if (!right) {
        refused_text(DENIED, NOT_HELD);
        return -1;
    }
    elastos_home_invoke(right->handle, resource, (uint32_t)strlen(resource), operation, (uint32_t)strlen(operation),
                json, (uint32_t)strlen(json), 0, 0, &answer);
    if (answer.refused) {
        refused(answer.as.error.kind, answer.as.error.why);
        drop(answer.as.error.why);
        return -1;
    }
    drop(answer.as.went.status);
    if (answer.as.went.audit.some)
        drop(answer.as.went.audit.value);
    uint32_t bytes = answer.as.went.bytes, code;
    bool over = false, cut = false;
    do {
        char spare[256]; /* once `to` is full, to see whether more would come */
        bool full = size == space;
        size_t left = space - size;
        uint32_t want = full ? sizeof spare : left < 16384 ? (uint32_t)left : 16384;
        code = finished(bytes, elastos_bytes_read(bytes, full ? spare : out + size, want));
        over |= full && code >> 4;
        size += full ? 0 : code >> 4;
        cut = (code & 15) > DROPPED;
    } while (!over && (code & 15) == 0);
    elastos_bytes_drop(bytes);
    if (!over && !cut)
        finished(answer.as.went.end, elastos_end_read(answer.as.went.end, &end));
    elastos_end_drop(answer.as.went.end);
    if (over || cut) {
        refused_text(over ? INVALID : UNAVAILABLE, over ? "the answer is larger than the room for it" : "the read was cut short");
    } else if (end.refused) {
        refused(end.error.kind, end.error.why);
        drop(end.error.why);
    } else {
        return (long)size;
    }
    if (space)
        memset(to, 0, space); /* a part of an answer is none */
    return -1;
}

long elastos_read(const char *grant, void *to, size_t space)
{
    const struct right *right = held_right(grant);
    char json[48];
    snprintf(json, sizeof json, "{\"max_bytes\":%zu}", space);
    return elastos_call(grant, right ? text_of(right->resource) : "", "read", json, to, space);
}

HOME(CORE "clock@0.1.0", "now-ms") uint64_t elastos_home_now(void);
HOME(CORE "clock@0.1.0", "sleep-until-ms") void elastos_home_sleep(uint64_t until);
HOME(CORE "random@0.1.0", "fill") void elastos_home_random(uint32_t size, list *out);

uint64_t elastos_now_ms(void)
{
    return elastos_home_now();
}

void elastos_sleep(uint64_t ms)
{
    uint64_t now = elastos_home_now();
    elastos_home_sleep(ms > UINT64_MAX - now ? UINT64_MAX : now + ms);
}

void elastos_random(void *to, size_t size)
{
    for (char *at = to; size;) {
        list some = {0};
        uint32_t step = size < 4096 ? (uint32_t)size : 4096;
        elastos_home_random(step, &some);
        if (some.count != step)
            abort();
        memcpy(at, some.at, step);
        free((void *)(uintptr_t)some.at);
        at += step;
        size -= step;
    }
}

typedef struct { str abi, version; maybe app; } running;
typedef struct { maybe person, person_id; str app, session; maybe device; } using;
_Static_assert(sizeof(running) == 28 && sizeof(using) == 52, "as the interface");

HOME(CORE "runtime@0.1.0", "info") void elastos_home_info(running *out);
HOME(CORE "identity@0.1.0", "context") void elastos_home_context(using *out);

elastos_about elastos_info(void)
{
    static running home;
    static using who;
    static bool known;
    if (!known) {
        elastos_home_info(&home);
        elastos_home_context(&who);
        known = true;
    }
    return (elastos_about){
        text_of(home.version),
        home.app.some ? text_of(home.app.value) : "",
        who.person.some ? text_of(who.person.value) : "",
        who.person_id.some ? text_of(who.person_id.value) : "",
    };
}

/* ---- The parts, and their loader ---- */

typedef struct {
    uint8_t refused;
    union {
        struct { struct bytes program; list files, makers; } parts;
        list answer;
        refusal error;
    } as;
} loaded;
_Static_assert(sizeof(loaded) == 28 && sizeof(struct file) == 16, "as the interface");

HOME("elastos:modules/modules@0.1.0", "inputs") void elastos_home_inputs(loaded *out);
HOME("elastos:modules/modules@0.1.0", "instantiate")
void elastos_home_instantiate(const char *name, uint32_t name_size, const uint8_t *module, uint32_t module_size,
                      const void *input, uint32_t input_size, loaded *out);

/* The app's parts, once the loader has checked every one of them. */
static const loaded *checked_parts(void)
{
    static loaded all;
    static bool asked_once, right;
    static char reason[sizeof why];
    if (!asked_once) {
        asked_once = true;
        elastos_home_inputs(&all);
        if (all.refused) {
            refused(all.as.error.kind, all.as.error.why);
            strcpy(reason, why);
        } else {
            right = elastos_check_modules(all.as.parts.program, all.as.parts.files.at, all.as.parts.files.count,
                                  all.as.parts.makers.at, all.as.parts.makers.count, reason, sizeof reason);
        }
    }
    if (right)
        return &all;
    refused_text(DENIED, reason);
    return NULL;
}

long elastos_parts(elastos_part *to, size_t space)
{
    const loaded *all = checked_parts();
    if (!all)
        return -1;
    const struct file *part = all->as.parts.files.at;
    for (size_t i = 0; i < all->as.parts.files.count && i < space; i++) {
        struct sha256 sum;
        uint8_t digest[32];
        elastos_sha256_start(&sum);
        elastos_sha256_add(&sum, part[i].content.at, part[i].content.size);
        elastos_sha256_end(&sum, digest);
        to[i].name = (const char *)part[i].name.at;
        to[i].size = part[i].content.size;
        for (int j = 0; j < 32; j++)
            snprintf(to[i].sha256 + 2 * j, 3, "%02x", digest[j]);
    }
    return (long)all->as.parts.files.count;
}

long elastos_run_part(const char *name, const void *input, size_t size, void *to, size_t space)
{
    const loaded *all = checked_parts();
    if (!all)
        return -1;
    const struct file *part = all->as.parts.files.at, *end = part + all->as.parts.files.count;
    while (part < end && (part->name.size != strlen(name) || memcmp(part->name.at, name, part->name.size)))
        part++;
    if (part == end) {
        snprintf(why, sizeof why, "the app has no part named %.128s", name);
        why_kind = NOT_FOUND;
        return -1;
    }
    /* ElastOS runs exactly the bytes that were checked. */
    loaded answer = {0};
    elastos_home_instantiate(name, (uint32_t)strlen(name), part->content.at, (uint32_t)part->content.size,
                     input, (uint32_t)size, &answer);
    if (answer.refused) {
        refused(answer.as.error.kind, answer.as.error.why);
        drop(answer.as.error.why);
        return -1;
    }
    list got = answer.as.answer;
    bool fits = got.count <= space;
    if (fits)
        memcpy(to, got.at, got.count);
    else
        refused_text(INVALID, "the answer is larger than the room for it");
    if (got.count)
        free((void *)(uintptr_t)got.at);
    return fits ? (long)got.count : -1;
}

/* ---- The start ---- */

__attribute__((export_name(CORE "lifecycle@0.1.0#run"))) const done *elastos_run(uint32_t from_home)
{
    static done result;
    events = from_home;
    if (elastos_main() && !fault.ended) {
        if (!why[0])
            refused_text(INTERNAL, "the app ended by itself");
        keep_fault();
        fault.ended = true;
    }
    result.refused = fault.ended;
    result.error.kind = fault.kind;
    result.error.why = string(fault.why);
    elastos_events_drop(events);
    return &result;
}
