/* The generic child probe uses admitted calls without libc startup rights. */
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
#define CLOSE 3
#define FSTAT 5
#define OPENAT 257
#define EXIT_GROUP 231
#define PPOLL 271
static long raw(long n, long a, long b, long c, long d) {
    register long r10 __asm__("r10") = d;
    __asm__ volatile("syscall" : "+a"(n) : "D"(a), "S"(b), "d"(c), "r"(r10) : "rcx", "r11", "memory");
    return n;
}
__asm__(".text\n.global _start\n_start:\nmov %rsp, %rdi\nandq $-16, %rsp\ncall probe\nud2\n");
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
#define CLOSE 57
#define FSTAT 80
#define OPENAT 56
#define EXIT_GROUP 94
#define PPOLL 73
static long raw(long n, long a, long b, long c, long d) {
    register long x8 __asm__("x8") = n, x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b, x2 __asm__("x2") = c, x3 __asm__("x3") = d;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2), "r"(x3) : "memory", "cc");
    return x0;
}
__asm__(".text\n.global _start\n_start:\nmov x0, sp\nbl probe\nbrk #0\n");
#endif
static char message[2048]; static int length;
static void text(const char *word) { while (*word) message[length++] = *word++; }
static void number(long value) {
    char digits[32]; int count = 0;
    do { digits[count++] = '0' + value % 10; value /= 10; } while (value);
    while (count) message[length++] = digits[--count];
}
__attribute__((noreturn)) static void finish(long code) {
    raw(EXIT_GROUP, code, 0, 0, 0); for (;;) {}
}
__attribute__((noreturn)) void probe(long *stack) {
    long argc = stack[0]; char **argv = (char **)(stack + 1); char metadata[256];
    if (argc < 3 || raw(FSTAT, 0, (long)metadata, 0, 0) < 0) finish(91);
    int stay = argc == 6 && argv[5][0] == 's';
    int last = stay ? argc - 1 : argc;
    if (stay) {
        text("READY\n");
        if (raw(WRITE, 1, (long)message, length, 0) != length) finish(92);
    } else {
        int extra = 0;
        for (int fd = 3; fd < 65536; ++fd) if (raw(FSTAT, fd, (long)metadata, 0, 0) == 0) ++extra;
        text(argv[1]); text(","); text(argv[2]); text(" fds="); number(extra);
        for (int i = 3; i < last; ++i) {
            long fd = raw(OPENAT, -100, (long)argv[i], 0, 0); char data[16];
            long size = fd < 0 ? fd : raw(READ, fd, (long)data, 15, 0);
            if (fd >= 0) raw(CLOSE, fd, 0, 0, 0);
            text(i == 3 ? " inside:" : " outside:");
            if (size > 0) { for (long j = 0; j < size; ++j) message[length++] = data[j]; }
            else text("denied");
            text(":"); number(size < 0 ? -size : 0);
        }
        text("\n"); if (raw(WRITE, 1, (long)message, length, 0) != length) finish(92);
    }
    char byte; long got;
    while ((got = raw(READ, 0, (long)&byte, 1, 0)) > 0) {
        if (raw(WRITE, 1, (long)&byte, 1, 0) != 1) finish(92);
    }
    if (stay) for (;;) {
        long timeout[2]; timeout[0] = 1; timeout[1] = 0;
        raw(PPOLL, 0, 0, (long)timeout, 0);
    }
    finish(got < 0 ? 93 : 0);
}
