#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#include "pl_string.h"

static unsigned long cvt_ul(char *s, char **e) { return strtoul(s, e, 10); }
static long cvt_l(char *s, char **e) { return strtol(s, e, 10); }
static unsigned long long cvt_ull(char *s, char **e) { return strtoull(s, e, 10); }
static long long cvt_ll(char *s, char **e) { return strtoll(s, e, 10); }
static double cvt_d(char *s, char **e) { return strtod(s, e); }

#define PRINT(name, type, fmt)                                            \
    int pl_str_print_##name(char *buf, size_t len, type n)                 \
    {                                                                     \
        return snprintf(buf, len, fmt, n);                                 \
    }

#define PARSE(name, type, fn)                                             \
    bool pl_str_parse_##name(pl_str str, type *out)                       \
    {                                                                     \
        char tmp[128];                                                    \
        size_t n = str.len < sizeof(tmp) - 1 ? str.len : sizeof(tmp) - 1; \
        for (size_t i = 0; i < n; i++)                                    \
            tmp[i] = (char) str.buf[i];                                   \
        tmp[n] = 0;                                                       \
        char *end;                                                        \
        *out = (type) fn(tmp, &end);                                      \
        return end != tmp;                                                \
    }

PRINT(hex, unsigned short, "%x")
PRINT(int, int, "%d")
PRINT(uint, unsigned int, "%u")
PRINT(int64, int64_t, "%lld")
PRINT(uint64, uint64_t, "%llu")
PRINT(float, float, "%g")
PRINT(double, double, "%g")

PARSE(hex, unsigned short, cvt_ul)
PARSE(int, int, cvt_l)
PARSE(uint, unsigned int, cvt_ul)
PARSE(int64, int64_t, cvt_ll)
PARSE(uint64, uint64_t, cvt_ull)
PARSE(float, float, cvt_d)
PARSE(double, double, cvt_d)
