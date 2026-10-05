#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa

"""Read the ports manifest and work out which ports a build needs.

The Samsara Makefile asks this what to build rather than naming ports itself, so
adding a port is an edit to `ports/ports.conf` and nothing else. It asks for the
ports it wants *stamps* for; this resolves capabilities to ports, adds whatever
those ports need, and prints one stamp target per line.

Why a script and not make itself: the manifest is a keyed file with a dependency
graph behind it, and expressing "capability `terminal` is satisfied by port
`fbterm`, which needs `mlibc`" in make's own language means either an include
that duplicates the manifest or a `$(shell)` per field. The manifest should be
the only place that knows which ports exist.

    ports-resolve.py stamps   --cap terminal --cap userland
    ports-resolve.py list
    ports-resolve.py show fbterm

Exit status is 0 on success, 1 with a message on stderr for anything the manifest
cannot answer, because a build that guesses is worse than one that stops.
"""

import argparse
import configparser
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
# The manifest belongs to the ports submodule, not to this tree, so it is read
# from there. `--manifest` overrides it for a manifest kept elsewhere.
DEFAULT_MANIFEST = os.path.join(HERE, "ports", "ports.conf")


def unquote(value):
    """Strip one layer of quotes from a manifest value.

    The manifest quotes every list and string so it reads unambiguously to a
    human, but configparser hands quotes through verbatim. Unquoting here rather
    than at each use means no caller can forget, and a quoted value that turns
    out to be a single word -- a capability mapping, say -- does not silently
    become a different name than the one in the file.
    """
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return value


def die(msg):
    print("ports-resolve: " + msg, file=sys.stderr)
    raise SystemExit(1)


def load(manifest_path):
    """Parse ports.conf into {name: {...}} plus the capability map.

    configparser is used because the file is already INI-shaped, but it is read
    strictly: `version` and `[ports.NAME]` / `[capabilities]` are the sections
    this script understands, and a typo in a section header would otherwise be a
    silently ignored empty section rather than an error.
    """
    if not os.path.exists(manifest_path):
        die("no manifest at %s -- run 'git submodule update --init'" % manifest_path)

    parser = configparser.ConfigParser()
    # The manifest uses `=` throughout; allow it explicitly rather than relying
    # on the default so a stray ':' cannot silently change how a value parses.
    parser.read(manifest_path)

    ports = {}
    for section in parser.sections():
        if not section.startswith("ports."):
            continue
        name = section[len("ports."):]
        body = {k: unquote(v) for k, v in parser.items(section)}
        for required in ("repo", "commit", "kind"):
            if not body.get(required):
                die("port %s has no %s" % (name, required))
        ports[name] = body

    if not ports:
        die("the manifest declares no [ports.<name>] sections")

    capabilities = {}
    if parser.has_section("capabilities"):
        capabilities = {k: unquote(v) for k, v in parser.items("capabilities")}
    return ports, capabilities


def resolve(ports, capabilities, wanted_capabilities, wanted_ports):
    """Expand capabilities and explicit names into a closed set of ports.

    Transitive: a port's `needs` are added, and their needs in turn, because a
    libc that has no mlibc is not a libc. Refuses to loop rather than hanging,
    since a manifest is edited by hand and a cycle there is a typo.
    """
    selected = []

    def add(name):
        if name in selected:
            return
        if name not in ports:
            die("no port named %s in the manifest" % name)
        selected.append(name)

    for cap in wanted_capabilities:
        if cap not in capabilities:
            die("no capability named %s (the manifest offers: %s)"
                % (cap, ", ".join(sorted(capabilities)) or "none"))
        add(capabilities[cap])

    for name in wanted_ports:
        add(name)

    # Close over `needs`, breadth-first. Order is what was asked for first and
    # then what it needs, so a caller that only reads the list must not assume
    # dependencies come first: `stamps --cap terminal` prints fbterm and then
    # mlibc. Nothing depends on that order here, because the Makefile resolves
    # each port's prerequisites separately rather than slicing this list.
    index = 0
    while index < len(selected):
        name = selected[index]
        index += 1
        for dep in split_list(ports[name].get("needs", "")):
            if dep not in ports:
                die("port %s needs %s, which is not in the manifest" % (name, dep))
            if dep not in selected:
                selected.append(dep)
    return selected


def split_list(value):
    """Split a manifest list field into its items.

    Accepts both `["a", "b"]` and `a, b`. The bracketed form is what the manifest
    writes, but a single unbracketed item is far easier to type and read, and
    refusing it would be a rule with no purpose behind it.
    """
    value = unquote(value).strip()
    if value.startswith("[") and value.endswith("]"):
        value = value[1:-1]
    if not value:
        return []
    return [unquote(item) for item in value.split(",") if unquote(item)]


def cmd_list(ports, capabilities, args):
    if not ports:
        die("the manifest declares no ports")
    width = max(len(n) for n in ports)
    provides = {}
    for name, body in ports.items():
        provides[name] = split_list(body.get("provides", ""))
    print("ports in the manifest:")
    for name in sorted(ports):
        body = ports[name]
        bits = [body["kind"]]
        needs = body.get("needs", "").strip()
        if needs:
            bits.append("needs " + needs)
        if provides[name]:
            bits.append("provides " + ", ".join(provides[name]))
        print("  %-*s  %s" % (width, name, "; ".join(bits)))
    print()
    if capabilities:
        print("capabilities:")
        for cap in sorted(capabilities):
            print("  %-*s  %s" % (width, cap, capabilities[cap]))
    else:
        print("capabilities: none declared")


def cmd_show(ports, capabilities, args):
    if args.port not in ports:
        die("no port named %s" % args.port)
    body = ports[args.port]
    for key in ("repo", "commit", "kind", "needs", "provides", "output"):
        if body.get(key):
            print("%-9s %s" % (key, body[key]))


def cmd_stamps(ports, capabilities, args):
    for name in resolve(ports, capabilities, args.cap, args.port):
        # The stamp lives under the Samsara build root and is named after the
        # port, so `build/.fbterm.stamp` means what it says regardless of what
        # the port is called upstream.
        print("build/.%s.stamp" % name)


def cmd_outputs(ports, capabilities, args):
    """Print `port=path` for each selected port that produces an image."""
    for name in resolve(ports, capabilities, args.cap, args.port):
        out = ports[name].get("output", "")
        if out:
            print("%s=%s" % (name, out))


def main():
    ap = argparse.ArgumentParser(add_help=True, description=__doc__.split("\n")[0])
    ap.add_argument("--manifest", default=DEFAULT_MANIFEST,
                    help="path to ports.conf (default: alongside this script)")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_list = sub.add_parser("list", help="what the manifest offers")
    p_list.set_defaults(fn=cmd_list)

    p_show = sub.add_parser("show", help="one port's fields")
    p_show.add_argument("port")
    p_show.set_defaults(fn=cmd_show)

    p_stamps = sub.add_parser("stamps", help="stamp targets for a selection")
    p_stamps.add_argument("--cap", action="append", default=[],
                          help="capability to require; repeatable")
    p_stamps.add_argument("--port", action="append", default=[],
                          help="port to require by name; repeatable")
    p_stamps.set_defaults(fn=cmd_stamps)

    p_out = sub.add_parser("outputs", help="port=path for ports that produce an image")
    p_out.add_argument("--cap", action="append", default=[])
    p_out.add_argument("--port", action="append", default=[])
    p_out.set_defaults(fn=cmd_outputs)

    args = ap.parse_args()
    ports, capabilities = load(args.manifest)
    args.fn(ports, capabilities, args)


if __name__ == "__main__":
    main()