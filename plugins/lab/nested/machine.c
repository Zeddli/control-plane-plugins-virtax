// What runs in the machine that host.c starts: 64 bits, and nothing but this.
// It reads one page, or starts a machine within itself that reads it, just
// after the computer underneath exchanged that page for another. It tells
// host.c all it does through the ports below.
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;

#define PAGE ((volatile u64 *)0x600000) // as in host.c
enum { CASE = 0x20, EXCHANGE = 0x21, READ = 0x22, FAILED = 0x23 };

// Intel's names and numbers for what a processor is told of a machine.
enum {
    EPT_POINTER = 0x201a, LINK = 0x2800, DEBUGCTL = 0x2802,
    PIN_BASED = 0x4000, CPU_BASED = 0x4002, EXCEPTIONS = 0x4004, EXIT = 0x400c, ENTRY = 0x4012, SECONDARY = 0x401e,
    VM_INSTRUCTION_ERROR = 0x4400, EXIT_REASON = 0x4402,
    GUEST_SELECTOR = 0x800, GUEST_LIMIT = 0x4800, GUEST_RIGHTS = 0x4814, GUEST_BASE = 0x6806, // ES CS SS DS FS GS LDTR TR
    GUEST_GDTR_LIMIT = 0x4810, GUEST_IDTR_LIMIT = 0x4812, GUEST_GDTR = 0x6816, GUEST_IDTR = 0x6818,
    GUEST_CR0 = 0x6800, GUEST_CR3 = 0x6802, GUEST_CR4 = 0x6804, GUEST_DR7 = 0x681a, GUEST_RSP = 0x681c, GUEST_RIP = 0x681e, GUEST_RFLAGS = 0x6820,
    HOST_SELECTOR = 0xc00, HOST_TR = 0xc0c,
    HOST_CR0 = 0x6c00, HOST_CR3 = 0x6c02, HOST_CR4 = 0x6c04, HOST_TR_BASE = 0x6c0a, HOST_GDTR = 0x6c0c, HOST_IDTR = 0x6c0e, HOST_RSP = 0x6c14, HOST_RIP = 0x6c16,
};
enum { VMCALL = 18 };

static u64 vmxon_page[512] __attribute__((aligned(4096))), vmcs_page[512] __attribute__((aligned(4096)));
static u64 level4[512] __attribute__((aligned(4096))), level3[512] __attribute__((aligned(4096)));
static u64 level2[512] __attribute__((aligned(4096))), level1[512] __attribute__((aligned(4096)));
static u64 stack_within[512] __attribute__((aligned(4096)));
static u64 pages_within;
static u32 entered;

static void out(u16 port, u32 value) { asm volatile("outl %0, %1" : : "a"(value), "Nd"(port)); }

static u32 in(u16 port)
{
    u32 value;
    asm volatile("inl %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static u64 rdmsr(u32 of)
{
    u32 low, high;
    asm volatile("rdmsr" : "=a"(low), "=d"(high) : "c"(of));
    return low | (u64)high << 32;
}

static void failed(u32 step, u32 why)
{
    for (;;)
        out(FAILED, step << 16 | (why & 0xffff));
}

static void tells(u64 field, u64 value)
{
    u8 refused;
    asm volatile("vmwrite %2, %1; setna %0" : "=qm"(refused) : "r"(field), "r"(value) : "cc");
    if (refused)
        failed(1, field);
}

static u32 told(u64 field)
{
    u64 value;
    asm volatile("vmread %1, %0" : "=r"(value) : "r"(field) : "cc");
    return value;
}

// What the machine within does: it reads the page and says what is there, or
// has the page exchanged. That it says to host.c itself, so that it is the
// machine within that runs when it happens.
extern char reads_within[], exchanges_within[];
asm("reads_within: mov 0x600000, %rax\n vmcall\n"
    "exchanges_within: out %eax, $0x21\n vmcall\n");

// Lets the machine within run from a place on, until it has something to say.
static u32 within(char *from)
{
    u64 said = 0;
    u8 refused;
    tells(GUEST_RIP, (u64)from);
    asm volatile("push %%rbp; push %%rbx; push %%r12; push %%r13; push %%r14; push %%r15\n"
                 "vmwrite %%rsp, %[rsp]\n"
                 "lea 1f(%%rip), %%rcx; vmwrite %%rcx, %[rip]\n"
                 "test %[entered], %[entered]; jnz 2f\n"
                 "vmlaunch; jmp 3f\n"
                 "2: vmresume\n"
                 "3: mov $1, %%ecx; jmp 4f\n"
                 "1: xor %%ecx, %%ecx\n"
                 "4: pop %%r15; pop %%r14; pop %%r13; pop %%r12; pop %%rbx; pop %%rbp"
                 : "+a"(said), "=c"(refused)
                 : [rsp] "d"((u64)HOST_RSP), [rip] "S"((u64)HOST_RIP), [entered] "D"(entered)
                 : "r8", "r9", "r10", "r11", "cc", "memory");
    if (refused)
        failed(2, told(VM_INSTRUCTION_ERROR));
    entered = 1;
    if (told(EXIT_REASON) != VMCALL)
        failed(3, told(EXIT_REASON));
    return said;
}

// Has the processor forget all it knows of where the pages of the machine
// within are.
static void forgets(void)
{
    struct { u64 pages, zero; } of = { pages_within, 0 };
    asm volatile("invept %0, %1" : : "m"(of), "r"(1UL) : "cc", "memory");
}

// Sets up the machine within. Its memory is this one's, at the same places.
static void prepares(void)
{
    struct __attribute__((packed)) { u16 limit; u64 base; } gdt, idt;
    u64 cr0, cr3, cr4, at;
    u8 refused;

    asm volatile("mov %%cr4, %0" : "=r"(cr4));
    asm volatile("mov %0, %%cr4" : : "r"(cr4 | 1 << 13)); // VMXE
    asm volatile("mov %%cr0, %0; mov %%cr3, %1; mov %%cr4, %2" : "=r"(cr0), "=r"(cr3), "=r"(cr4));
    asm volatile("sgdt %0; sidt %1" : "=m"(gdt), "=m"(idt));
    *(u32 *)vmxon_page = *(u32 *)vmcs_page = rdmsr(0x480) & 0x7fffffff;
    at = (u64)vmxon_page;
    asm volatile("vmxon %1; setna %0" : "=qm"(refused) : "m"(at) : "cc");
    if (refused)
        failed(4, 0);
    at = (u64)vmcs_page;
    asm volatile("vmclear %1; vmptrld %1; setna %0" : "=qm"(refused) : "m"(at) : "cc");
    if (refused)
        failed(5, 0);

    // 2 MiB a step, and 4 KiB where the page is that is exchanged.
    level4[0] = (u64)level3 | 7;
    level3[0] = (u64)level2 | 7;
    for (u64 i = 0; i < 512; i++)
        level2[i] = i << 21 | 1 << 7 | 6 << 3 | 7;
    level2[(u64)PAGE >> 21] = (u64)level1 | 7;
    level1[0] = (u64)PAGE | 6 << 3 | 7;
    pages_within = (u64)level4 | 3 << 3 | 6;

    tells(PIN_BASED, (u32)rdmsr(0x48d));
    tells(CPU_BASED, (u32)rdmsr(0x48e) | 1u << 31); // and SECONDARY counts
    tells(SECONDARY, (u32)rdmsr(0x48b) | 1 << 1);   // it has pages of its own: EPT
    tells(EXCEPTIONS, 0xffffffff);
    tells(EXIT, (u32)rdmsr(0x48f) | 1 << 9);        // back to 64 bits
    tells(ENTRY, (u32)rdmsr(0x490) | 1 << 9);       // and into 64 bits
    tells(EPT_POINTER, pages_within);
    tells(LINK, ~0UL);
    tells(DEBUGCTL, 0);

    for (int i = 0; i < 8; i++) {
        int code = i == 1, ldt = i == 6, tr = i == 7;
        tells(GUEST_SELECTOR + 2 * i, tr ? 0x18 : ldt ? 0 : code ? 8 : 16);
        tells(GUEST_LIMIT + 2 * i, tr ? 0x67 : ldt ? 0 : 0xffffffff);
        tells(GUEST_RIGHTS + 2 * i, tr ? 0x8b : ldt ? 0x10000 : code ? 0xa09b : 0xc093);
        tells(GUEST_BASE + 2 * i, tr ? 0x8000 : 0);
        if (i < 6)
            tells(HOST_SELECTOR + 2 * i, code ? 8 : 16);
    }
    tells(GUEST_GDTR_LIMIT, gdt.limit);
    tells(GUEST_IDTR_LIMIT, idt.limit);
    tells(GUEST_GDTR, gdt.base);
    tells(GUEST_IDTR, idt.base);
    tells(GUEST_CR0, cr0);
    tells(GUEST_CR3, cr3);
    tells(GUEST_CR4, cr4);
    tells(GUEST_DR7, 0x400);
    tells(GUEST_RSP, (u64)(stack_within + 512));
    tells(GUEST_RFLAGS, 2);

    tells(HOST_TR, 0x18);
    tells(HOST_CR0, cr0);
    tells(HOST_CR3, cr3);
    tells(HOST_CR4, cr4);
    tells(HOST_TR_BASE, 0x8000);
    tells(HOST_GDTR, gdt.base);
    tells(HOST_IDTR, idt.base);
}

void runs(void)
{
    u32 what = in(CASE);

    if (what)
        prepares();
    for (;;) {
        switch (what) {
        case 0: // no machine within
            out(EXCHANGE, 0);
            out(READ, *PAGE);
            break;
        case 1: // the machine within reads
            out(EXCHANGE, 0);
            out(READ, within(reads_within));
            break;
        case 2: // the same, after this one had the processor forget
            out(EXCHANGE, 0);
            forgets();
            out(READ, within(reads_within));
            break;
        case 3: // this one reads, after an exchange while the one within ran
            within(exchanges_within);
            out(READ, *PAGE);
            break;
        }
    }
}

asm(".globl start\nstart: mov $0x300000, %rsp\n call runs\n");
