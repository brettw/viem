#!/usr/bin/env python3
"""Measure Viem --diff through the live pane's first draw in fresh macOS processes."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import statistics
import subprocess
import tempfile
import time

from validation_support import ROOT, build_lock, input_identity


def source(changes):
    """One 20-line C++ function per potential hunk, changing only a numeric literal."""
    code = """#include <algorithm>
#include <cmath>
#include <vector>

namespace signals {
struct Sample {
    double value;
    double weight;
};

"""
    for i in range(249):
        code += f"""// Compute the weighted response for channel {i}.
double response_{i}(const std::vector<Sample>& samples) {{
    constexpr double threshold = {100 + i + (i in changes)}.0;
    double total = 0.0;
    double weight = 0.0;
    for (const auto& sample : samples) {{
        if (!std::isfinite(sample.value) || sample.weight <= 0)
            continue;
        const auto clipped = std::clamp(sample.value, -threshold, threshold);
        total += clipped * sample.weight;
        weight += sample.weight;
    }}
    if (weight == 0.0) {{
        return 0.0;
    }}
    const double mean = total / weight;
    constexpr double noise_floor = {i % 9}.0;
    return std::abs(mean) > noise_floor ? mean : 0.0;
}}

"""
    code += """using Response = double (*)(const std::vector<Sample>&);

double average(const std::vector<Sample>& samples, const std::vector<Response>& channels) {
    double result = 0;
    for (auto channel : channels)
        result += channel(samples);
    return channels.empty() ? 0 : result / channels.size();
}

} // namespace signals
"""
    assert code.count("\n") == 5000
    return code.encode()


CHANGES = {"near": {0, 1}, "far": {0, 248}, "many": set(range(249))}


def launch(executable, run, report, changes, collapsed, syntax):
    profile = run / "profile"
    profile.mkdir(parents=True)
    (profile / "config.json").write_text(json.dumps({"version": 1, "diff": {"collapseContext": collapsed}}))
    # Disable the detected language on open, keeping the same filename and Code views.
    (profile / "startup.viem").write_text("" if syntax else "autocmd BufReadPost * set syntax=OFF\n")
    repo = run / "repo"
    repo.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    fixture = repo / "signals.cpp"
    fixture.write_bytes(source(set()))
    for args in (["init", "-q"], ["add", fixture.name]):
        subprocess.run(["git", *args], cwd=repo, env=env, check=True)
    fixture.write_bytes(source(changes))
    env.update(VIEM_CONFIG_DIR=str(profile), VIEM_INSTANCE_DIRECTORY=str(run / "instance"),
               VIEM_STARTUP_DOCUMENT=str(fixture), VIEM_STARTUP_REPORT=str(report), VIEM_STARTUP_EXIT="1")
    command = [executable] + (["--diff"] if changes else []) + [fixture]
    with report.with_suffix(".log").open("w") as log:
        env["VIEM_STARTUP_LAUNCH_TIME"] = str(time.time() - 978307200)
        subprocess.run(command, cwd=repo, env=env, stdout=log, stderr=log, timeout=60, check=True)
    return json.loads(report.read_text())


def timings(result):
    # Each syntax call is synchronous. Count the initial, pre-comparison
    # waits separately from the ones for the installed comparison.
    starts = {}
    times = {"firstDraw": result["processToFirstDrawMilliseconds"],
             "syntaxWait": 0, "syntaxAfterSync": 0}
    synced = False
    for event in result["events"]:
        name, ms = event["name"], event["milliseconds"]
        if name == "diff.sync.end":
            synced = True
        phase, _, edge = name.rpartition(".")
        if phase not in ("syntax.wait", "diff.list", "diff.load", "diff.base", "diff.compute", "diff.sync"):
            continue
        if edge == "begin":
            starts[phase] = ms
        elif edge == "end":
            elapsed = ms - starts.pop(phase)
            if phase == "syntax.wait":
                times["syntaxWait"] += elapsed
                if synced:
                    times["syntaxAfterSync"] += elapsed
            else:
                times[phase] = times.get(phase, 0) + elapsed
    if result.get("diff") and not {"diff.list", "diff.load", "diff.compute", "diff.sync"} <= times.keys():
        raise ValueError("Missing diff timings")
    if starts or result["events"][-1]["name"] != "editor.firstDraw":
        raise ValueError("Incomplete startup trace")
    return times


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    if not 1 <= args.runs <= 20:
        parser.error("--runs must be between 1 and 20")
    executable = ROOT / ".build/release-app/Viem.app/Contents/MacOS/Viem"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    summary = {"platform": platform.platform(), "executable": str(executable), "sourceSha256": input_identity("native"),
               "binarySha256": digest(executable.read_bytes()), "bytes": len(source(set())),
               "baseSha256": digest(source(set())), "scenarios": {}}
    cases = [(name, collapsed, syntax) for name in CHANGES for collapsed in (True, False) for syntax in (True, False)]
    cases += [("single", False, syntax) for syntax in (True, False)]
    rng = random.Random(1234)
    with tempfile.TemporaryDirectory(prefix="viem-diff-") as scratch:
        for index in range(args.runs):
            rng.shuffle(cases)
            for position, (name, collapsed, syntax) in enumerate(cases):
                changes = CHANGES.get(name, set())
                context = ("-collapsed" if collapsed else "-expanded") if changes else ""
                language = "cpp" if syntax else "none"
                key = f"{name}{context}-{language}"
                report = output / f"{key}-{index+1}.json"
                run = Path(scratch).resolve() / str(index * len(cases) + position)
                result = launch(executable, run, report, changes, collapsed, syntax)
                diff = result.get("diff")
                if changes:
                    expected = dict(hunks=len(changes), collapsed=collapsed, aligned=True, language=language)
                    if not diff or any(diff[k] != v for k, v in expected.items()):
                        raise ValueError(f"Unexpected comparison in {report}: {diff}, expected {expected}")
                values = timings(result)
                scenario = summary["scenarios"].setdefault(key, {
                    "sha256": digest(source(changes)), "runs": []})
                scenario["runs"].append({"report": report.name, "width": result["width"], "height": result["height"],
                                         "diff": diff, "milliseconds": values})
                print(f"{index + 1} {key}: {values['firstDraw']:.1f} ms", flush=True)
    if digest(executable.read_bytes()) != summary["binarySha256"]:
        raise RuntimeError("Release binary changed during measurement")
    for key, scenario in sorted(summary["scenarios"].items()):
        runs = [run["milliseconds"] for run in scenario["runs"]]
        medians = {k: statistics.median(r[k] for r in runs) for k in runs[0]}
        scenario["medianMilliseconds"] = medians
        print(key, " ".join(f"{k}={v:.1f}" for k, v in medians.items()))
    (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    with build_lock():
        main()
