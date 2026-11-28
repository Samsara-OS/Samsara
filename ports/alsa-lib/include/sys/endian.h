#ifndef SAMSARA_SYS_ENDIAN_H
#define SAMSARA_SYS_ENDIAN_H
#include <endian.h>
#define bswap_16(x) __builtin_bswap16((unsigned short)(x))
#define bswap_32(x) __builtin_bswap32((unsigned int)(x))
#define bswap_64(x) __builtin_bswap64((unsigned long long)(x))
#endif
