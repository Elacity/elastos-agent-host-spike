/* Exercise the picker with Home's event layout and the app's own C library. */
#include "../src/home.c"
#include <assert.h>

static unsigned dropped, reads, picture, presents, denied;
static raw next_event;

uint64_t elastos_grant_key(uint32_t handle) { return handle; }
void elastos_grant_drop(uint32_t handle) { dropped = handle; }
void elastos_grant_resource(uint32_t handle, str *out)
{
    assert(handle);
    *out = string("");
}

void elastos_home_present(const block *blocks, uint32_t count, drawn *answer)
{
    assert(count == 1 && blocks[0].kind == PICTURE);
    presents++;
    picture = blocks[0].as.picture.grant;
    if (picture == denied) {
        answer->refused = true;
        answer->as.error = (refusal){DENIED, string(strdup("picture denied"))};
        return;
    }
    answer->as.revision = 1;
}

uint32_t elastos_events_read(uint32_t stream, raw *to, uint32_t count)
{
    assert(stream == events && count == 1);
    reads++;
    *to = next_event;
    if (to->kind == INPUT)
        to->as.input.action = string(strdup("choose"));
    return 1 << 4;
}

static elastos_event pick(unsigned handle)
{
    next_event.kind = INPUT;
    next_event.as.input.deed = handle ? FILE_CHOSEN : CANCELLED;
    next_event.as.input.more.file = handle;
    elastos_event event;
    assert(elastos_next(&event));
    return event;
}

int main(void)
{
    return 0;
}

#define check(condition) do { if (!(condition)) return __LINE__; } while (0)

__attribute__((export_name("files"))) int files(void)
{
    for (unsigned i = 1; i <= 32; i++) {
        elastos_event event = pick(i);
        check(elastos_is(&event, ELASTOS_FILE_PICKED, "choose"));
    }
    ui_picture("right-1", "First picture");
    check(elastos_show() && picture == 1);
    check(!dropped);
    elastos_event event = pick(33);
    check(event.kind == ELASTOS_GRANT_REVOKED);
    check(!strcmp(event.text, "right-1") && event.text_size == 7);
    check(dropped == 1 && !held_right("right-1"));
    ui_picture("right-2", "Another picture");
    check(elastos_show() && picture == 2);
    check(elastos_next(&event));
    check(elastos_is(&event, ELASTOS_FILE_PICKED, "choose"));
    check(!strcmp(event.text, "right-33") && event.text_size == 8);
    check(reads == 33);
    ui_picture(event.text, "New picture");
    check(elastos_show() && picture == 33);
    event = pick(34);
    check(event.kind == ELASTOS_GRANT_REVOKED && !strcmp(event.text, "right-2"));
    ui_picture("right-33", "New picture");
    check(elastos_show() && presents == 3);
    check(elastos_next(&event) && elastos_is(&event, ELASTOS_FILE_PICKED, "choose"));
    check(!strcmp(event.text, "right-34") && reads == 34);

    event = pick(35);
    check(event.kind == ELASTOS_GRANT_REVOKED && !strcmp(event.text, "right-3"));
    denied = 4;
    next_event = (raw){.kind = ENDED, .as.ended = denied};
    ui_picture("right-4", "Another picture");
    check(!elastos_show() && !strcmp(elastos_why(), "picture denied"));
    check(elastos_next(&event) && event.kind == ELASTOS_GRANT_REVOKED);
    check(!strcmp(event.text, "right-4") && dropped == 4);
    /* The caption can reuse the memory of the previous input's action. */
    char *caption = strdup("New picture");
    ui_picture("right-33", caption);
    free(caption);
    check(elastos_show() && presents == 5);
    check(elastos_next(&event) && elastos_is(&event, ELASTOS_FILE_PICKED, "choose"));
    check(!strcmp(event.text, "right-35") && reads == 36);
    ui_picture("right-33", "New picture");
    check(elastos_show() && presents == 6);

    /* Another pick that evicts the denied file is not Home ending its right. */
    event = pick(36);
    check(event.kind == ELASTOS_FILE_PICKED);
    event = pick(37);
    check(event.kind == ELASTOS_GRANT_REVOKED && !strcmp(event.text, "right-5"));
    denied = 6;
    ui_picture("right-6", "Another picture");
    check(!elastos_show());
    next_event.as.input.more.file = 38;
    check(!elastos_next(&event) && fault.ended);
    return 0;
}

__attribute__((export_name("full"))) int full(void)
{
    for (unsigned i = 1; i <= 32; i++)
        check(keep_right(i, false));
    elastos_event event = pick(33);
    check(elastos_is(&event, ELASTOS_FILE_REFUSED, "choose"));
    check(!strcmp(event.text, "an app can hold at most 32 rights"));
    check(event.text_size == strlen(event.text) && !strcmp(event.text, elastos_why()));
    check(dropped == 33 && held_right("right-1"));
    event = pick(0);
    check(elastos_is(&event, ELASTOS_CANCELLED, "choose"));
    return 0;
}
