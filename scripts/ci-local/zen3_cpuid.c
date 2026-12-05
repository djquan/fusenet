// LD_PRELOAD shim: makes CPUID report a CPU without AVX-512, GFNI or AVX-VNNI (a GitHub
// ubuntu-latest runner, AMD EPYC Zen 3), so runtime dispatch picks the tiers CI runs.
// Needs a CPU with CPUID faulting (`cpuid_fault` in /proc/cpuinfo). The setting is per thread,
// inherited by threads made after it, and reset by exec, which LD_PRELOAD re-applies. Rust's
// std leaves a SIGSEGV handler it finds in place, so under the shim a stack overflow is a plain
// SIGSEGV rather than std's message.
#define _GNU_SOURCE
#include <asm/prctl.h>
#include <signal.h>
#include <stdint.h>
#include <string.h>
#include <sys/syscall.h>
#include <ucontext.h>
#include <unistd.h>

static void set_faulting(int on) { syscall(SYS_arch_prctl, ARCH_SET_CPUID, on ? 0 : 1); }

static void on_segv(int sig, siginfo_t *info, void *ctx) {
    (void)info;
    ucontext_t *uc = ctx;
    greg_t *r = uc->uc_mcontext.gregs;
    const uint8_t *ip = (const uint8_t *)r[REG_RIP];
    if (ip[0] != 0x0f || ip[1] != 0xa2) {
        signal(sig, SIG_DFL);
        return;
    }
    uint32_t leaf = (uint32_t)r[REG_RAX], sub = (uint32_t)r[REG_RCX];
    uint32_t a, b, c, d;
    set_faulting(0);
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "a"(leaf), "c"(sub));
    set_faulting(1);
    if (leaf == 7 && sub == 0) {
        // EBX: avx512f, dq, ifma, cd, bw, vl.
        b &= ~((1u << 16) | (1u << 17) | (1u << 21) | (1u << 28) | (1u << 30) | (1u << 31));
        // ECX: avx512vbmi, vbmi2, gfni, vnni, bitalg, vpopcntdq.
        c &= ~((1u << 1) | (1u << 6) | (1u << 8) | (1u << 11) | (1u << 12) | (1u << 14));
        // EDX: avx512_vp2intersect, avx512fp16.
        d &= ~((1u << 8) | (1u << 23));
    } else if (leaf == 7 && sub == 1) {
        // EAX: avx_vnni, avx512_bf16.
        a &= ~((1u << 4) | (1u << 5));
    }
    r[REG_RAX] = a;
    r[REG_RBX] = b;
    r[REG_RCX] = c;
    r[REG_RDX] = d;
    r[REG_RIP] += 2;
}

__attribute__((constructor)) static void install(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_segv;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, 0);
    set_faulting(1);
}
