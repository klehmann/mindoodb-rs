#!/usr/bin/env python3
"""Runs a program and stops it, with all it started, when it takes too much memory or time.

  ./limited.py PROGRAM [ARGUMENT...]

Cargo runs everything on macOS and Linux through this, see .cargo/config.toml. A test that kept all its data once took
62 GB, and the whole computer went down. LIMIT_GB (4) is for the program and its children together, LIMIT_SECONDS (600)
only for test programs. 0 is no limit.
"""
import ctypes, os, signal, subprocess, sys, time

GB = 1 << 30
if sys.platform == "darwin":
    lib = ctypes.CDLL("/usr/lib/libproc.dylib")

    def footprint(pid):
        """What the system counts, also what it compressed or swapped out: `ps` leaves that away."""
        info = (ctypes.c_uint64 * 64)()
        # RUSAGE_INFO_V0: ri_phys_footprint comes after a uuid and seven numbers.
        return info[9] if lib.proc_pid_rusage(pid, 0, info) == 0 else 0

    def children(pid):
        found = (ctypes.c_int * 1024)()
        return list(found[: max(0, lib.proc_listchildpids(pid, found, ctypes.sizeof(found)))])
else:
    def footprint(pid):
        try:
            lines = open(f"/proc/{pid}/status").read().splitlines()
        except OSError:
            return 0
        return sum(int(l.split()[1]) * 1024 for l in lines if l.startswith(("VmRSS", "VmSwap")))

    def children(pid):
        try:
            return [int(p) for p in open(f"/proc/{pid}/task/{pid}/children").read().split()]
        except OSError:
            return []

def tree(pid):
    return [pid] + [p for c in children(pid) for p in tree(c)]

def stop(pid):
    for p in reversed(tree(pid)):
        try:
            os.kill(p, signal.SIGKILL)
        except OSError:
            pass

def watch(child, gigabytes, seconds, orphaned=lambda: False, before=lambda pid: None):
    """Waits for its end: None, or why it was stopped. The most memory it had is in `child.most`."""
    child.most, start = 0, time.time()
    while child.poll() is None:
        child.most = max(child.most, sum(map(footprint, tree(child.pid))))
        why = None
        if gigabytes and child.most > gigabytes * GB:
            why = f"it took more than {gigabytes:g} GB of memory"
        elif seconds and time.time() - start > seconds:
            why = f"it took more than {seconds:g} seconds"
        elif orphaned():
            why = "nobody waits for it any more"
        if why:
            before(child.pid)
            stop(child.pid)
            child.wait()
            return why
        try:
            child.wait(0.1)
        except subprocess.TimeoutExpired:
            pass

if __name__ == "__main__":
    program = sys.argv[1]
    is_test = f"{os.sep}deps{os.sep}" in program
    number = lambda name, usual: float(os.environ.get(name, usual))
    child, parent = subprocess.Popen(sys.argv[1:]), os.getppid()

    def end(sign, _):
        stop(child.pid)
        sys.exit(128 + sign)
    for s in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(s, end)
    why = watch(child, number("LIMIT_GB", 4), number("LIMIT_SECONDS", 600) if is_test else 0, lambda: os.getppid() != parent)
    if os.environ.get("LIMIT_SHOW"):
        print(f"{child.most / GB:.2f} GB: {os.path.basename(program)}", file=sys.stderr)
    if why:
        sys.exit(f"STOPPED {os.path.basename(program)}: {why}")
    sys.exit(child.returncode if child.returncode >= 0 else 128 - child.returncode)
