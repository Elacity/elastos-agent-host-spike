/* Runs one program of this test on another day, and changes neither the program nor this computer's clock. Only what the
 * program itself hears as the time of day is moved, by a number of seconds. The programs it starts hear the true time.
 *   Mac:    a library in DYLD_INSERT_LIBRARIES, with the seconds in OTHER_DAY.
 *   Linux:  other-day SECONDS PROGRAM [ARGUMENT]...   A release is one static file there, which takes no library, so
 *           this program traces it and changes the answers of the system.
 * Built with -DSHOW it prints the time, so the test can see first that this works on this computer. */
#ifdef SHOW
#include <stdio.h>
#include <time.h>
int main(void) {
    struct timespec now;
    return clock_gettime(CLOCK_REALTIME, &now) || printf("%lld\n", (long long)now.tv_sec) < 0;
}
#elif defined(__APPLE__)
#include <stdlib.h>
#include <sys/time.h>
#include <time.h>
static long long moved;
static int other_clock(clockid_t clock, struct timespec *now) {
    int answer = clock_gettime(clock, now);
    if (!answer && clock == CLOCK_REALTIME) now->tv_sec += moved;
    return answer;
}
static int other_day(struct timeval *now, void *zone) {
    int answer = gettimeofday(now, zone);
    if (!answer && now) now->tv_sec += moved;
    return answer;
}
__attribute__((constructor)) static void begin(void) {
    const char *seconds = getenv("OTHER_DAY");
    moved = seconds ? atoll(seconds) : 0;
    unsetenv("OTHER_DAY");
    unsetenv("DYLD_INSERT_LIBRARIES");
}
__attribute__((used, section("__DATA,__interpose"))) static const struct { const void *new, *old; } changed[] = {
    {(const void *)other_clock, (const void *)clock_gettime}, {(const void *)other_day, (const void *)gettimeofday}};
#else
#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
enum { THREADS = 4096 };
static struct { pid_t id; unsigned long answer; } threads[THREADS]; /* answer: where the time will be written, or 0 */

static int find(pid_t id) { /* its place, a new one when it has none */
    int free = -1;
    for (int n = 0; n < THREADS; n++) {
        if (threads[n].id == id) return n;
        if (!threads[n].id && free < 0) free = n;
    }
    if (free < 0) exit(125);
    threads[free].id = id;
    threads[free].answer = 0;
    return free;
}

/* The system also gives a program a page in which it reads the clock without asking. A program that is not told of the
 * page asks. Its address stands behind the arguments and the settings, on the stack of a program that begins. */
static void hide_the_clock_page(pid_t id) {
    struct user_regs_struct registers;
    struct iovec all = {&registers, sizeof registers};
    if (ptrace(PTRACE_GETREGSET, id, (void *)NT_PRSTATUS, &all)) exit(125);
#ifdef __x86_64__
    unsigned long at = registers.rsp;
#else
    unsigned long at = registers.sp;
#endif
    at += 8 * (ptrace(PTRACE_PEEKDATA, id, (void *)at, 0) + 2);
    while (ptrace(PTRACE_PEEKDATA, id, (void *)at, 0)) at += 8;
    for (at += 8;; at += 16) {
        long kind = ptrace(PTRACE_PEEKDATA, id, (void *)at, 0);
        if (kind == AT_NULL) return;
        if (kind == AT_SYSINFO_EHDR && ptrace(PTRACE_POKEDATA, id, (void *)at, (void *)AT_IGNORE)) exit(125);
    }
}

int main(int count, char **words) {
    if (count < 3) return 125;
    long long moved = atoll(words[1]);
    pid_t program = fork();
    if (!program) {
        if (ptrace(PTRACE_TRACEME, 0, 0, 0)) _exit(125);
        raise(SIGSTOP);
        execv(words[2], words + 2);
        _exit(125);
    }
    int state;
    if (program < 0 || waitpid(program, &state, 0) != program || !WIFSTOPPED(state)) return 125;
    /* Its threads are followed. A program that it starts is not. */
    if (ptrace(PTRACE_SETOPTIONS, program, 0,
               PTRACE_O_TRACESYSGOOD | PTRACE_O_TRACEEXEC | PTRACE_O_TRACECLONE | PTRACE_O_EXITKILL)) return 125;
    find(program);
    ptrace(PTRACE_SYSCALL, program, 0, 0);
    for (;;) {
        pid_t id = waitpid(-1, &state, __WALL);
        if (id < 0) { if (errno == EINTR) continue; return 125; }
        if (WIFEXITED(state) || WIFSIGNALED(state)) {
            if (id != program) { threads[find(id)].id = 0; continue; }
            if (WIFEXITED(state)) return WEXITSTATUS(state);
            signal(WTERMSIG(state), SIG_DFL);
            raise(WTERMSIG(state));
            return 125;
        }
        int known = 0, pass_on = 0, signal_number = WSTOPSIG(state);
        for (int n = 0; n < THREADS; n++) known |= threads[n].id == id;
        int place = find(id);
        if (signal_number == (SIGTRAP | 0x80)) {
            struct __ptrace_syscall_info call;
            if (ptrace(PTRACE_GET_SYSCALL_INFO, id, (void *)sizeof call, &call) <= 0) return 125;
            if (call.op == PTRACE_SYSCALL_INFO_ENTRY) {
                int asks = call.entry.nr == SYS_clock_gettime &&
                           (call.entry.args[0] == CLOCK_REALTIME || call.entry.args[0] == CLOCK_REALTIME_COARSE);
                threads[place].answer = asks ? call.entry.args[1] : 0;
            } else if (call.op == PTRACE_SYSCALL_INFO_EXIT && threads[place].answer) {
                void *at = (void *)threads[place].answer;
                threads[place].answer = 0;
                errno = 0;
                long now = ptrace(PTRACE_PEEKDATA, id, at, 0);
                if (!call.exit.is_error && (errno || ptrace(PTRACE_POKEDATA, id, at, (void *)(long)(now + moved)))) return 125;
            }
        } else if (state >> 8 == (SIGTRAP | PTRACE_EVENT_EXEC << 8)) {
            hide_the_clock_page(id);
        } else if (state >> 16 == 0 && (known || signal_number != SIGSTOP)) { /* a new thread begins with a stop of ours */
            pass_on = signal_number;
        }
        ptrace(PTRACE_SYSCALL, id, 0, (void *)(long)pass_on);
    }
}
#endif
