/* Every thing a C app can draw and every call that a preview answers. The test
 * tests/capsule_c_cli.rs in elastos-server builds it and uses it. */
#include <elastos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static char said[1001] = "nothing yet";

static void clock_and_chance(void)
{
    static unsigned char one[5000], two[5000];
    uint64_t before = elastos_now_ms();
    size_t same = 0;
    elastos_sleep(30);
    elastos_random(one, sizeof one);
    elastos_random(two, sizeof two);
    for (size_t i = 0; i < sizeof one; i++)
        same += one[i] == two[i];
    snprintf(said, sizeof said, "slept %s, chance %s", elastos_now_ms() - before >= 30 ? "well" : "badly",
             same < 200 ? "differs" : "repeats");
}

static void about(void)
{
    elastos_about it = elastos_info();
    snprintf(said, sizeof said, "Home %s, app [%s], for [%s]", it.home_version, it.app_id, it.person);
}

/* Home refuses each of these, and says why. */
static void refusals(void)
{
    char to[8] = "before";
    long size = elastos_read("no-such-grant", to, sizeof to);
    int at = snprintf(said, sizeof said, "read %ld %d [%s]", size, to[0], elastos_why());
    size = elastos_run_part("none", "", 0, to, sizeof to);
    at += snprintf(said + at, sizeof said - (size_t)at, " part %ld [%s]", size, elastos_why());
    size = elastos_run_part("words", "one two", 7, to, sizeof to);
    at += snprintf(said + at, sizeof said - (size_t)at, " room %ld [%s]", size, elastos_why());
    const char *grant = elastos_ask("localhost://Users/self/Documents/a.txt", "read", "To see the refusal");
    snprintf(said + at, sizeof said - (size_t)at, " ask %s [%s]", grant ? "given" : "none", elastos_why());
}

/* Home delivers the right parts, so only wrong ones that the app makes up here
 * show that its own loader refuses them. These names are the library's own. */
struct bytes { const uint8_t *at; size_t size; };
struct file { struct bytes name, content; };
struct inputs {
    uint32_t refused;
    struct bytes program, files, makers;
};
void elastos_home_inputs(struct inputs *out);
bool elastos_check_modules(struct bytes program, const struct file *files, size_t count,
                           const struct bytes *makers, size_t maker_count, char *why, size_t room);

static void wrong_parts(void)
{
    size_t at = 0;
    for (int harm = 0; harm < 4; harm++) {
        struct inputs it = {0};
        struct file files[2];
        size_t count = 1;
        char why[200] = "accepted";
        elastos_home_inputs(&it);
        files[0] = *(const struct file *)(const void *)it.files.at;
        files[1].name = (struct bytes){(const uint8_t *)"rogue", 5};
        files[1].content = files[0].content;
        if (harm == 1)
            ((uint8_t *)(uintptr_t)files[0].content.at)[files[0].content.size - 1] ^= 1;
        if (harm == 2)
            count = 0;
        if (harm == 3)
            count = 2;
        elastos_check_modules(it.program, files, count, (const struct bytes *)(const void *)it.makers.at,
                              it.makers.size, why, sizeof why);
        at += (size_t)snprintf(said + at, sizeof said - at, "%s; ", why);
    }
}

static void draw(bool on, const char *chosen)
{
    static const char *const items[] = {"one", "two"};
    static const char *const headers[] = {"Name", "Size"};
    static const char *const cells[] = {"a", "1", "b", "2"};
    static const char *const options[] = {"red", "green"};
    ui_heading(1, "Every call");
    ui_rule();
    ui_code("a < b");
    ui_list(false, items, 2);
    ui_list(true, items, 2);
    ui_table(headers, 2, cells, 2);
    ui_card("A card", "with a body");
    ui_badge("State", "ready");
    ui_text(said);
    ui_button("clock", "Sleep a moment");
    ui_button("about", "Who is here");
    ui_button("refusals", "Ask for what is refused");
    ui_text_field("write", "Write a text");
    ui_toggle("light", "Light", on);
    ui_select("colour", "Colour", options, 2, chosen);
    ui_confirm("wrong", "Give the loader wrong parts", "Really?");
    ui_file_picker("file", "Choose a file");
}

int main(void)
{
    static char colour[65] = "red";
    bool light = false;
    elastos_event event;

    for (;;) {
        draw(light, colour);
        elastos_show();
        if (!elastos_next(&event))
            return 0;
        if (elastos_is(&event, ELASTOS_PRESSED, "clock"))
            clock_and_chance();
        if (elastos_is(&event, ELASTOS_PRESSED, "about"))
            about();
        if (elastos_is(&event, ELASTOS_PRESSED, "refusals"))
            refusals();
        if (elastos_is(&event, ELASTOS_CONFIRMED, "wrong"))
            wrong_parts();
        if (elastos_is(&event, ELASTOS_TOGGLED, "light")) {
            light = event.on;
            snprintf(said, sizeof said, "light is %s", light ? "on" : "off");
        }
        if (elastos_is(&event, ELASTOS_SELECTED, "colour")) {
            snprintf(colour, sizeof colour, "%s", event.text);
            snprintf(said, sizeof said, "colour is %s", colour);
        }
        if (elastos_is(&event, ELASTOS_TEXT, "write"))
            snprintf(said, sizeof said, "%zu bytes: %s", event.text_size, event.text);
    }
}
