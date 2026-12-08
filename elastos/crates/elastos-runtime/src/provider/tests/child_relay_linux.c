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
static int port_number(char *s) {
    int port = 0; for (; *s; ++s) port = port * 10 + *s - '0'; return port;
}
__attribute__((noreturn)) void probe(long *stack) {
    char **argv = (char **)(stack+1); char metadata[256];
    if (stack[0] != 4) finish(94);
    char **env = argv + stack[0] + 1;
    const char *key = "ELASTOS_LOCAL_SERVICE_FD="; int fd = -1;
    for (; *env; ++env) {
        int i=0; while (key[i] && (*env)[i] == key[i]) ++i;
        if (!key[i]) fd = port_number(*env+i);
    }
    if (fd != 3) finish(93);
    report("tcp:", tcp_call(port_number(argv[1]), 0, 1));
    report("sibling:", tcp_call(port_number(argv[2]), 0, 1));
    report("outside:", tcp_call(80, 1, 1));
    char byte = 'x';
    if (raw(WRITE, fd, (long)&byte, 1, 0) != 1 ||
        raw(READ, fd, (long)&byte, 1, 0) != 1 || byte != 'y') finish(95);
    report("declared:", 0);
    int extra = 0;
    for (int n=4; n<65536; ++n) if (raw(FSTAT,n,(long)metadata,0,0)==0) ++extra;
    report("extra:", extra);
    if (argv[3][0] == 'e') finish(0);
    raw(CLOSE, fd, 0, 0, 0);
    raw(READ, 0, (long)&byte, 1, 0); finish(0);
}
