#!/usr/bin/env python3
"""Reads `strace -f -y` output and fails if, between the two markers, any thread touched a file, a
socket or started a program. Memory, futex, timer and in-process pipe/eventfd calls are allowed."""

import collections
import re
import sys

FILE_CALLS = re.compile(r"^(open|openat2?|creat|mkdirat?|unlinkat?|rename(at2?)?|truncate|statx?|"
                        r"newfstatat|lstat|access|faccessat2?|readlinkat?|chmod|fchmodat|execve|"
                        r"execveat|connect|socket|bind)$")
FD_CALLS = re.compile(r"^(read|pread64|readv|write|pwrite64|writev|sendto|sendmsg|sendmmsg|"
                      r"recvfrom|recvmsg|fsync|fdatasync|ftruncate|flock|sendfile|copy_file_range)$")
CALL = re.compile(r"^(?:\[pid +\d+\] |\d+ +)?([a-z0-9_]+)\((.*)$")


def main():
    inside, ended, found = False, False, collections.Counter()
    examples = {}
    with open(sys.argv[1], errors="replace") as trace:
        for line in trace:
            if "ASTRO_BEGIN" in line:
                inside = True
                continue
            if "ASTRO_END" in line and inside:
                ended = True
                break
            match = CALL.match(line.rstrip("\n"))
            if not inside or not match:
                continue
            name, rest = match.groups()
            bad = bool(FILE_CALLS.match(name))
            if FD_CALLS.match(name):
                target = re.match(r"\d+<([^>]*)>", rest)
                target = target.group(1) if target else "?"
                bad = not target.startswith(("anon_inode", "pipe:", "/dev/null"))
            # Rust's standard library asks once whether statx exists, with null pointers.
            if name == "statx" and "NULL" in rest and "EFAULT" in rest:
                bad = False
            # The kernel's own views are not disk.
            if bad and re.search(r'["<]/(proc|sys)/', rest):
                bad = False
            if bad:
                found[name] += 1
                examples.setdefault(name, line.strip()[:200])
    if not ended:
        print("trace: the markers were not found, so nothing is proven")
        return 2
    if found:
        print("trace: FAIL, I/O inside the region: " +
              ", ".join(f"{n} x{c}" for n, c in found.most_common()))
        for example in list(examples.values())[:6]:
            print("  " + example)
        return 1
    print("trace: PASS, no file, socket or program call between the markers")
    return 0


if __name__ == "__main__":
    sys.exit(main())
