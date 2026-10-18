; SPDX-License-Identifier: GPL-3.0-or-later
; Copyright (C) 2026 Harsh Nikarsa
;
; AP startup trampoline.
;
; An application processor comes out of INIT in 16-bit real mode with paging
; off at the address the SIPI named: CS = SIPI vector, IP = 0. This code is
; linked into the kernel as the `.apboot` section, copied once at boot to
; physical 0x8000 (SIPI vector 8), and entered there by cores that have never
; executed a byte of the kernel.
;
; The blob is five pages laid out by hand:
;
;   +0x0000  real-mode entry + 64-bit path + parameter block
;   +0x1000  PML4
;   +0x2000  PDPT
;   +0x3000  page directory: identity map (first GiB, 2 MiB pages)
;   +0x4000  page directory: higher-half alias of the first GiB
;
; Two things make this file different from boot/boot.s, and both are worth
; naming. First, it must run with the kernel CR3 live *and* with RIP at a low
; linear address, and the kernel address space deliberately has no identity
; map -- so the switch happens while executing at the blob's higher-half alias
; (a linear address the blob's own tables map) rather than in place: the
; instruction after `mov cr3` would otherwise fault on fetch. Second, the
; parameter block (kernel CR3, entry point, idle stacks) is patched by the BSP
; into the *linked* blob -- which travels along inside the copy -- so reading
; parameters only ever means reading the destination copy at its fixed base.
;
; The AP is not able to reach anything else in memory at this point, which is
; exactly the point. Every value it needs except the parameters is either an
; assembled-in constant or read from hardware.

%define DEST_BASE       0x8000          ; the copy destination, fixed
%define PARAM_OFF       (ap_boot_params - ap_boot_start)
%define KBASE           0xFFFFFFFF80000000

section .apboot progbits write exec align=16

global ap_boot_start
global ap_boot_end
global ap_boot_params
global ap_boot_pml4

ap_boot_start:

; ---------------------------------------------------------------------------
; 16-bit real mode entry. SIPI lands here with CS = 0x08, IP = 0.
; ap_boot_params deliberately sits further up the page, never at offset 0:
; the entry point and the parameter block must not overlap, or the patched
; parameter values are the first instructions the AP executes.
; ---------------------------------------------------------------------------
bits 16
    cli
    cld
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor sp, sp

    ; Real-mode `cs:` computes CS base (0x8000) + offset, so the offset here
    ; is the plain in-blob displacement -- adding DEST_BASE would read at
    ; twice the address and lgdt garbage (observed: #GP 0x18 at the very
    ; next far jump, GDT base 0x00e00000 limit 0 from phys 0x15018).
    lgdt [cs: ap_boot_gdt_desc - ap_boot_start]

    mov eax, cr0
    or  eax, 1                          ; CR0.PE
    mov cr0, eax

    ; The 32-bit hop needs a *compat* descriptor: 0x08 carries L=1, and a far
    ; jump into an L=1 code segment while EFER.LMA is still 0 is #GP (the
    ; long-mode code-segment load is only valid once LMA is set below).
    jmp 0x18: .pm - ap_boot_start + DEST_BASE

; ---------------------------------------------------------------------------
; 32-bit protected mode: PAE, paging, long mode.
; ---------------------------------------------------------------------------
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
                                        ; those entries read as reserved
                                        ; and page walks #PF (err=0x8).

    mov eax, cr0
    or  eax, (1 << 31) | (1 << 16)      ; PG | WP
    mov cr0, eax

    jmp 0x08: .lm - ap_boot_start + DEST_BASE

; ---------------------------------------------------------------------------
; 64-bit long mode, still in the blob's own address space: first GiB
; identity-mapped plus its higher-half alias. The live kernel CR3 (and the
; kernel entry point) both come from the parameter block.
; ---------------------------------------------------------------------------
bits 64
.lm:
    mov ax, 0x10
    mov fs, ax
    mov gs, ax

    ; CR0/CR4 state the kernel expects the CPU to hold. From INIT the AP has
    ; CR0.TS set, which raises #NM -- a "device not available" die() -- on the
    ; first SSE instruction in kernel code; and CR4.OSFXSR clear, which makes
    ; vector instructions in the scheduler fault before any task runs. Set
    ; what boot/boot.s gave the boot processor.
    mov rax, cr0
    and eax, ~(1 << 3)                  ; clear TS
    or  eax, (1 << 1)                   ; set MP
    mov cr0, rax
    mov rax, cr4
    or  eax, (1 << 9) | (1 << 10)       ; OSFXSR | OSXMMEXCPT
    mov cr4, rax

    ; This CPU's APIC id, from CPUID (initial APIC id) — the same value the
    ; BSP read out of the MADT and verified before waking this core. Do not
    ; read the LAPIC ID register here: its MMIO window sits at 0xFE000000,
    ; beyond the first GiB this blob's tables identity-map -- the read
    ; #PFs (observed at CR2=0xFEE00020).
    mov eax, 1
    cpuid
    shr ebx, 24
    mov r11d, ebx                       ; r11d = APIC id

    ; Halt on a bad id rather than compute off into unrelated memory: the
    ; BSP verified every id it woke against the MADT, so this can only mean
    ; hardware lied. The idle-stack region the BSP handed over has exactly
    ; MAX_CPUS slots.
    mov eax, 8
    cmp r11d, eax
    jb  .known_cpu
.halt_forever:
    cli
    hlt
    jmp .halt_forever
.known_cpu:

    ; Idle stack: param[2] + (id + 1) * param[3]. Stack tops stay aligned:
    ; the region is one aligned size per core.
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

    ; Switch CR3 to the kernel root. RIP must be at the blob's higher-half
    ; alias by then, so capture the continuation image first, run the switch
    ; last, and let the kernel's physical map cover the next fetch.
    mov rax, DEST_BASE + PARAM_OFF + 0  ; param 0: kernel CR3
    mov rax, [rax]
    mov rdx, DEST_BASE + PARAM_OFF + 8  ; param 1: ap_entry
    mov rdx, [rdx]

    ; rsi = continuation at the higher-half alias. The kernel maps the first
    ; GiB at KBASE (the physical map is the same window as the kernel image),
    ; so after the switch the bytes under RIP are the ones just read.
    lea rsi, [rel .kernel_side]
    movabs rcx, KBASE                   ; lea yields the copy's own linear,
    add rsi, rcx                        ; add KBASE for its higher-half alias

    ; `mov cr3` invalidates the identity window on the very next instruction
    ; fetch, so the switch pair itself must execute at a linear address both
    ; tables map: the higher-half alias of this same code. The blob's own
    ; slot-511/510 chain maps the first GiB at KBASE, and the kernel root
    ; maps it identically. Hop to the alias under the blob CR3, switch there,
    ; and let `jmp rsi` land in the kernel's view of the same bytes.
    lea rbx, [rel .switch_pt]
    add rbx, rcx                        ; same alias arithmetic as rsi
    jmp rbx

.switch_pt:                             ; executing in the alias, blob CR3
    mov cr3, rax                        ; kernel root becomes live
    jmp rsi                             ; fetch at the alias, now via kernel CR3

.kernel_side:                           ; executing with the kernel CR3 now
    jmp rdx                             ; into ap_entry(apic_id)

; ---------------------------------------------------------------------------
; Parameter block, patched by smp::startup::prepare before the blob is
; copied; indexed by slot; the layout must match `startup.rs`. Placed at a
; fixed offset well clear of the code: the code page above has grown past
; the block once already, and patched parameter words read back as
; instructions with a #GP to show for it.
; ---------------------------------------------------------------------------
align 0x400
ap_boot_params:
    dq 0                                ; 0: kernel CR3
    dq 0                                ; 1: ap_entry (higher-half)
    dq 0                                ; 2: idle-stack base (higher-half)
    dq 0                                ; 3: idle-stack size

    align 0x1000
ap_boot_pml4:
; ---------------------------------------------------------------------------
; PML4. Slot 0 identity-maps the first GiB; slot 511 puts the same GiB at
; KBASE so the higher-half alias jump works inside the blob's own tables.
; ---------------------------------------------------------------------------
pml4:
    dq pdpt - ap_boot_start + DEST_BASE | 0x03
    dq 0
    times 509 dq 0
    dq pdpt - ap_boot_start + DEST_BASE | 0x03  ; slot 511

align 0x1000
; ---------------------------------------------------------------------------
; PDPT. Entries 0 and 510 are 2 MiB-page directories (first GiB twice over).
; ---------------------------------------------------------------------------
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

; ---------------------------------------------------------------------------
; Minimal 32/64-compatible GDT (used while paging comes up). It must sit
; inside the copied blob: the AP lgdt's it out of its own pages, so the
; whole descriptor table travels with the copy. `ap_boot_end` therefore
; sits *below* this block, after it, not after the page tables.
; ---------------------------------------------------------------------------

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
