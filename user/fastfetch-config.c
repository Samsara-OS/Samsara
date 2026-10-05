// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The fastfetch configuration this system ships, as a C string.
//
// Its own file rather than a literal inside init.c, because the thing being
// carried is data and a reviewer wants to read it as data: one C string line
// per line of JSON, so `diff` against the original file is a diff of the
// original file.
//
// The escapes are mechanical. Every `"` is written as `\"` and every backslash
// in the logo as `\\`; nothing else in this file needs escaping. The logo
// source itself contains `\n` sequences that fastfetch interprets as line
// breaks, and those arrive here as `\\n` -- two characters of C source for one
// newline in the file, which is what has to happen for the newline to survive
// into the string at all.

// Written to /etc/fastfetch/config.jsonc by init. The system-wide location
// rather than a per-user one under $HOME, because it is the configuration of
// the machine and every user gets the same answer.

const char ff_fastfetch_config[] =
    "{\n"
    "  \"$schema\": \"https://github.com/fastfetch-cli/fastfetch/raw/dev/doc/json_schema.json\",\n"
    "  \"logo\": {\n"
    "    \"type\": \"data\",\n"
    "    \"source\": \"$1              ▄▄▄▄████████▄▄▄▄\\n          ▄▄██▀▀▀          ▀▀▀██▄▄\\n       ▄▄█▀▀   ▄▄▄▄██████▄▄▄▄   ▀▀█▄\\n     ▄██▀   ▄██████▀    ▀██████▄   ▀██\\n    ▄█▀  ▄███▀█████      █████▀███▄  ▀█▄\\n   ██   ███▀   ████▄    ▄████   ▀███   ██\\n  ██  ▄██▀      ▀███    ███▀      ▀██▄  ██\\n ██  ▄████▄▄     ▀███  ███▀     ▄▄████▄  ██\\n █▀  ████████▄▄   ▀██  ██▀   ▄▄████████  ▀█\\n██  ▄██▀▀▀▀██████▄▄▀    ▀▄▄██████▀▀▀▀██▄  ██\\n██  ██        ▀▀▀▀        ▀▀▀▀        ██  ██\\n██  ██        ▄▄▄▄        ▄▄▄▄        ██  ██\\n██  ▀██▄▄▄▄██████▀▀▄    ▄▀▀██████▄▄▄▄██▀  ██\\n █▄  ████████▀▀   ▄██  ██▄   ▀▀████████  ▄█\\n ██  ▀████▀▀     ▄███  ███▄     ▀▀████▀  ██\\n  ██  ▀██▄      ▄███    ███▄      ▄██▀  ██\\n   ██   ███▄   ████▀    ▀████   ▄███   ██\\n    ▀█▄  ▀███▄█████      █████▄███▀  ▄█▀\\n      ██▄   ▀██████▄    ▄██████▀   ▄██\\n        ▀█▄▄   ▀▀▀▀██████▀▀▀▀   ▄▄█▀\\n          ▀▀██▄▄▄          ▄▄▄██▀▀\\n              ▀▀▀▀████████▀▀▀▀\",\n"
    "    \"color\": {\n"
    "      \"1\": \"38;2;37;29;79\"\n"
    "    },\n"
    "    \"padding\": {\n"
    "      \"top\": 1,\n"
    "      \"left\": 2,\n"
    "      \"right\": 4\n"
    "    }\n"
    "  },\n"
    "  \"display\": {\n"
    "    \"separator\": \"  \",\n"
    "    \"color\": {\n"
    "      \"keys\": \"38;2;122;108;214\",\n"
    "      \"title\": \"38;2;122;108;214\",\n"
    "      \"separator\": \"38;2;37;29;79\"\n"
    "    },\n"
    "    \"key\": {\n"
    "      \"width\": 10\n"
    "    }\n"
    "  },\n"
    "  \"modules\": [\n"
    "    {\n"
    "      \"type\": \"title\",\n"
    "      \"format\": \"{user-name}@{host-name}\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"custom\",\n"
    "      \"format\": \"──────────────────────────────\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"os\",\n"
    "      \"key\": \"OS\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"host\",\n"
    "      \"key\": \"Host\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"kernel\",\n"
    "      \"key\": \"Kernel\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"uptime\",\n"
    "      \"key\": \"Uptime\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"packages\",\n"
    "      \"key\": \"Packages\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"shell\",\n"
    "      \"key\": \"Shell\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"de\",\n"
    "      \"key\": \"DE\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"wm\",\n"
    "      \"key\": \"WM\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"terminal\",\n"
    "      \"key\": \"Terminal\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"cpu\",\n"
    "      \"key\": \"CPU\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"gpu\",\n"
    "      \"key\": \"GPU\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"memory\",\n"
    "      \"key\": \"Memory\"\n"
    "    },\n"
    "    {\n"
    "      \"type\": \"disk\",\n"
    "      \"key\": \"Disk\"\n"
    "    },\n"
    "    \"break\",\n"
    "    {\n"
    "      \"type\": \"colors\",\n"
    "      \"symbol\": \"circle\",\n"
    "      \"paddingLeft\": 0\n"
    "    }\n"
    "  ]\n"
    "}\n";

const unsigned long ff_fastfetch_config_len = sizeof(ff_fastfetch_config) - 1;
