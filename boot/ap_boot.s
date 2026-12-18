; SPDX-License-Identifier: GPL-3.0-or-later
; Copyright (C) 2026 Harsh Nikarsa
; AP startup trampoline. An application processor comes out of INIT in 16-bit real mode

%define DEST_BASE       0x8000          ; the copy destination, fixed
%define PARAM_OFF       (ap_boot_params - ap_boot_start)
%define KBASE           0xFFFFFFFF80000000

section .apboot progbits write exec align=16

global ap_boot_start
global ap_boot_end
global ap_boot_params
global ap_boot_pml4

ap_boot_start:

; 16-bit real mode entry. SIPI lands here with CS = 0x08
bits 16
    cli
    cld
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor sp, sp

    ; Real-mode `cs:` computes CS base (0x8000) + offset
    lgdt [cs: ap_boot_gdt_desc - ap_boot_start]

    mov eax, cr0
    or  eax, 1                          ; CR0.PE
    mov cr0, eax

    ; The 32-bit hop needs a *compat* descriptor: 0x08 carries L=1
    jmp 0x18: .pm - ap_boot_start + DEST_BASE

; 32-bit protected mode: PAE, paging, long mode.
bits 32
.pm:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax

    mov eax, cr4
    or  eax, (1 << 5) | (1 << 4)        ; PAE | PSE
    mov cr4, eax

    mov eax, DEST_BASE + 0x1000
    mov cr3, eax                        ; the blob's own tables

    mov ecx, 0xC0000080                 ; IA32_EFER
    rdmsr
    or  eax, (1 << 8) | (1 << 11)       ; LME | NXE: the kernel root's
    wrmsr                               ; mappings use NX; with NXE clear
                                        ; those entries read as reserved and page walks #PF (err=0x8).

    mov eax, cr0
    or  eax, (1 << 31) | (1 << 16)      ; PG | WP
    mov cr0, eax

    jmp 0x08: .lm - ap_boot_start + DEST_BASE

; 64-bit long mode, still in the blob's own address space
bits 64
.lm:
    mov ax, 0x10
    mov fs, ax
    mov gs, ax

    ; CR0/CR4 state the kernel expects the CPU to hold.
    mov rax, cr0
    and eax, ~(1 << 3)                  ; clear TS
    or  eax, (1 << 1)                   ; set MP
    mov cr0, rax
    mov rax, cr4
    or  eax, (1 << 9) | (1 << 10)       ; OSFXSR | OSXMMEXCPT
    mov cr4, rax

    ; This CPU's APIC id
    mov eax, 1
    cpuid
    shr ebx, 24
    mov r11d, ebx                       ; r11d = APIC id

    ; Halt on a bad id rather than compute off into unrelated memory
    mov eax, 8
    cmp r11d, eax
    jb  .known_cpu
.halt_forever:
    cli
    hlt
    jmp .halt_forever
.known_cpu:

    ; Idle stack: param[2] + (id + 1) * param[3].
    mov rax, DEST_BASE + PARAM_OFF + 16 ; param 2 address
    mov rax, [rax]
    mov rcx, DEST_BASE + PARAM_OFF + 24 ; param 3 address
    mov rcx, [rcx]
    lea rdx, [r11 + 1]
    imul rcx, rdx
    add rax, rcx
    mov rsp, rax
    xor ebp, ebp

    mov edi, r11d                       ; ap_entry(apic_id)
    push rbp                            ; rsp % 16 == 8: SysV call-entry alignment

    ; Switch CR3 to the kernel root. RIP must be at the blob's higher-half alias by then
    mov rax, DEST_BASE + PARAM_OFF + 0  ; param 0: kernel CR3
    mov rax, [rax]
    mov rdx, DEST_BASE + PARAM_OFF + 8  ; param 1: ap_entry
    mov rdx, [rdx]

    ; rsi = continuation at the higher-half alias.
    lea rsi, [rel .kernel_side]
    movabs rcx, KBASE                   ; lea yields the copy's own linear,
    add rsi, rcx                        ; add KBASE for its higher-half alias

    ; `mov cr3` invalidates the identity window on the very next instruction fetch
    lea rbx, [rel .switch_pt]
    add rbx, rcx                        ; same alias arithmetic as rsi
    jmp rbx

.switch_pt:                             ; executing in the alias, blob CR3
    mov cr3, rax                        ; kernel root becomes live
    jmp rsi                             ; fetch at the alias, now via kernel CR3

.kernel_side:                           ; executing with the kernel CR3 now
    jmp rdx                             ; into ap_entry(apic_id)

; Parameter block, patched by smp::startup::prepare before the blob is copied
align 0x400
ap_boot_params:
    dq 0                                ; 0: kernel CR3
    dq 0                                ; 1: ap_entry (higher-half)
    dq 0                                ; 2: idle-stack base (higher-half)
    dq 0                                ; 3: idle-stack size

    align 0x1000
ap_boot_pml4:
; PML4. Slot 0 identity-maps the first GiB
pml4:
    dq pdpt - ap_boot_start + DEST_BASE | 0x03
    dq 0
    times 509 dq 0
    dq pdpt - ap_boot_start + DEST_BASE | 0x03  ; slot 511

align 0x1000
; PDPT. Entries 0 and 510 are 2 MiB-page directories (first GiB twice over).
pdpt:
    dq pd_ident - ap_boot_start + DEST_BASE | 0x03
    times 509 dq 0
    dq pd_kern - ap_boot_start + DEST_BASE | 0x03  ; slot 510 -> KBASE window
    dq 0

    align 0x1000
pd_ident:
%assign i 0
%rep 512
    dq (i << 21) | 0x83                 ; present | writable | 2 MiB page
 %assign i i+1
%endrep

    align 0x1000
pd_kern:
%assign j 0
%rep 512
    dq (j << 21) | 0x83
 %assign j j+1
%endrep

; Minimal 32/64-compatible GDT (used while paging comes up).

align 8
ap_boot_gdt:
    dq 0
    dq 0x00AF9A000000FFFF               ; 0x08 long-mode code: L=1, D=0
    dq 0x00CF92000000FFFF               ; 0x10 data: written/read/expand-up
    dq 0x00CF9A000000FFFF               ; 0x18 compat code: D=1, L=0
ap_boot_gdt_end:

ap_boot_gdt_desc:
    dw ap_boot_gdt_end - ap_boot_gdt - 1
    dd ap_boot_gdt - ap_boot_start + DEST_BASE

ap_boot_end:

section .note.GNU-stack noalloc noexec nowrite progbits
