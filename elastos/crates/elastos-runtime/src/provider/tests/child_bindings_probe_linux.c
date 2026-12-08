/* Declared-binding probe without libc startup rights. With one word it prints
 * that word (the helper and its sibling are copies of this file). With four
 * arguments it connects to two loopback TCP ports, waits for one stdin byte,
 * then tries to exec the sibling and after that the helper. */
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
#define SOCKET 41
#define CONNECT 42
#define EXECVE 59
#define EXIT_GROUP 231
static long raw(long n, long a, long b, long c) {
    __asm__ volatile("syscall" : "+a"(n) : "D"(a), "S"(b), "d"(c) : "rcx", "r11", "memory");
    return n;
}
__asm__(".text\n.global _start\n_start:\nmov %rsp, %rdi\nandq $-16, %rsp\ncall probe\nud2\n");
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
#define SOCKET 198
#define CONNECT 203
#define EXECVE 221
#define EXIT_GROUP 94
static long raw(long n, long a, long b, long c) {
    register long x8 __asm__("x8") = n, x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b, x2 __asm__("x2") = c;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2) : "memory", "cc");
    return x0;
}
__asm__(".text\n.global _start\n_start:\nmov x0, sp\nbl probe\nbrk #0\n");
#endif
static char out[256]; static int length;
static void text(const char *word) { while (*word) out[length++] = *word++; }
static void number(long value) {
    char digits[24]; int count = 0;
    do { digits[count++] = '0' + value % 10; value /= 10; } while (value);
    while (count) out[length++] = digits[--count];
}
static void flush(void) { out[length++] = '\n'; raw(WRITE, 1, (long)out, length); length = 0; }
static long port(const char *digits) {
    long value = 0;
    while (*digits) value = value * 10 + (*digits++ - '0');
    return value;
}
/* AF_INET, SOCK_STREAM to 127.0.0.1:port. Returns 0 or the errno. */
static long tcp(long to) {
    /* Two word stores, so the compiler has no memset to call. */
    unsigned long words[2]; words[0] = 0; words[1] = 0;
    unsigned char *address = (unsigned char *)words;
    address[0] = 2; address[2] = (unsigned char)(to >> 8); address[3] = (unsigned char)to;
    address[4] = 127; address[7] = 1;
    long socket = raw(SOCKET, 2, 1, 0);
    if (socket < 0) return -socket;
    long result = raw(CONNECT, socket, (long)words, 16);
    return result < 0 ? -result : 0;
}
__attribute__((noreturn)) void probe(long *stack) {
    long argc = stack[0]; char **argv = (char **)(stack + 1); char **envp = argv + argc + 1;
    char *next[3]; char byte;
    if (argc == 2) { text(argv[1]); flush(); }
    if (argc == 5) {
        text("declared:"); number(tcp(port(argv[3])));
        text(" other:"); number(tcp(port(argv[4]))); flush();
        if (raw(READ, 0, (long)&byte, 1) != 1) raw(EXIT_GROUP, 91, 0, 0);
        next[0] = argv[2]; next[1] = "sibling"; next[2] = 0;
        long error = raw(EXECVE, (long)argv[2], (long)next, (long)envp);
        text("sibling:"); number(-error); flush();
        next[0] = argv[1]; next[1] = "helper";
        error = raw(EXECVE, (long)argv[1], (long)next, (long)envp);
        text("helper:"); number(-error); flush();
    }
    raw(EXIT_GROUP, 0, 0, 0);
    for (;;) {}
}
