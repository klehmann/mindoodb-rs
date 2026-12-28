#!/usr/bin/env python3
"""Which lines no test of the core and the server reaches: ./coverage.py [part of a file name...]

Runs all tests (about 5 minutes, 5 GB in target/coverage, which may be deleted) and lists the files with the most lines that nothing
reached; with names, these lines. `--again` only reads the last run. Needs `rustup component add llvm-tools`.
A line that is reached is not a line that is checked: the number is for finding holes, not a goal.
"""
import collections, glob, json, os, pathlib, shutil, subprocess, sys

root = pathlib.Path(__file__).resolve().parent
to = root / "target/coverage"
names = [a for a in sys.argv[1:] if a != "--again"]
report = to / "lcov.info"
if "--again" not in sys.argv:
    shutil.rmtree(to / "raw", ignore_errors=True)
    (to / "raw").mkdir(parents=True)
    wrapper = to / "rustc.sh"
    # Only the crates of this workspace.
    wrapper.write_text('#!/bin/sh\nrustc="$1"; shift\nexec "$rustc" "$@" -C instrument-coverage\n')
    wrapper.chmod(0o755)
    env = os.environ | {"RUSTC_WORKSPACE_WRAPPER": str(wrapper), "CARGO_TARGET_DIR": str(to), "LLVM_PROFILE_FILE": str(to / "raw/%4m.profraw")}
    tests = subprocess.run(["./each.py", "--whole", "--jobs", "6", "--limit", "900", "--log", "target/coverage/log"], cwd=root, env=env).returncode
    built = subprocess.run(["cargo", "test", "--no-run", "--message-format=json", "-p", "mindoodb-core", "-p", "mdb-server"], cwd=root, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, check=True).stdout
    made = (json.loads(line) for line in built.splitlines() if line.startswith("{"))
    objects = [o for m in made if m.get("reason") == "compiler-artifact" and m["profile"]["test"] and m.get("executable") for o in ("-object", m["executable"])]
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], cwd=root, capture_output=True, text=True, check=True).stdout.strip()
    tools = pathlib.Path(glob.glob(f"{sysroot}/lib/rustlib/*/bin/llvm-cov")[0]).parent
    subprocess.run([tools / "llvm-profdata", "merge", "-sparse", *glob.glob(str(to / "raw/*.profraw")), "-o", to / "all.profdata"], check=True)
    with open(report, "w") as f:
        subprocess.run([tools / "llvm-cov", "export", "-format=lcov", f"-instr-profile={to / 'all.profdata'}", *objects,
                        "-ignore-filename-regex=(registry|rustc|/tests/)"], stdout=f, stderr=subprocess.DEVNULL, check=True)
    if tests:
        print("Some tests failed, see above.")

hits, file = collections.defaultdict(dict), ""
for line in open(report):
    if line.startswith("SF:"):
        file = line[3:].strip()
    elif line.startswith("DA:"):
        n, count = map(int, line[3:].split(",")[:2])
        hits[file][n] = max(hits[file].get(n, 0), count)
rows = sorted(((sum(h == 0 for h in lines.values()), len(lines), f) for f, lines in hits.items()), reverse=True)
for crate in ("core", "server"):
    part = [r for r in rows if f"/crates/{crate}/" in r[2]]
    missed, all_lines = sum(r[0] for r in part), sum(r[1] for r in part)
    print(f"{crate}: {100 - 100 * missed / all_lines:.1f}% of {all_lines} lines")
for missed, count, f in rows if names else rows[:25]:
    short = f.split("/crates/")[-1]
    if names and not (missed and any(n in short for n in names)):
        continue
    print(f"{missed:5} of {count:5} missed  {short}")
    if names:
        source = pathlib.Path(f).read_text().split("\n")
        for n in sorted(n for n, h in hits[f].items() if h == 0):
            print(f"      {n:5} {source[n - 1].strip()[:140]}")
