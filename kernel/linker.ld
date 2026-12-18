/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Copyright (C) 2026 Harsh Nikarsa */
/* Samsara kernel linker script. * The image is linked in the higher half at KERNEL_VIRT */

OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

KERNEL_VIRT   = 0xFFFFFFFF80000000;
PHYSMAP_BASE  = 0xFFFFFFFF80000000;
KERNEL_LMA    = 0x100000;               /* 1 MiB, where GRUB loads us */

SECTIONS
{
    /* ---- physical layout anchor ------------------------------------ */
    . = KERNEL_LMA;
    __kernel_lma_start = .;

    /* Early-boot code and data stay identity-mapped */
    .boot : ALIGN(4K) {
        KEEP(*(.multiboot_header))
        *(.boot.text)
        *(.boot.data)
    }

    .boot.bss (NOLOAD) : ALIGN(4K) {
        *(.boot.bss)
    }

    /* ---- higher-half kernel ---------------------------------------- */
    . += KERNEL_VIRT;
    __kernel_vma_start = .;

    /* AP startup trampoline: the assembled blob (code page + its own page tables) */
    .apboot : AT(ADDR(.apboot) - KERNEL_VIRT) ALIGN(4K) {
        *(.apboot)
    }

    .text : AT(ADDR(.text) - KERNEL_VIRT) ALIGN(4K) {
        __text_start = .;
        *(.text .text.*)
        __text_end = .;
    }

    .rodata : AT(ADDR(.rodata) - KERNEL_VIRT) ALIGN(4K) {
        __rodata_start = .;
        *(.rodata .rodata.*)
        __rodata_end = .;
    }

    .data : AT(ADDR(.data) - KERNEL_VIRT) ALIGN(4K) {
        __data_start = .;
        *(.data .data.*)
        *(.got .got.*)
        __data_end = .;
    }

    .bss (NOLOAD) : AT(ADDR(.bss) - KERNEL_VIRT) ALIGN(4K) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        __bss_end = .;
    }

    __kernel_vma_end = ALIGN(., 4K);
    __kernel_lma_end = __kernel_vma_end - KERNEL_VIRT;

    __kernel_image_size = __kernel_lma_end - __kernel_lma_start;

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment*)
    }
}
