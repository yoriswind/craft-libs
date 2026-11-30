"""Record and compare the ordinary uncapped Full native workspace test commands."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from time import perf_counter


HEAD = "d20d453e936f5f68c4ef28381d873a6a468d6609"
FONTS_HEAD = "b076417b5880bd4154bd22f00695b1d28c6bea83"
ARMS = {"baseline": "0", "opt-level-1": "1"}
MODES = {"default": [], "all-features": ["--all-features"]}
CASE = re.compile(r"test (.+) \.\.\. (ok|ignored|FAILED)(?:,.*)?$")
COUNTS = re.compile(r"test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out")
SHORT_COUNTS = re.compile(r"test result: (\w+)\. (\d+) passed; (\d+) failed$")


def readback(*args, cwd):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def read_suite(identity, executable, libtest, lines, repo, env):
    outcomes, summaries = [], []
    for line in lines:
        if match := CASE.fullmatch(line):
            name = match[1].rsplit(" ... test ", 1)[-1].replace(f"{repo}/", "")
            outcomes.append((name, match[2]))
        elif match := COUNTS.match(line):
            summaries.append((match[1], list(map(int, match.groups()[1:]))))
        elif match := SHORT_COUNTS.fullmatch(line):
            summaries.append((match[1], [int(match[2]), int(match[3]), 0, 0, 0]))

    if identity[0] == "crates/testkit/Cargo.toml" and identity[2] == "log_global":
        check("log_global: 7 cases passed" in lines, "log_global custom harness did not report completion")
        return ["custom harness", 7], [("log_global", "ok")]

    check(summaries and summaries[-1][0] == "ok", f"missing passing top-level summary for {identity}")
    passed, failed, ignored, measured, filtered = counts = summaries[-1][1]
    check(failed == measured == filtered == 0, f"unexpected top-level summary for {identity}: {counts}")
    names = {name for name, _ in outcomes}
    reconciled = len(names) == len(outcomes) == passed + ignored and sum(status == "ignored" for _, status in outcomes) == ignored
    if len(summaries) > 1 or not reconciled:
        # A small number of ordinary tests launch their own libtest child. Its stdout can
        # interleave with the parent's. Use the already-built binary's list, without rerunning it,
        # and reconcile exact runnable/ignored names to the successful top-level counts.
        check(libtest, f"ambiguous cases in a non-libtest suite: {identity}")
        cwd = (repo / identity[0]).parent
        def inventory(*args):
            listing = subprocess.check_output([str(executable), "--list", *args], cwd=cwd, env=env, text=True, timeout=20)
            return {line.removesuffix(": test") for line in listing.splitlines() if line.endswith(": test")}

        names, skipped = inventory(), inventory("--ignored")
        check(skipped <= names and len(names) == passed + ignored and len(skipped) == ignored, f"inventory does not reconcile for {identity}")
        outcomes = [(name, "ignored" if name in skipped else "ok") for name in names]
    check(all(status != "FAILED" for _, status in outcomes), f"failed individual case in {identity}")
    return counts, outcomes


def read_evidence(log, repo, level, env):
    executables, examples, pdf_levels = {}, [], set()
    suites, cases = [], []
    suite = None
    suite_output = []
    build_ok = False

    def finish_suite():
        if suite is not None:
            identity, executable, libtest = suite
            counts, outcomes = read_suite(identity, executable, libtest, suite_output, repo, env)
            suites.append([identity, counts])
            cases.extend([identity, name, status] for name, status in outcomes)

    for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith('{"reason":'):
            message = json.loads(line)
            if message["reason"] == "build-finished":
                build_ok = message["success"]
            if message["reason"] != "compiler-artifact":
                continue
            target, profile = message["target"], message["profile"]
            manifest = Path(message["manifest_path"])
            if manifest == repo / "crates/pdf/Cargo.toml" and target["name"] == "craft_pdf" and profile["test"]:
                pdf_levels.add(str(profile["opt_level"]))
            if not manifest.is_relative_to(repo):
                continue
            identity = [str(manifest.relative_to(repo)), target["kind"], target["name"], str(Path(target["src_path"]).relative_to(repo))]
            if message["executable"]:
                executable = Path(message["executable"])
                executables[executable.resolve()] = (identity, executable, profile["test"])
            if "example" in target["kind"]:
                linked = [name for name in message["filenames"] if Path(name).suffix not in {".d", ".rmeta"} and Path(name).is_file()]
                check(linked, f"no linked artifact found for {identity}")
                examples.append([identity, sorted(message["features"]), profile["test"]])
            continue
        if match := re.match(r"\s*Running (.+) \((.+)\)$", line):
            finish_suite()
            exe = Path(match[2])
            suite = executables.get((repo / exe).resolve())
            check(suite is not None, f"Cargo test executable has no artifact record: {line}")
            suite_output.clear()
        elif match := re.match(r"\s*Doc-tests (\S+)$", line):
            finish_suite()
            suite = (["doctest", match[1]], None, False)
            suite_output.clear()
        elif suite is not None:
            suite_output.append(line)
    finish_suite()
    check(build_ok, "Cargo did not report a successful workspace build")
    check(pdf_levels == {level}, f"craft-pdf library test opt-levels {pdf_levels}, expected {level}")
    check(any(case[0][0] == "doctest" and case[2] == "ok" for case in cases), "no passing doctest evidence")
    check(any(not example[2] for example in examples), "no ordinary linked example evidence")
    return {key: sorted(items, key=json.dumps) for key, items in (("suites", suites), ("cases", cases), ("examples", examples))}


def run(arm, repo, target, output):
    level = ARMS[arm]
    check(readback("git", "rev-parse", "HEAD", cwd=repo) == HEAD, "unexpected source revision")
    def check_tracked_files():
        for args in [("HEAD",), ("--cached",)]:
            check(not readback("git", "diff", *args, "--name-only", cwd=repo), "tracked reference files or index changed")

    check_tracked_files()
    fonts = Path(os.environ["CRAFT_FONTS_DIR"])
    corpus = repo / ".test-inputs/photocraft/corpus"
    check(fonts.is_absolute() and readback("git", "rev-parse", "HEAD", cwd=fonts) == FONTS_HEAD, "wrong Gate font input")
    check(Path(os.environ["CRAFT_PSD_CORPUS"]) == corpus and any(corpus.iterdir()) and any((repo / "corpus").iterdir()), "missing source-local corpus")
    check(any(Path(os.environ["CRAFT_PDF_TEST_FONT_DIR"]).iterdir()), "missing PDF test fonts")
    output.mkdir()
    target.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never")
    env.pop("PROPTEST_CASES", None)
    check(all(env.get(key) == value for key, value in {
        "CRAFT_HOSTILE_DIVISOR": "1", "PROPTEST_RNG_SEED": "424242", "WGPU_BACKEND": "vulkan",
        "CRAFT_PRINT_REQUIRE_QUEUE": "0", "CRAFT_FONTS_REQUIRED": "1",
    }.items()), "unexpected Full native test environment")
    config = [] if arm == "baseline" else ["--config", f"profile.dev.package.craft-pdf.opt-level={level}"]
    result = {
        "source": HEAD,
        "lock_sha256": hashlib.sha256((repo / "Cargo.lock").read_bytes()).hexdigest(),
        "toolchain": readback("rustc", "-vV", cwd=repo),
        "runner_image": env.get("ImageVersion"),
        "runner_arch": env.get("RUNNER_ARCH"),
        "runner_cpu_count": os.cpu_count(),
        "profile": arm,
        "pdf_opt_level": level,
        "modes": {},
    }
    for mode, feature_args in MODES.items():
        log = output / f"{mode}.log"
        command = ["cargo", *config, "test", "--workspace", *feature_args, "--locked", "--message-format=json-render-diagnostics"]
        print(f"{arm}/{mode}: {' '.join(command)}", flush=True)
        start = perf_counter()
        with log.open("w", encoding="utf-8") as record:
            with subprocess.Popen(command, cwd=repo, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace") as process:
                for line in process.stdout:
                    record.write(line)
                    if not line.startswith('{"reason":'):
                        print(line, end="", flush=True)
                check(process.wait() == 0, f"{mode} cargo test failed")
        duration = perf_counter() - start
        evidence = read_evidence(log, repo, level, env)
        if mode == "all-features":
            crypt = [status for suite, name, status in evidence["cases"]
                     if suite[0] == "crates/pdf/Cargo.toml" and name.startswith("integration::crypt::")]
            check(crypt == ["ok"] * 21, "the full all-features run did not pass all 21 calibrated PDF crypt cases")
        result["modes"][mode] = {"seconds": duration, **evidence}
        print(f"{arm}/{mode}: {duration:.2f}s, {len(evidence['cases'])} case results, {len(evidence['examples'])} example artifacts", flush=True)
    check_tracked_files()
    (output / "result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


def compare(artifacts):
    before, after = (
        json.loads((artifacts / f"craft-libs-pdf-workspace-{arm}-ubuntu-24.04/result.json").read_text(encoding="utf-8"))
        for arm in ARMS
    )
    for key in ("source", "lock_sha256", "toolchain", "runner_arch"):
        check(before[key] == after[key], f"comparison inputs differ: {key}")
    check((before["pdf_opt_level"], after["pdf_opt_level"]) == ("0", "1"), "profile mismatch")
    for mode in MODES:
        a, b = before["modes"][mode], after["modes"][mode]
        for key in ("suites", "cases", "examples"):
            check(a[key] == b[key], f"{mode} changed {key}; inspect archived case and build records")
        docs = sum(suite[0] == "doctest" for suite, _, _ in a["cases"])
        ordinary = sum(not example[2] for example in a["examples"])
        print(f"- {mode}: {len(a['cases'])} identical case outcomes ({docs} doctests), {ordinary} ordinary linked examples. "
              f"Baseline {a['seconds']:.2f}s, opt-level 1 {b['seconds']:.2f}s.")
    print(f"- Separate runner instances. Image versions {before['runner_image']} and {after['runner_image']}, "
          f"logical CPUs {before['runner_cpu_count']} and {after['runner_cpu_count']}. Timings are descriptive.")


if __name__ == "__main__":
    operation, *args = sys.argv[1:]
    if operation == "run":
        run(args[0], *(Path(arg).resolve() for arg in args[1:]))
    elif operation == "compare":
        compare(Path(args[0]))
    else:
        raise ValueError(operation)
