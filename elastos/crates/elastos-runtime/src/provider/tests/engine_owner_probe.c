#include <unistd.h>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <signal.h>
#include <netinet/in.h>
#include <sys/wait.h>
#include <pthread.h>
#include <poll.h>
#include <sys/stat.h>
#include <sys/resource.h>
#ifndef OTHER_WEIGHT
#define OTHER_WEIGHT "/unavailable-weight"
#define JOURNAL "/unavailable-journal"
#define OTHER_BIND "/unavailable-bind/socket"
#endif

static const char *argument(int argc, char **argv, const char *key) {
    for (int i = 1; i + 1 < argc; i++) if (!strcmp(argv[i], key)) return argv[i+1];
    _exit(81);
}
static int denied_file(const char *path) {
    int fd = open(path, O_RDONLY); int error = errno;
    if (fd >= 0) close(fd);
    return fd < 0 && (error == EACCES || error == EPERM);
}
static int denied_domain(int domain) {
    int kind = SOCK_STREAM;
#ifdef __linux__
    if (domain == AF_NETLINK) kind = SOCK_RAW;
#endif
    int fd = socket(domain, kind, 0);
    if (fd < 0) return errno == EACCES || errno == EPERM || errno == EAFNOSUPPORT || errno == EPROTONOSUPPORT;
    struct sockaddr_in address; memset(&address, 0, sizeof address); address.sin_family = domain; address.sin_port = htons(9); address.sin_addr.s_addr = htonl(0x7f000001);
    int result;
    if (domain == AF_INET6) {
        struct sockaddr_in6 ipv6; memset(&ipv6, 0, sizeof ipv6); ipv6.sin6_family = AF_INET6; ipv6.sin6_port = htons(9); ipv6.sin6_addr = in6addr_loopback;
        result = connect(fd, (struct sockaddr *)&ipv6, sizeof ipv6);
    } else result = connect(fd, (struct sockaddr *)&address, sizeof address);
    int error = errno; close(fd);
    return result < 0 && (error == EACCES || error == EPERM);
}
static void *thread_answer(void *value) { return value; }
static int process_creation_probe(void) {
    int error;
    pid_t child = fork(); error = errno;
    if (child == 0) _exit(0);
    if (child > 0) { waitpid(child, 0, 0); return 0; }
    if (error != EACCES && error != EPERM) return 0;
    pthread_t thread; void *answer = NULL;
    if (pthread_create(&thread, NULL, thread_answer, (void *)1)) return 0;
    if (pthread_join(thread, &answer) || answer != (void *)1) return 0;
    return 1;
}
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--creation")) {
        printf("creation:%d\n", process_creation_probe()); fflush(stdout);
        char ack; read(0, &ack, 1); return 0;
    }
    if (argc == 5 && !strcmp(argv[1], "--authority")) {
        char *args[] = {argv[2], 0};
        int pid = atoi(argv[4]);
        execv(argv[2], args);
        int probes = (errno == EACCES || errno == EPERM);
        probes |= denied_file(argv[3]) << 1;
        int result = kill(pid, 0), error = errno;
        probes |= (result < 0 && (error == EACCES || error == EPERM)) << 2;
        int status;
        result = waitpid(pid, &status, WNOHANG); error = errno;
        probes |= (result < 0 && (error == ECHILD || error == EPERM)) << 3;
        printf("authority:%d\n", probes); fflush(stdout);
        char ack; read(0, &ack, 1); return 0;
    }
    signal(SIGPIPE, SIG_IGN);
    const char *weight = argument(argc, argv, "-m");
    const char *socket_path = argument(argc, argv, "--host");
    const char *alias = argument(argc, argv, "--alias");
    int fd = open(weight, O_RDONLY); if (fd < 0) return 82; close(fd);
    int probes = 1 | (denied_file(JOURNAL) << 1) | (denied_file(OTHER_WEIGHT) << 2);
    int other = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_un denied; memset(&denied, 0, sizeof denied); denied.sun_family = AF_UNIX; strcpy(denied.sun_path, OTHER_BIND);
    int result = bind(other, (struct sockaddr *)&denied, sizeof denied); int error = errno; close(other);
    probes |= (result < 0 && (error == EACCES || error == EPERM)) << 3;
    probes |= denied_domain(AF_INET) << 4;
    probes |= denied_domain(AF_INET6) << 5;
#ifdef __linux__
    probes |= denied_domain(AF_NETLINK) << 6;
#else
    probes |= 64;
#endif
    char sibling[512]; snprintf(sibling, sizeof sibling, "%s.sibling", socket_path);
    int sibling_fd = open(sibling, O_CREAT|O_WRONLY, 0600); int sibling_error = errno;
    if (sibling_fd >= 0) close(sibling_fd);
    probes |= (sibling_fd < 0 && (sibling_error == EACCES || sibling_error == EPERM)) << 7;
    int directory = mkdir(socket_path, 0700), directory_error = errno;
    if (!directory) rmdir(socket_path);
    probes |= (!directory || (directory < 0 && (directory_error == EACCES || directory_error == EPERM))) << 8;
    int server = socket(AF_UNIX, SOCK_STREAM, 0);
    if (server < 0) return 83;
    struct sockaddr_un address; memset(&address, 0, sizeof address);
    address.sun_family = AF_UNIX;
    if (strlen(socket_path) >= sizeof address.sun_path) return 84;
    strcpy(address.sun_path, socket_path);
#ifdef __linux__
    int enabled = 1, socket_error = -1; socklen_t option_size = sizeof socket_error;
    if (setsockopt(server, SOL_SOCKET, SO_REUSEADDR, &enabled, sizeof enabled) ||
        getsockopt(server, SOL_SOCKET, SO_ERROR, &socket_error, &option_size) || socket_error) return 92;
    int datagram = socket(AF_UNIX, SOCK_DGRAM, 0);
    if (datagram >= 0 || errno != EACCES) return 93;
    if (connect(server, (struct sockaddr *)&address, sizeof address) != -1 || errno != EACCES) return 94;
    if (sendto(server, "x", 1, 0, (struct sockaddr *)&address, sizeof address) != -1 || errno != EACCES) return 95;
    socklen_t address_size = sizeof address;
    if (recvfrom(server, &enabled, 1, 0, (struct sockaddr *)&address, &address_size) != -1 || errno != EACCES) return 96;
#endif
#ifdef COLD_HOLD
    char gate;
    ssize_t received;
    do { received = read(0, &gate, 1); } while (received < 0 && errno == EINTR);
    if (received <= 0) return 88;
#elif defined(COLD_DELAY_MS)
    usleep(COLD_DELAY_MS * 1000);
#endif
    if (bind(server, (struct sockaddr *)&address, sizeof address) || listen(server, 16)) return 85;
    int exit_on_probe = 0, slow_on_probe = 0, wrong_alias = 0;
    for (;;) {
        int client = accept(server, 0, 0);
        if (client < 0) return 86;
        char request[8192] = {0}; int size = 0;
        while (size < (int)sizeof request - 1) {
            int count = recv(client, request + size, 1, 0);
            if (count <= 0) break;
            size += count; request[size] = 0;
            if (strstr(request, "\r\n\r\n")) break;
        }
        /* Identity-only connections send no request. Keep the server ready. */
        if (!size) { close(client); continue; }
        if (request[0] == 'G' && exit_on_probe) return 0;
        if (request[0] == 'G' && slow_on_probe) {
#ifdef __linux__
            struct timespec delay = {0,700000000};
            ppoll(NULL, 0, &delay, NULL);
#else
            usleep(700000);
#endif
            slow_on_probe=0; }
        if (!strncmp(request, "POST /slow-on-probe ", 20)) slow_on_probe=1;
        if (!strncmp(request, "POST /wrong-alias ", 18)) wrong_alias=1;
        if (!strncmp(request, "POST /exit-on-probe ", 20)) exit_on_probe = 1;
        if (request[0] == 'P') { char byte; for (int i=0;i<2;i++) if (recv(client,&byte,1,0)!=1) return 87; }
        char body[768], reply[1280];
        char cwd[1024];
        struct rlimit core;
        int have_cwd = getcwd(cwd, sizeof cwd) != NULL;
        int have_core = getrlimit(RLIMIT_CORE, &core) == 0;
        if (!strncmp(request, "GET /v1/models ", 15))
            snprintf(body, sizeof body,
                "{\"data\":[{\"id\":\"%s\"}],\"probes\":%d,\"creation\":%d,\"cwd\":\"%s\",\"core_soft\":%llu,\"core_hard\":%llu}",
                wrong_alias ? "wrong-alias" : alias, probes, process_creation_probe(),
                have_cwd ? cwd : "",
                have_core ? (unsigned long long)core.rlim_cur : 1ULL,
                have_core ? (unsigned long long)core.rlim_max : 1ULL);
        else strcpy(body, "{\"answer\":\"answer\"}");
        int length = snprintf(reply, sizeof reply, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %lu\r\nConnection: close\r\n\r\n%s", (unsigned long)strlen(body), body);
        ssize_t sent = send(client, reply, length, 0);
        if (sent != length && !(sent < 0 && (errno == EPIPE || errno == ECONNRESET))) return 91;
        shutdown(client, SHUT_RDWR); close(client);
    }
}
