"""Checks the verdicts of a Stryker.NET report: applies each mutant to the original source, rebuilds
and runs the whole test suite, without Stryker. See README.md.

    python verify_report.py REPORT PROJECT TEST_DIR [--workers 2] [--limit N]

PROJECT is the top of the repository and has to be at the commit of the report. It is only read: the
builds run in temporary copies of it. TEST_DIR is the directory of the test project, relative to it.
"""

import argparse
import collections
import json
import pathlib
import queue
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

IGNORED = shutil.ignore_patterns(".mutrends", "bin", "obj", "StrykerOutput")
# One MSBuild process per build, to limit the memory.
BUILD = ["build", "--no-restore", "-m:1", "-v:q", "-p:GeneratePackageOnBuild=false"]
BUILD_TIMEOUT_SECONDS = 120
TEST_TIMEOUT_SECONDS = 60


def offset(lines, position):
    """The index in the source. Lines and columns count from 1, columns in UTF-16 code units."""
    before = lines[position["line"] - 1].encode("utf-16-le")[: 2 * (position["column"] - 1)]
    return sum(map(len, lines[: position["line"] - 1])) + len(before.decode("utf-16-le"))


def mutate(source, mutant, replacement):
    lines = source.splitlines(keepends=True)
    location = mutant["location"]
    start, end = offset(lines, location["start"]), offset(lines, location["end"])
    return source[:start] + replacement + source[end:]


def dotnet(directory, seconds, *args):
    """The exit code, or None after a timeout."""
    try:
        return subprocess.run(
            ["dotnet", *args], cwd=directory, timeout=seconds,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ).returncode
    except subprocess.TimeoutExpired:
        return None


def build_and_test(directory):
    if dotnet(directory, BUILD_TIMEOUT_SECONDS, *BUILD) != 0:
        return "BuildFailed"
    code = dotnet(directory, TEST_TIMEOUT_SECONDS, "test", "--no-build")
    return "Timeout" if code is None else "Killed" if code else "Survived"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("report", type=pathlib.Path)
    parser.add_argument("project", type=pathlib.Path)
    parser.add_argument("test_dir")
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--limit", type=int, help="only check the first N mutants")
    args = parser.parse_args()

    project = args.project.resolve()
    jobs = []
    for key, file in json.loads(args.report.read_text(encoding="utf-8"))["files"].items():
        path = pathlib.Path(key).relative_to(project)
        jobs += [(path, file["source"], m) for m in file["mutants"] if m["status"] != "Ignored"]
    jobs = jobs[: args.limit]

    with tempfile.TemporaryDirectory() as base:
        copies = queue.Queue()
        for i in range(args.workers):
            copy = pathlib.Path(base, str(i))
            shutil.copytree(project, copy, ignore=IGNORED)
            dotnet(copy / args.test_dir, BUILD_TIMEOUT_SECONDS, "restore", "-m:1")
            verdict = build_and_test(copy / args.test_dir)
            if verdict != "Survived":
                sys.exit(f"error: without a mutant, the result is {verdict}")
            copies.put(copy)

        def check(job):
            path, source, mutant = job
            replacements = [mutant["replacement"]]
            if mutant["mutatorName"] == "Block removal mutation":
                # Stryker adds the `return` that a method with a result needs, but doesn't report it.
                replacements.append("{ return default!; }")
            copy = copies.get()
            original = (copy / path).read_bytes()
            try:
                for replacement in replacements:
                    mutated = mutate(source, mutant, replacement)
                    (copy / path).write_bytes(mutated.encode())
                    verdict = build_and_test(copy / args.test_dir)
                    if verdict != "BuildFailed":
                        break
                return verdict
            finally:
                (copy / path).write_bytes(original)
                copies.put(copy)

        with ThreadPoolExecutor(args.workers) as pool:
            verdicts = list(pool.map(check, jobs))

    counts = collections.Counter((m["status"], v) for (_, _, m), v in zip(jobs, verdicts))
    for (status, verdict), count in sorted(counts.items()):
        print(f"{count:6}  reported {status}, is {verdict}")


if __name__ == "__main__":
    main()
