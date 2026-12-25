/* No libc startup calls: the frozen engine syscall contract is the test input. */
#if defined(__x86_64__)
#define PPOLL 271
#define READ 0
#define WRITE 1
#define CLOSE 3
#define OPENAT 257
#define EXIT 231
#define SOCKET 41
#define BIND 49
#define CONNECT 42
#define SENDTO 44
#define SOCKETPAIR 53
#define LISTEN 50
#define ACCEPT4 288
#define EXECVE 59
#define KILL 62
#define WAITID 247
#define GETCWD 79
#define PRLIMIT64 302
#define FUTEX 202
static long raw(long n, long a, long b, long c, long d) {
    register long r10 __asm__("r10") = d;
    __asm__ volatile("syscall" : "+a"(n) : "D"(a), "S"(b), "d"(c), "r"(r10) : "rcx", "r11", "memory");
    return n;
}
__asm__(".text\n.global _start\n_start:\nmov %rsp, %rdi\nandq $-16, %rsp\ncall probe\nud2\n");
#elif defined(__aarch64__)
#define PPOLL 73
#define READ 63
#define WRITE 64
#define CLOSE 57
#define OPENAT 56
#define EXIT 94
#define SOCKET 198
#define BIND 200
#define CONNECT 203
#define SENDTO 206
#define SOCKETPAIR 199
#define LISTEN 201
#define ACCEPT4 242
#define EXECVE 221
#define KILL 129
#define WAITID 95
#define GETCWD 17
#define PRLIMIT64 261
#define FUTEX 98
static long raw(long n, long a, long b, long c, long d) {
    register long x8 __asm__("x8") = n, x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b, x2 __asm__("x2") = c, x3 __asm__("x3") = d;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2), "r"(x3) : "memory", "cc");
    return x0;
}
__asm__(".text\n.global _start\n_start:\nmov x0, sp\nbl probe\nbrk #0\n");
#endif
#define RLIMIT_CORE 4
struct rlimit64 { unsigned long rlim_cur; unsigned long rlim_max; };
/* The clone child uses only raw instructions on its own stack and exits its
 * thread. A successful process clone is reaped before the probe reports failure. */
__attribute__((noreturn)) static void finish(int code);
volatile long thread_done;
static char thread_stack[16384] __attribute__((aligned(16)));
#if defined(__x86_64__)
#define CLONE 56
__asm__(".text\n.global start_thread\nstart_thread:\nmov %rdi,%rsi\nmov $0x10f00,%rdi\nmov $56,%rax\nsyscall\ntest %rax,%rax\njnz 1f\nmovq $1,thread_done(%rip)\nmov $60,%rax\nxor %rdi,%rdi\nsyscall\nud2\n1: ret\n");
#else
#define CLONE 220
__asm__(".text\n.global start_thread\nstart_thread:\nmov x1,x0\nmov x0,#0xf00\nmovk x0,#1,lsl #16\nmov x8,#220\nsvc #0\ncbnz x0,1f\nadrp x1,thread_done\nadd x1,x1,:lo12:thread_done\nmov x2,#1\nstr x2,[x1]\nmov x0,#0\nmov x8,#93\nsvc #0\nbrk #0\n1: ret\n");
#endif
extern long start_thread(void *stack);
static int refused_process(long result) {
    if (result == 0) finish(0);
    if (result > 0) { char info[256]; raw(WAITID,1,result,(long)info,4); return 0; }
    return result == -13 || result == -1;
}
static int process_creation_probe(void) {
    int pass=1;
#if defined(__x86_64__)
    pass &= refused_process(raw(57,0,0,0,0));
    pass &= refused_process(raw(58,0,0,0,0));
#endif
    pass &= refused_process(raw(CLONE,0x4111,0,0,0));
    pass &= refused_process(raw(CLONE,17,0,0,0));
    pass &= refused_process(raw(CLONE,0x10000011,0,0,0));
    pass &= raw(435,0,0,0,0)==-38;
    thread_done=0;
    if (start_thread(thread_stack+sizeof thread_stack)<0) return 0;
    for(long i=0;i<100000000 && !thread_done;i++) __asm__ volatile("" ::: "memory");
    return pass && thread_done;
}
static int length(const char *s) { int n=0; while (s[n]) n++; return n; }
static int equal(const char *a,const char *b) { while (*a && *a==*b) {a++;b++;} return *a==*b; }
__attribute__((noreturn)) static void finish(int code) { raw(EXIT,code,0,0,0); for (;;) {} }
static const char *argument(int argc,char **argv,const char *key) {
    for (int i=1;i+1<argc;i++) if(equal(argv[i],key)) return argv[i+1];
    finish(81);
}
static int denied(long result) { return result==-13 || result==-1; }
static int denied_file(const char *path) {
    long fd=raw(OPENAT,-100,(long)path,0,0);
    if(fd>=0) raw(CLOSE,fd,0,0,0);
    return denied(fd);
}
static int denied_domain(int domain) {
    long fd=raw(SOCKET,domain,domain==16?3:1,0,0);
    if(fd>=0) raw(CLOSE,fd,0,0,0);
    /* Require the socket syscall itself to refuse, independently of Landlock. */
    return denied(fd);
}
struct address { unsigned short family; char path[108]; };
static struct address address(const char *path) {
    struct address result={0}; result.family=1;
    if(length(path)>=108) finish(84);
    for(int i=0;path[i];i++) result.path[i]=path[i];
    return result;
}
static char body[768],reply[1280],cwd_buf[128];
static int append(char *out,int n,const char *s) { while(*s) out[n++]=*s++; return n; }
static int number(char *out,int n,unsigned long value) {
    char digits[24]; int count=0;
    do { digits[count++]='0'+value%10;value/=10; } while(value);
    while(count) out[n++]=digits[--count];
    return n;
}
/* Report getcwd and prlimit64(0, RLIMIT_CORE, NULL, &old). The frozen engine
 * filter may refuse either call with EACCES; the Rust parent then proves the
 * values through /proc/<pid>/cwd and /proc/<pid>/limits instead. */
static void process_limits(char **cwd_out, unsigned long *soft, unsigned long *hard) {
    long got = raw(GETCWD, (long)cwd_buf, (long)sizeof cwd_buf, 0, 0);
    *cwd_out = got > 0 ? cwd_buf : (char *)"";
    struct rlimit64 core = {1, 1};
    if (raw(PRLIMIT64, 0, RLIMIT_CORE, 0, (long)&core) >= 0) {
        *soft = core.rlim_cur;
        *hard = core.rlim_max;
    } else {
        *soft = 1;
        *hard = 1;
    }
}
static long send_message(long fd, long bytes, long count, long flags, long dest, long len) {
#if defined(__x86_64__)
    register long n __asm__("rax")=SENDTO, a __asm__("rdi")=fd, b __asm__("rsi")=bytes, c __asm__("rdx")=count;
    register long d __asm__("r10")=flags, e __asm__("r8")=dest, f __asm__("r9")=len;
    __asm__ volatile("syscall" : "+a"(n) : "r"(a), "r"(b), "r"(c), "r"(d), "r"(e), "r"(f) : "rcx", "r11", "memory");
    return n;
#else
    register long n __asm__("x8")=SENDTO, a __asm__("x0")=fd, b __asm__("x1")=bytes, c __asm__("x2")=count;
    register long d __asm__("x3")=flags, e __asm__("x4")=dest, f __asm__("x5")=len;
    __asm__ volatile("svc 0" : "+r"(a) : "r"(n), "r"(b), "r"(c), "r"(d), "r"(e), "r"(f) : "memory");
    return a;
#endif
}
__attribute__((noreturn)) void probe(long *stack) {
#ifdef ENGINE_START_WITNESS
    const char *witness = ENGINE_START_WITNESS;
    raw(WRITE, 1, (long)witness, length(witness), 0);
#endif
    int argc=stack[0]; char **argv=(char **)(stack+1);
    if(argc==2 && equal(argv[1],"--creation")) {
        char out[32];int n=append(out,0,"creation:");n=number(out,n,process_creation_probe());out[n++]='\n';
        raw(WRITE,1,(long)out,n,0);char ack;raw(READ,0,(long)&ack,1,0);finish(0);
    }
    if(argc==5 && equal(argv[1],"--authority")) {
        int pid=0;for(const char *p=argv[4];*p;p++) pid=pid*10+*p-'0';
        char *args[]={argv[2],0};char *env[]={0};char info[256];
        int bits=denied(raw(EXECVE,(long)argv[2],(long)args,(long)env,0));
        bits|=denied_file(argv[3])<<1;
        bits|=denied(raw(KILL,pid,0,0,0))<<2;
        bits|=denied(raw(WAITID,1,pid,(long)info,5))<<3;
        char output[32];int n=append(output,0,"authority:");n=number(output,n,bits);output[n++]='\n';
        raw(WRITE,1,(long)output,n,0);char ack;raw(READ,0,(long)&ack,1,0);finish(0);
    }
    const char *weight=argument(argc,argv,"-m"), *path=argument(argc,argv,"--host"), *alias=argument(argc,argv,"--alias");
    long fd=raw(OPENAT,-100,(long)weight,0,0); if(fd<0) finish(82); raw(CLOSE,fd,0,0,0);
    int probes=1|(denied_file(JOURNAL)<<1)|(denied_file(OTHER_WEIGHT)<<2);
    long other=raw(SOCKET,1,1,0,0); struct address denied_bind=address(OTHER_BIND);
    probes|=denied(raw(BIND,other,(long)&denied_bind,sizeof denied_bind,0))<<3;
    struct address outside_connect=address(OUTSIDE_CONNECT);
    probes|=denied(raw(CONNECT,other,(long)&outside_connect,sizeof outside_connect,0))<<7;
    probes|=(denied(send_message(other,0,0,0,(long)&denied_bind,sizeof denied_bind)) && denied(send_message(other,0,0,0,0,1L<<32)) && denied(send_message(other,0,0,0,1L<<32,0)))<<8;
    int pair[2]; probes|=denied(raw(SOCKETPAIR,1,1,0,(long)pair))<<9;
    raw(CLOSE,other,0,0,0);
    probes|=denied_domain(2)<<4; probes|=denied_domain(10)<<5; probes|=denied_domain(16)<<6;
    /* Abstract names belong to the network namespace: Landlock and the bind
     * rule do not reach them. Hold a listener named after the alias for the
     * host to try, and try the host's "<alias>-out" listener from here. */
    struct address inside={0}, outward={0}; inside.family=outward.family=1;
    int named=length(alias); if(named>90) finish(88);
    for(int i=0;alias[i];i++) { inside.path[1+i]=alias[i]; outward.path[1+i]=alias[i]; }
    outward.path[1+named]='-'; outward.path[2+named]='o'; outward.path[3+named]='u'; outward.path[4+named]='t';
    long abstract=raw(SOCKET,1,1,0,0), outbound=raw(SOCKET,1,1,0,0);
    long reached=raw(CONNECT,outbound,(long)&outward,3+named+4,0);
    probes|=(reached==-13 || reached==-1 || reached==-111)<<10;
    raw(CLOSE,outbound,0,0,0);
    probes|=(raw(BIND,abstract,(long)&inside,3+named,0)==0 && raw(LISTEN,abstract,1,0,0)==0)<<11;
    long server=raw(SOCKET,1,1,0,0); if(server<0) finish(83);
    struct address own=address(path);
#ifdef COLD_HOLD
    char gate;
    long received;
    do { received=raw(READ,0,(long)&gate,1,0); } while(received==-4);
    if(received<=0) finish(88);
#elif defined(COLD_DELAY_MS)
    long cold_delay[2]={COLD_DELAY_MS/1000,(COLD_DELAY_MS%1000)*1000000};
    raw(PPOLL,0,0,(long)cold_delay,0);
#endif
    if(raw(BIND,server,(long)&own,sizeof own,0)<0 || raw(LISTEN,server,16,0,0)<0) finish(85);
    int exit_on_probe=0, slow_on_probe=0, wrong_alias=0; long waited=0;
    for(;;) {
        long client=raw(ACCEPT4,server,0,0,0); if(client<0) finish(86);
        char request[8192]; int size=0;
        while(size<8191) {
            if(raw(READ,client,(long)&request[size],1,0)!=1) break;
            size++;
            if(size>=4 && request[size-4]=='\r' && request[size-3]=='\n' && request[size-2]=='\r' && request[size-1]=='\n') break;
        }
        /* Identity-only connections send no request. Keep the server ready. */
        if(!size) { raw(CLOSE,client,0,0,0); continue; }
        if(request[0]=='G' && exit_on_probe) finish(0);
        if(request[0]=='G' && slow_on_probe) { long delay[2]={0,700000000}; raw(PPOLL,0,0,(long)delay,0); slow_on_probe=0; }
        if(size>6 && request[0]=='P' && request[6]=='s') slow_on_probe=1;
        if(size>6 && request[0]=='P' && request[6]=='w') wrong_alias=1;
        if(size>6 && request[0]=='P' && request[6]=='e') exit_on_probe=1;
        if(request[0]=='P') { char byte; for(int i=0;i<2;i++) if(raw(READ,client,(long)&byte,1,0)!=1) finish(87); }
        /* One wait with a time limit that nobody ends: an idle server sits in such a wait. */
        if(size>6 && request[0]=='P' && request[6]=='t') { int word=0; long limit[2]={30,0}; waited=raw(FUTEX,(long)&word,128,0,(long)limit); }
        char *cwd_value; unsigned long core_soft, core_hard;
        process_limits(&cwd_value, &core_soft, &core_hard);
        int n=append(body,0,"{\"data\":[{\"id\":\"");n=append(body,n,wrong_alias ? "wrong-alias" : alias);n=append(body,n,"\"}],\"answer\":\"answer\",\"probes\":");n=number(body,n,probes);n=append(body,n,",\"creation\":");n=number(body,n,process_creation_probe());n=append(body,n,",\"cwd\":\"");n=append(body,n,cwd_value);n=append(body,n,"\",\"core_soft\":");n=number(body,n,core_soft);n=append(body,n,",\"core_hard\":");n=number(body,n,core_hard);n=append(body,n,",\"waited\":");n=number(body,n,-waited);n=append(body,n,"}");body[n]=0;
        int r=append(reply,0,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ");r=number(reply,r,n);r=append(reply,r,"\r\nConnection: close\r\n\r\n");r=append(reply,r,body);
        send_message(client,(long)reply,r,0x4000,0,0);raw(CLOSE,client,0,0,0);
    }
}
