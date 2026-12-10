#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

int main(void) {
    const char *path = getenv("ELASTOS_ENGINE_BIND_PROBE");
    const char *allowed = getenv("ELASTOS_ENGINE_BIND_ALLOWED");
    assert(path && allowed);
    struct sockaddr_un address = {0};
    address.sun_family = AF_UNIX;
    assert(strlen(path) < sizeof(address.sun_path));
    strcpy(address.sun_path, path);
    int listener = socket(AF_UNIX, SOCK_STREAM, 0);
    assert(listener >= 0);
    int result = bind(listener, (struct sockaddr *)&address, sizeof(address));
    if (strcmp(allowed, "1") == 0) {
        assert(result == 0);
        assert(listen(listener, 1) == 0);
        int stream = accept(listener, NULL, NULL);
        assert(stream >= 0);
        char request[5];
        size_t count = 0;
        while (count < sizeof(request)) {
            ssize_t received = read(stream, request + count, sizeof(request) - count);
            assert(received > 0);
            count += received;
        }
        assert(memcmp(request, "probe", 5) == 0);
        const char answer[] = "answer";
        count = 0;
        while (count < 6) {
            ssize_t sent = write(stream, &answer[count], 6 - count);
            assert(sent > 0);
            count += sent;
        }
        close(stream);
    } else {
        assert(result == -1 && errno == EPERM);
    }
    close(listener);
    fprintf(stderr, "engine bind probe passed\n");
    return 0;
}
