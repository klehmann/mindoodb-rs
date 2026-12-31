#!/usr/bin/env python3
"""Runs every test in a process of its own, with limits for time and memory, and names those that hang.

  ./each.py [--limit SECONDS] [--memory GB] [--jobs N] [--whole] [--rounds N] [part of a name...]

Not all at once: with one process per core and more, tests that wait for something fail.

A hanging one is sampled (macOS) before it is stopped, so the log shows where it waits.
"""
import argparse, concurrent.futures as cf, json, pathlib, re, subprocess, sys, time
import limited

p = argparse.ArgumentParser()
p.add_argument("--limit", type=float, default=60)
p.add_argument("--memory", type=float, default=4)
p.add_argument("--jobs", type=int, default=6)
p.add_argument("--whole", action="store_true", help="whole test programs, for what tests do to each other")
p.add_argument("--rounds", type=int, default=1)
p.add_argument("--log", default="target/each")
p.add_argument("names", nargs="*")
o = p.parse_args()
root = pathlib.Path(__file__).resolve().parent
log = root / o.log
log.mkdir(parents=True, exist_ok=True)

out = subprocess.run(["cargo", "test", "--no-run", "--message-format=json", "-p", "mindoodb-core", "-p", "mdb-server", "-p", "mindoodb-drive"],
                     cwd=root, stdout=subprocess.PIPE, text=True)
if out.returncode:
    for line in out.stdout.splitlines():
        m = json.loads(line) if line.startswith("{") else {}
        if m.get("reason") == "compiler-message" and m["message"]["level"].startswith("error"):
            print(m["message"]["rendered"])
    sys.exit("the tests do not compile")
tests = []
for line in out.stdout.splitlines():
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m["profile"]["test"] and m.get("executable"):
        exe, name, cwd = m["executable"], m["target"]["name"], str(pathlib.Path(m["manifest_path"]).parent)
        if o.whole:
            full = f"{pathlib.Path(cwd).name}/{name}"
            if not o.names or any(n in full for n in o.names):
                tests += [(f"{full}#{i}", exe, None, cwd) for i in range(o.rounds)]
            continue
        for t in subprocess.run([exe, "--list", "--format", "terse"], capture_output=True, text=True).stdout.splitlines():
            if t.endswith(": test"):
                full = f"{pathlib.Path(cwd).name}/{name}::{t[:-6]}"
                if not o.names or any(n in full for n in o.names):
                    tests += [(f"{full}#{i}" if o.rounds > 1 else full, exe, t[:-6], cwd) for i in range(o.rounds)]

# Has twice the time as a whole: it took 240 of its 300 seconds on GitHub, and there are slower days.
LONG = "server/app#"

def run(t):
    full, exe, name, cwd = t
    limit = 2 * o.limit if o.whole and full.startswith(LONG) else o.limit
    file, start = log / (full.replace("/", "-").replace("::", ".") + ".log"), time.time()
    with open(file, "w") as f:
        c = subprocess.Popen([exe, name, "--exact", "--nocapture"] if name else [exe], cwd=cwd, stdout=f, stderr=f)
        def sample(pid):
            if sys.platform == "darwin":
                subprocess.run(["sample", str(pid), "1", "-mayDie"], stdout=f, stderr=subprocess.DEVNULL)
        why = limited.watch(c, o.memory, limit, before=sample)
        state = "ok" if c.returncode == 0 else f"STOPPED ({why})" if why else "FAILED"
    return full, state, time.time() - start, file, c.most

bad, times, memory, done = [], [], [], 0
with cf.ThreadPoolExecutor(o.jobs) as pool:
    for f in cf.as_completed([pool.submit(run, t) for t in tests]):
        full, state, secs, file, most = f.result()
        done += 1
        times.append((secs, full))
        memory.append((most, full))
        if state != "ok":
            bad.append(full)
            print(f"{state} after {secs:.0f} s: {full} ({file})", flush=True)
        if done % 100 == 0:
            print(f"{done} of {len(tests)}", flush=True)
print("slowest:", ", ".join(f"{n} {s:.1f} s" for s, n in sorted(times, reverse=True)[:5]))
print("most memory:", ", ".join(f"{n} {b / limited.GB:.1f} GB" for b, n in sorted(memory, reverse=True)[:5]))
print(f"{len(tests) - len(bad)} of {len(tests)} fine")
if o.whole:
    count = [0, 0, 0]
    for t in tests:
        text = (log / (t[0].replace("/", "-").replace("::", ".") + ".log")).read_text(errors="replace")
        for m in re.findall(r"^test result: .*?(\d+) passed; (\d+) failed; (\d+) ignored", text, re.M):
            count = [a + int(b) for a, b in zip(count, m)]
    print("{} passed, {} failed, {} ignored".format(*count))
sys.exit(bool(bad))
