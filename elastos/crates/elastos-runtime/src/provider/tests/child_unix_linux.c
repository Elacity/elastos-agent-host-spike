/* Freestanding Linux acceptance payload; startup/syscall helpers are shared. */
#define probe file_probe
#include "child_probe_linux.c"
#undef probe
#if defined(__x86_64__)
#define SOCKET 41
#define CONNECT 42
#else
#define SOCKET 198
#define CONNECT 203
#endif
static void zero_bytes(void *ptr, unsigned long len) {
    volatile unsigned char *bytes = ptr;
    while (len--) *bytes++ = 0;
}
static long unix_call(const char *path, int abstract, int exchange) {
    struct { unsigned short family; char path[108]; } addr;
    zero_bytes(&addr, sizeof addr);
    addr.family = 1;
    int i = abstract;
    while (*path) {
        if (i >= 107 + abstract) finish(97);
        addr.path[i++] = *path++;
    }
    long fd = raw(SOCKET, 1, 1, 0, 0);
    if (fd < 0) return -fd;
    long result = raw(CONNECT, fd, (long)&addr, abstract ? 2+i : 3+i, 0);
    if (result == 0 && exchange) {
        char byte = 'x';
        if (raw(WRITE, fd, (long)&byte, 1, 0) != 1 ||
            raw(READ, fd, (long)&byte, 1, 0) != 1 || byte != 'y') finish(95);
    }
    raw(CLOSE, fd, 0, 0, 0);
    return -result;
}
static long tcp_call(int port, int outside, int kind) {
    struct { unsigned short family, port; unsigned char ip[4]; char zero[8]; } addr;
    zero_bytes(&addr, sizeof addr);
    addr.family = 2; addr.ip[0] = 127; addr.ip[3] = 1;
    addr.port = (unsigned short)((port >> 8) | (port << 8));
    if (outside) { addr.ip[0]=192; addr.ip[1]=0; addr.ip[2]=2; addr.ip[3]=1; }
    long fd = raw(SOCKET, 2, kind, 0, 0);
    if (fd < 0) return -fd;
    long result = raw(CONNECT, fd, (long)&addr, 16, 0);
    raw(CLOSE, fd, 0, 0, 0);
    return -result;
}
static void report(const char *label, long result) {
    length = 0; text(label); number(result); text("\n");
    if (raw(WRITE, 1, (long)message, length, 0) != length) finish(96);
}
__attribute__((noreturn)) void probe(long *stack) {
    char **argv = (char **)(stack+1); int port = 0;
    if (stack[0] != 5) finish(94);
    for (char *s=argv[3]; *s; ++s) port=port*10+*s-'0';
    report("tcp:", tcp_call(port, 0, 1));
    report("outside:", tcp_call(80, 1, 1));
    report("dns:", tcp_call(53, 1, 2));
    report("declared:", unix_call(argv[1], 0, 1));
    report("sibling:", unix_call(argv[2], 0, 0));
    report("abstract:", unix_call(argv[4], 1, 0));
    long fd = raw(OPENAT, -100, (long)"/etc/resolv.conf", 0, 0);
    report("resolver:", fd < 0 ? -fd : 0);
    if (fd >= 0) raw(CLOSE, fd, 0, 0, 0);
    char byte; raw(READ, 0, (long)&byte, 1, 0); finish(0);
}
