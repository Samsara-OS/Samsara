// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Architecture glue for lwIP on Samsara: the tiny surface `arch.h` expects
//! beyond the tunables in lwipopts.h.

#ifndef SAMSA_CC_H
#define SAMSA_CC_H

#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef uint8_t   u8_t;
typedef int8_t    s8_t;
typedef uint16_t  u16_t;
typedef int16_t   s16_t;
typedef uint32_t  u32_t;
typedef int32_t   s32_t;
typedef uintptr_t mem_ptr_t;

// The target is little-endian (x86-64), stated as a value rather than
// discovered from compiler macros so the same header answers on any toolchain.
#define BYTE_ORDER                       LITTLE_ENDIAN
#define LITTLE_ENDIAN                    1234
#define BIG_ENDIAN                       4321

#define LWIP_PLATFORM_DIAG(x)            do { printf x; } while (0)
#define LWIP_PLATFORM_ASSERT(x)          do { \
	printf("lwip assert: %s\n", x);           \
	for (;;) { }                              \
} while (0)

#endif /* SAMSA_CC_H */
