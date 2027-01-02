#include <arpa/inet.h>
#include <netinet/in.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <fcntl.h>

/* A connection to one of Runtime's sockets. On Linux the box refuses connect,
 * and Runtime hands the open connection over on the channel that Init names. */
#ifdef __linux__
static int channel = -1;

static int open_runtime_socket(const char *path) {
    char byte, space[CMSG_SPACE(sizeof(int))];
    struct iovec part = {.iov_base = &byte, .iov_len = 1};
    struct msghdr answer = {.msg_iov = &part, .msg_iovlen = 1,
                            .msg_control = space, .msg_controllen = sizeof(space)};
    if (write(channel, path, strlen(path)) < 0 || recvmsg(channel, &answer, 0) != 1) return -1;
    struct cmsghdr *header = CMSG_FIRSTHDR(&answer);
    if (!header || header->cmsg_type != SCM_RIGHTS) return -1;
    int client;
    memcpy(&client, CMSG_DATA(header), sizeof(client));
    int flags = fcntl(client, F_GETFL);
    if (flags < 0 || fcntl(client, F_SETFL, flags & ~O_NONBLOCK) < 0) return -1;
    return client;
}
#else
static int open_runtime_socket(const char *path) {
    int client = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    if (strlen(path) >= sizeof(address.sun_path)) return -1;
    memcpy(address.sun_path, path, strlen(path) + 1);
    if (connect(client, (struct sockaddr *)&address, sizeof(address)) != 0) return -1;
    return client;
}
#endif

static int nibble(char value) {
    if (value >= '0' && value <= '9') return value - '0';
    if (value >= 'a' && value <= 'f') return value - 'a' + 10;
    return -1;
}

/* What the box answers to a file, or to a connection to a port of this
 * machine: 0 when it opens, else the error. */
static int refused_by_the_box(const char *what) {
    int fd, failed = 0;
    if (!strncmp(what, "open:", 5)) {
        fd = open(what + 5, O_RDONLY);
        if (fd < 0) return errno;
    } else {
        struct sockaddr_in address = {.sin_family = AF_INET, .sin_port = htons(atoi(what + 5)),
                                      .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        fd = socket(AF_INET, SOCK_STREAM, 0);
        if (fd < 0) return errno;
        if (connect(fd, (struct sockaddr *)&address, sizeof(address)) != 0) failed = errno;
    }
    close(fd);
    return failed;
}

int main(void) {
#ifdef __APPLE__
    /* Exercise the explicit loader read under the final provider allow-list. */
    int loader = open("/usr/lib/dyld", O_RDONLY);
    if (loader < 0) return 11;
    char byte;
    if (read(loader, &byte, 1) != 1) { close(loader); return 12; }
    close(loader);
#endif
    char line[32768];
    while (fgets(line, sizeof(line), stdin)) {
        if (strstr(line, "\"op\":\"init\"") ||
            strstr(line, "\"op\":\"runs_create\"") ||
            strstr(line, "\"op\":\"shutdown\"")) {
#ifdef __linux__
            char *named = strstr(line, "\"runtime_connections\":");
            if (named) channel = atoi(named + strlen("\"runtime_connections\":"));
#endif
            if (strstr(line, "\"op\":\"init\"")) {
                /* System refreshes the empty probe with one hosted offer on Save. */
                printf("{\"status\":\"ok\",\"data\":{\"provider\":\"model-provider\","
                       "\"protocol_version\":\"elastos.model-provider/v1\",\"offers_ready\":%d}}\n",
                       strstr(line, "\"offers\":[{") != NULL);
                fflush(stdout);
                continue;
            }
            puts("{\"status\":\"ok\"}"); fflush(stdout);
            if (strstr(line, "\"op\":\"shutdown\"")) return 0;
            continue;
        }
        char *field = strstr(line, "\"path\":\"");
        if (!field) return 2;
        field += strlen("\"path\":\"");
        char *end = strchr(field, '"');
        if (end && (!strncmp(field, "open:", 5) || !strncmp(field, "dial:", 5))) {
            *end = 0;
            printf("{\"status\":\"ok\",\"data\":{\"errno\":%d}}\n", refused_by_the_box(field));
            fflush(stdout);
            continue;
        }
        if (!end) return 3;
        *end = 0;
        char *save = NULL;
        char *socket_path = strtok_r(field, "|", &save);
        char *offer = strtok_r(NULL, "|", &save);
        char *run = strtok_r(NULL, "|", &save);
        char *request = strtok_r(NULL, "|", &save);
        char *encoded = strtok_r(NULL, "|", &save);
        if (!socket_path || !offer || !run || !request || !encoded) return 4;
        char body[8192];
        size_t encoded_len = strlen(encoded);
        size_t body_len = encoded_len / 2;
        if (encoded_len % 2 || body_len >= sizeof(body)) return 5;
        for (size_t i = 0; i < body_len; i++) {
            int high = nibble(encoded[2 * i]), low = nibble(encoded[2 * i + 1]);
            if (high < 0 || low < 0) return 5;
            body[i] = (char)(16 * high + low);
        }
        body[body_len] = 0;
        char message[16384];
        int length = snprintf(message, sizeof(message),
                              "POST /v1/hosted-effect HTTP/1.1\r\nHost: runtime.invalid\r\n"
                              "Content-Type: application/json\r\nContent-Length: %zu\r\n"
                              "X-Elastos-Offer-Id: %s\r\nX-Elastos-Effect: text\r\n"
                              "X-Elastos-Run-Id: %s\r\nX-Elastos-Request-Id: %s\r\n\r\n%s",
                              body_len, offer, run, request, body);
        if (length < 0 || (size_t)length >= sizeof(message)) return 6;
        int client = open_runtime_socket(socket_path);
        if (client < 0) return 7;
        size_t sent = 0;
        while (sent < (size_t)length) {
            ssize_t count = write(client, message + sent, (size_t)length - sent);
            if (count <= 0) return 8;
            sent += (size_t)count;
        }
        char raw[8192];
        size_t got = 0;
        while (got + 1 < sizeof(raw)) {
            ssize_t count = read(client, raw + got, sizeof(raw) - 1 - got);
            if (count < 0) {
                close(client);
                return 9;
            }
            if (count == 0) break;
            got += (size_t)count;
        }
        close(client);
        if (got == 0) return 9;
        raw[got] = 0;
        char *line_end = strstr(raw, "\r\n");
        if (!line_end || (size_t)(line_end - raw) >= 120) return 10;
        char status[120];
        size_t status_len = (size_t)(line_end - raw);
        memcpy(status, raw, status_len);
        status[status_len] = 0;
        printf("{\"status\":\"ok\",\"data\":{\"http_status\":\"%s\",\"http_reply\":\"", status);
        for (size_t i = 0; i < got; i++) printf("%02x", (unsigned char)raw[i]);
        printf("\"}}\n");
        fflush(stdout);
    }
    return 0;
}
