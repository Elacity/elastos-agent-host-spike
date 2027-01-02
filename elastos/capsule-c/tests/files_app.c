/* An app that is handed one file and shows it, as text or as a picture: what
 * examples/app-files does in Rust. It also keeps a note of its own. Its
 * capsule.json has to name under "asks" the folder that the app may be given
 * files from, to read, and its note, to read and to write. */
#include <elastos.h>
#include <stdio.h>
#include <string.h>

enum { MOST = 64 * 1024, PICTURE_MOST = 12 * 1024 };

static char file[256], said[1001] = "No file chosen yet.";
static bool picture;

static void look(void)
{
    static unsigned char bytes[MOST];
    long size = elastos_read(file, bytes, sizeof bytes);
    picture = false;
    if (size < 0) {
        snprintf(said, sizeof said, "Home refused: %s", elastos_why());
        return;
    }
    if (size >= 4 && (!memcmp(bytes, "\x89PNG", 4) || !memcmp(bytes, "RIFF", 4) || !memcmp(bytes, "\xff\xd8", 2))) {
        /* Home refuses a larger one, and with it the screen. */
        picture = size <= PICTURE_MOST;
        strcpy(said, picture ? "The file is a picture." : "The picture is too large to show.");
        return;
    }
    snprintf(said, sizeof said, "The file says: %.*s", size > 200 ? 200 : (int)size, (const char *)bytes);
}

/* The person allows each of the two rights once. */
static void keep_note(void)
{
    static const char NOTE[] = "localhost://Users/self/.AppData/files-in-c/note.txt";
    char answer[1000];
    const char *to_write = elastos_ask(NOTE, "write", "To keep a note");
    if (!to_write || elastos_call(to_write, NOTE, "write", "{\"content\":\"written in C\"}", answer, sizeof answer) < 0) {
        snprintf(said, sizeof said, "Home refused: %s", elastos_why());
        return;
    }
    const char *to_read = elastos_ask(NOTE, "read", "To show the note");
    long size = to_read ? elastos_read(to_read, answer, sizeof answer) : -1;
    if (size < 0)
        snprintf(said, sizeof said, "Home refused: %s", elastos_why());
    else
        snprintf(said, sizeof said, "The note says: %.*s", (int)size, answer);
}

int main(void)
{
    elastos_event event;

    for (;;) {
        ui_heading(1, "Shared file");
        ui_file_picker("choose", "Choose a file");
        ui_text(said);
        if (picture)
            ui_picture(file, "The picture you chose");
        ui_button("note", "Keep a note");
        if (file[0])
            ui_button("again", "Read it again");
        elastos_show();

        if (!elastos_next(&event))
            return 0;
        switch (event.kind) {
        case ELASTOS_FILE_PICKED:
            snprintf(file, sizeof file, "%s", event.text);
            look();
            break;
        case ELASTOS_PRESSED:
            if (elastos_is(&event, ELASTOS_PRESSED, "note"))
                keep_note();
            else
                look();
            break;
        case ELASTOS_FILE_REFUSED:
            snprintf(said, sizeof said, "Cannot open the file: %s", event.text);
            break;
        case ELASTOS_CANCELLED:
            picture = false;
            strcpy(said, "You chose no file.");
            break;
        case ELASTOS_GRANT_REVOKED:
            if (!strcmp(event.text, file)) {
                picture = false;
                strcpy(said, "The file is no longer shared.");
            }
            break;
        default:
            break;
        }
    }
}
