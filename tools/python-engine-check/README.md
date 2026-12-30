# Check of irradiate as the Python engine (phase 2)

Is [irradiate](https://github.com/nwyin/irradiate) good enough to be the second source of mutrends?
Checked on 2026-12-30 with irradiate 0.4.3 (the latest release), on Linux with 12 cores.

**Result: no.** Its reports can't be ingested as they are, and many of its results are wrong or
change at random. A history built from them would show flaky mutants and survivors that don't exist.

## Projects

| Project | Commit | Mutants | Run time |
|---|---|---|---|
| [itsdangerous](https://github.com/pallets/itsdangerous) | `672971d` | 860 | 109 s |
| [humanize](https://github.com/python-humanize/humanize) (without `test_benchmarks.py`) | `5455ef8` | 1,890 | 320 s |
| [click](https://github.com/pallets/click) | `fb0a8e1a` | 10,844 | Not finished |

The run on click, a sample of 300 mutants with 12 workers, was cut off when the machine (15 GB) ran
out of memory. irradiate probably caused that, but it wasn't measured. By default, it doesn't limit
its memory on Linux. Use fewer `--workers` and `--max-worker-memory` to try again.

## Maturity

- Alpha, by one author, 8 stars. The last release is from 2026-04-05, the last commit from
  2026-04-09.
- Its `main` branch (`7f7da83`) has the empty sources, the wrong survivors and the random timeouts
  too.

## Report

| Finding | Effect on mutrends |
|---|---|
| With a `src/` directory, irradiate's default, the paths lack `src/` and every `source` is empty | `mutrends ingest` rejects the report. Running irradiate inside of `src/` (`irradiate run . --tests-dir ../tests`) avoids it, but gave 10 `RuntimeError`s that the normal run doesn't have. |
| On the first line of an indented function, columns are too small by the indentation. Mutants in functions with a decorator, such as `@overload` stubs, can be on the wrong line. The span of a removed decorator is empty. | Wrong node and text for 104 of 860 mutants of itsdangerous |
| Columns count UTF-8 bytes | mutrends expects UTF-16 code units, so they are wrong after non-ASCII text |
| 46 mutants of decorated functions are listed twice with the same ID, as `NoCoverage` and as `Survived` | Contradicting results for one mutant |
| No `killedBy`, `testFiles` or `config`. `coveredBy` is there, per function. | No kill matrix |
| Results from its cache, on by default, look like fresh ones, including the old `duration` | Reused results count as observations, unless it runs with `--no-cache` |

## Results

`verify_report.py` applies each mutant to the original source and runs the whole test suite, without
irradiate:

| Reported | itsdangerous (Python 3.12) | humanize (Python 3.14) |
|---|---|---|
| `Killed` | 412 of 412 right | 1,625 of 1,625 right |
| `Survived` | **93 of 249 are killed** | **24 of 240 are killed** |
| `NoCoverage` | **91 of 136 are killed** | 3 of 3 are killed |
| `Timeout` | 14 of 17 are killed, 3 survive | 22 of 22 are killed |

- **Default arguments:** all 24 wrong survivors of humanize change one. irradiate calls a mutant
  through a wrapper with the original signature, which passes the original default on.
- **`@overload`:** most of the wrong survivors of itsdangerous are in `TimestampSigner.unsign`, which
  has overloads. Replacing the call of `super().unsign` with `pass` "survives" 97 tests.
- **Random timeouts:** 12–18 mutants of itsdangerous and 22 of humanize per run are a `Timeout` with
  `duration` 0, mostly other ones each time: 32 results of itsdangerous differ between two runs of the
  same code. It also happens with one worker and with `--no-fork`. The cache keeps them. A run with
  `--isolate` had none, but took 460 s instead of about 110 s, and has all 93 wrong survivors too.

## `--diff main`

Checked with small repositories:

- It compares with the merge base and includes uncommitted changes, as `mutrends ingest --base` does.
  A renamed file is no problem. An unknown ref is an error.
- It tests all mutants of each function with a changed line, so also those on unchanged lines.
- Not tested: functions that only lost lines, and those that use a changed module constant.
- In a project that isn't at the top of its repository, it finds no changes at all.
- Without mutants, it exits with 0 and writes no report. **An old report stays where it is**, so
  `mutrends run` must not ingest a report from before the run.

## Alternatives

Only tried on itsdangerous, to see whether they are worth a closer look:

- **[pytest-gremlins](https://github.com/mikelane/pytest-gremlins) 1.19.0** writes the format itself
  (`--gremlin-report=stryker`), and `mutrends ingest` archives its report unchanged. Paths, sources
  and UTF-16 columns are right, `killedBy` is there, and two runs gave the same result. All 77
  mutants that could be checked by hand-made replacements (of 108) had the right status. It is
  actively developed, mostly by one author. Open points:
  - It has fewer mutators: 108 mutants instead of 814.
  - There is no `replacement`, only a `description` (`> to >=`). Fingerprints need that instead, and
    two mutants with the description `boundary shift +/-1` at one place can't be told apart.
  - Its help lists no option for a diff.
  - Results from its cache (`--gremlin-cache`, off by default) aren't marked either.
- **cosmic-ray 8.10.0** needed 7.5 minutes for `timed.py` alone (326 mutants), without its option to
  distribute the work. The
  [adapter](https://pypi.org/project/cosmic-ray-to-mutation-elements-adapter/) 1.0.1 widens each
  location to whole lines, although cosmic-ray's database has the exact one, and names no framework.
  Its last release is from August 2025.

## Repeat it

In a clone of the project, with irradiate, pytest and the project's test dependencies installed:

```sh
irradiate run --no-cache --workers 4 --report json -o report.json
python verify_report.py report.json path/to/clone --prefix src/ -- tests
```

It takes one run of the test suite per mutant: about 2 minutes for itsdangerous with 5 workers. It
relies on irradiate's descriptions and byte columns, so other engines need changes to the script.
