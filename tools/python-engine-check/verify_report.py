"""Checks the verdicts of a Python engine's report: applies each mutant to the original source and
runs the whole test suite, without the engine. See README.md.

    python verify_report.py REPORT PROJECT [--prefix src/] [--workers 4] [-- PYTEST_ARGS...]

Run it with the Python that has the project's test dependencies. PROJECT is only read: the tests run
in temporary copies of it, with PROJECT/src first on the import path.
"""

import argparse
import collections
import json
import os
import pathlib
import queue
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

IGNORED = shutil.ignore_patterns(".git", ".irradiate", "mutants", "__pycache__")
TIMEOUT_SECONDS = 60


def original_text(mutant):
    """The code the mutant replaced, which irradiate only names in the description."""
    return mutant["description"].removeprefix("replaced `").split("` with `")[0].encode()


def mutate(source, mutant):
    """The mutated source, or None if the original text is not where the report says or after it."""
    lines = [0] + [i + 1 for i, byte in enumerate(source) if byte == ord("\n")]
    location = mutant["location"]
    line = lines[location["start"]["line"] - 1]
    # irradiate counts columns in bytes.
    start = line + location["start"]["column"] - 1
    end = lines[location["end"]["line"] - 1] + location["end"]["column"] - 1
    original = original_text(mutant)
    if source[start:end] != original:
        # On the first line of an indented function, its columns are too small by the indentation.
        # The span of a removed decorator is empty.
        first = max(start - 1, 0) if mutant["mutatorName"] == "default_arg" else line
        start = source.find(original, first)
        if start < 0:
            return None
        end = start + len(original)
    return source[:start] + mutant["replacement"].encode() + source[end:]


def run_tests(project, pytest_args):
    command = [sys.executable, "-m", "pytest", "-x", "-q", "-p", "no:cacheprovider", *pytest_args]
    env = dict(os.environ, PYTHONPATH=f"{project}/src", PYTHONDONTWRITEBYTECODE="1")
    try:
        code = subprocess.run(
            command, cwd=project, env=env, timeout=TIMEOUT_SECONDS,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ).returncode
    except subprocess.TimeoutExpired:
        return "Timeout"
    return "Killed" if code else "Survived"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("report", type=pathlib.Path)
    parser.add_argument("project", type=pathlib.Path)
    parser.add_argument("--prefix", default="", help="what the report's paths lack, e.g. src/")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("pytest_args", nargs="*")
    args = parser.parse_args()

    report = json.loads(args.report.read_text(encoding="utf-8"))
    jobs = {}  # By ID, since irradiate lists mutants of decorated functions twice.
    for key, file in report["files"].items():
        path = args.prefix + key
        source = (args.project / path).read_bytes()
        for mutant in file["mutants"]:
            jobs[path, mutant["id"]] = (path, source, mutant)

    with tempfile.TemporaryDirectory() as base:
        copies = queue.Queue()
        for i in range(args.workers):
            copy = pathlib.Path(base, str(i))
            shutil.copytree(args.project, copy, ignore=IGNORED)
            copies.put(copy)
        if run_tests(copy, args.pytest_args) != "Survived":
            sys.exit("error: the tests fail without a mutant")

        def check(job):
            path, source, mutant = job
            mutated = mutate(source, mutant)
            if mutated is None:
                return "not found"
            copy = copies.get()
            try:
                (copy / path).write_bytes(mutated)
                return run_tests(copy, args.pytest_args)
            finally:
                (copy / path).write_bytes(source)
                copies.put(copy)

        with ThreadPoolExecutor(args.workers) as pool:
            verdicts = list(pool.map(check, jobs.values()))

    counts = collections.Counter()
    wrong = collections.Counter()
    for (_, _, mutant), verdict in zip(jobs.values(), verdicts):
        counts[mutant["status"], verdict] += 1
        if {mutant["status"], verdict} == {"Killed", "Survived"}:
            wrong[mutant["mutatorName"]] += 1
    for (status, verdict), count in sorted(counts.items()):
        print(f"{count:6}  reported {status}, is {verdict}")
    print("wrong Killed or Survived by mutator:", dict(wrong.most_common()) or "none")


if __name__ == "__main__":
    main()
