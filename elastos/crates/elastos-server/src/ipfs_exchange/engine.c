/* A stand-in storage engine for box_tests.rs. It answers each request with the
 * file test/<operation>[_<argument>] of its repository and keeps the body of
 * the last "add" in test/received. Asked to shut down, it closes its door and
 * its process goes on, as the real one does with --enable-gc. */
#include <arpa/inet.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

static char repo[2048];
static int life = 300;
static int asked_to_stop;

static FILE *in_repo(const char *name, const char *mode) {
    char path[4096];
    snprintf(path, sizeof path, "%s/%s", repo, name);
    return fopen(path, mode);
}

static void answer(int peer, const char *name) {
    char file[3000], head[256];
    snprintf(file, sizeof file, "test/%s", name);
    FILE *from = in_repo(file, "r");
    static char body[1 << 20];
    size_t size = from ? fread(body, 1, sizeof body, from) : 0;
    if (from) fclose(from);
    const char *status = from || !strcmp(name, "id") ? "200 OK" : "404 Not Found";
    int length = snprintf(head, sizeof head,
                          "HTTP/1.1 %s\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n", status, size);
    if (write(peer, head, length) != length) return;
    if (write(peer, body, size) != (ssize_t)size) return;
}

static void serve(int peer) {
    char head[16384], name[2048] = "", operation[1024] = "", argument[1024] = "";
    size_t used = 0;
    while (used + 1 < sizeof head && read(peer, head + used, 1) == 1) {
        head[++used] = 0;
        if (used >= 4 && !strcmp(head + used - 4, "\r\n\r\n")) break;
    }
    char *path = strstr(head, "/api/v0/");
    if (!path) return;
    path += strlen("/api/v0/");
    size_t end = strcspn(path, "? ");
    snprintf(operation, sizeof operation, "%.*s", (int)end, path);
    char *line_end = strstr(path, " HTTP/");
    char *given = strstr(path, "arg=");
    if (given && line_end && given < line_end) {
        size_t out = 0;
        for (char *at = given + 4; at < line_end && *at != '&' && out + 1 < sizeof argument; at++) {
            if (*at == '%') {
                char hex[3] = {at[1], at[2], 0};
                argument[out++] = (char)strtol(hex, NULL, 16);
                at += 2;
            } else {
                argument[out++] = *at;
            }
        }
        argument[out] = 0;
    }
    if (!strcmp(operation, "add")) {
        long left = 0;
        for (char *line = head; line; line = strstr(line, "\r\n") ? strstr(line, "\r\n") + 2 : NULL)
            if (!strncasecmp(line, "Content-Length:", 15)) left = atol(line + 15);
        FILE *to = in_repo("test/received", "w");
        char part[65536];
        while (to && left > 0) {
            ssize_t got = read(peer, part, left < (long)sizeof part ? (size_t)left : sizeof part);
            if (got <= 0) break;
            fwrite(part, 1, got, to);
            left -= got;
        }
        if (to) fclose(to);
    }
    snprintf(name, sizeof name, argument[0] ? "%s_%s" : "%s", operation, argument);
    for (char *at = name; *at; at++)
        if (*at == '/') *at = '-';
    asked_to_stop = !strcmp(operation, "shutdown");
    answer(peer, name);
}

/* Ends this engine after `life` seconds, or after those in test/life. A provider
 * may leave it running, and the box of a provider on Linux refuses alarm(). */
static void *end_by_itself(void *unused) {
    (void)unused;
    for (int age = 0; age < life; age++) {
        sleep(1);
        FILE *given = in_repo("test/life", "r");
        if (!given) continue;
        (void)!fscanf(given, "%d", &life);
        fclose(given);
    }
    _exit(0);
}

int main(int argc, char **argv) {
    const char *home = getenv("IPFS_PATH");
    if (!home || argc < 2) return 2;
    snprintf(repo, sizeof repo, "%s", home);
    signal(SIGPIPE, SIG_IGN);
    if (!strcmp(argv[1], "init")) {
        FILE *config = in_repo("config", "w");
        const char *own = "{\"Identity\":{\"PeerID\":\"stand-in\"}}";
        return config && fputs(own, config) >= 0 && !fclose(config) ? 0 : 3;
    }
    pthread_t ender;
    if (pthread_create(&ender, NULL, end_by_itself, NULL)) return 5;
    int port = 0;
    for (int i = 1; i + 1 < argc; i++)
        if (!strcmp(argv[i], "--api")) port = atoi(strrchr(argv[i + 1], '/') + 1);
    int listener = socket(AF_INET, SOCK_STREAM, 0), yes = 1;
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof yes);
    struct sockaddr_in local;
    memset(&local, 0, sizeof local);
    local.sin_family = AF_INET;
    local.sin_port = htons(port);
    local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (listener < 0 || bind(listener, (struct sockaddr *)&local, sizeof local) || listen(listener, 16)) return 4;
    for (;;) {
        int peer = accept(listener, NULL, NULL);
        if (peer < 0) continue;
        serve(peer);
        if (asked_to_stop) close(listener);
        close(peer);
        while (asked_to_stop) pause();
    }
}
