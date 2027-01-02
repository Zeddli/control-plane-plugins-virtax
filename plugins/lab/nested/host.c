// Starts a machine with machine.c in it, and exchanges one page of its memory
// for another, over and over. Linux does so by itself with the pages of any
// program: when it moves them together, joins small ones to a large one, or
// wrote them out to a disk. Each time the machine says what it then reads
// there. That has to be what the new page has.
//
// usage: host MACHINE CASE TIMES
//   CASE   0 to 3, as in machine.c
//
// Prints how many times the machine read the page that was there before.
#define _GNU_SOURCE
#include <elf.h>
#include <err.h>
#include <fcntl.h>
#include <linux/kvm.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

enum { MEMORY = 0x400000, PAGE = 0x600000, SIZE = 4096 }; // as in machine.c
enum { CASE = 0x20, EXCHANGE = 0x21, READ = 0x22, FAILED = 0x23 };

static int asks(int whom, unsigned long what, void *with, const char *name)
{
    int answer = ioctl(whom, what, with);
    if (answer < 0)
        err(2, "%s", name);
    return answer;
}

// Reads a program into the machine's memory, and says where it begins.
static uint64_t loads(const char *path, uint8_t *memory)
{
    static uint8_t file[1 << 20];
    int from = open(path, O_RDONLY);
    if (from < 0 || read(from, file, sizeof file) <= 0)
        err(2, "%s", path);
    Elf64_Ehdr *program = (void *)file;
    Elf64_Phdr *part = (void *)(file + program->e_phoff);
    for (int i = 0; i < program->e_phnum; i++)
        if (part[i].p_type == PT_LOAD && part[i].p_filesz)
            memcpy(memory + part[i].p_paddr, file + part[i].p_offset, part[i].p_filesz);
    return program->e_entry;
}

int main(int count, char **given)
{
    if (count != 4)
        errx(2, "usage: host MACHINE CASE TIMES");
    uint32_t times = atoi(given[3]), has = 0, read_it = 0, old = 0;

    // One page for each exchange, all in one file, and each has its number in
    // it. All of them stay: only which one the machine has at PAGE changes.
    int file = memfd_create("pages", 0);
    for (uint32_t i = 0; i <= times; i++)
        if (pwrite(file, &i, sizeof i, (off_t)i * SIZE) != sizeof i)
            err(2, "a page for each exchange");
    uint8_t *memory = mmap(NULL, MEMORY, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    uint8_t *page = mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    if (memory == MAP_FAILED || page == MAP_FAILED)
        err(2, "memory");

    int kvm = open("/dev/kvm", O_RDWR | O_CLOEXEC);
    if (kvm < 0)
        err(2, "/dev/kvm");
    int machine = asks(kvm, KVM_CREATE_VM, 0, "a machine");
    asks(machine, KVM_SET_TSS_ADDR, (void *)0xfffbd000, "a machine's place for its state");
    struct kvm_userspace_memory_region parts[] = {
        { .slot = 0, .guest_phys_addr = 0, .memory_size = MEMORY, .userspace_addr = (uint64_t)memory },
        { .slot = 1, .guest_phys_addr = PAGE, .memory_size = SIZE, .userspace_addr = (uint64_t)page },
    };
    asks(machine, KVM_SET_USER_MEMORY_REGION, &parts[0], "a machine's memory");
    asks(machine, KVM_SET_USER_MEMORY_REGION, &parts[1], "a machine's page");

    // Where its own tables say its pages are: each at its own place.
    uint64_t *level4 = (void *)(memory + 0x1000), *level3 = (void *)(memory + 0x2000), *level2 = (void *)(memory + 0x3000);
    level4[0] = 0x2000 | 3;
    level3[0] = 0x3000 | 3;
    for (uint64_t i = 0; i < 512; i++)
        level2[i] = i << 21 | 0x83;

    int cpu = asks(machine, KVM_CREATE_VCPU, 0, "a processor");
    struct { struct kvm_cpuid2 head; struct kvm_cpuid_entry2 entries[256]; } able = { .head.nent = 256 };
    asks(kvm, KVM_GET_SUPPORTED_CPUID, &able, "what processors can do here");
    asks(cpu, KVM_SET_CPUID2, &able, "what the processor can do");
    // It may start machines of its own.
    struct { struct kvm_msrs head; struct kvm_msr_entry entries[1]; } may = { .head.nmsrs = 1, .entries = {{ .index = 0x3a, .data = 5 }} };
    if (atoi(given[2]) && asks(cpu, KVM_SET_MSRS, &may, "a machine within") != 1)
        errx(2, "no machine can have one within it here: it needs an Intel processor, and kvm_intel's nested");

    struct kvm_sregs state;
    asks(cpu, KVM_GET_SREGS, &state, "the processor's state");
    state.cs = (struct kvm_segment){ .selector = 8, .type = 11, .s = 1, .present = 1, .l = 1, .g = 1, .limit = 0xffffffff };
    state.ds = (struct kvm_segment){ .selector = 16, .type = 3, .s = 1, .present = 1, .db = 1, .g = 1, .limit = 0xffffffff };
    state.es = state.ss = state.fs = state.gs = state.ds;
    state.tr = (struct kvm_segment){ .selector = 0x18, .type = 11, .present = 1, .limit = 0x67, .base = 0x8000 };
    state.ldt = (struct kvm_segment){ .unusable = 1 };
    state.gdt = (struct kvm_dtable){ .base = 0x9000, .limit = 0x27 };
    state.idt = (struct kvm_dtable){ .base = 0xa000, .limit = 0xfff };
    state.cr0 = 0x80000033;
    state.cr3 = 0x1000;
    state.cr4 = 0x20;
    state.efer = 0x500;
    asks(cpu, KVM_SET_SREGS, &state, "the processor's state");
    struct kvm_regs begins = { .rip = loads(given[1], memory), .rflags = 2 };
    asks(cpu, KVM_SET_REGS, &begins, "where it begins");
    struct kvm_run *run = mmap(NULL, asks(kvm, KVM_GET_VCPU_MMAP_SIZE, 0, "a processor's page"), PROT_READ | PROT_WRITE, MAP_SHARED, cpu, 0);
    if (run == MAP_FAILED)
        err(2, "a processor's page");

    while (read_it < times) {
        asks(cpu, KVM_RUN, 0, "running it");
        if (run->exit_reason != KVM_EXIT_IO)
            errx(2, "the machine ended, for reason %u", run->exit_reason);
        uint32_t *said = (void *)((uint8_t *)run + run->io.data_offset);
        switch (run->io.port) {
        case CASE:
            *said = atoi(given[2]);
            break;
        case EXCHANGE:
            has++;
            if (mmap(page, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, file, (off_t)has * SIZE) != page)
                err(2, "the exchange");
            break;
        case READ:
            old += *said != has;
            read_it++;
            break;
        case FAILED:
            errx(2, "the machine came to step %u, and failed with %u", *said >> 16, *said & 0xffff);
        }
    }
    printf("%u\n", old);
    return 0;
}
