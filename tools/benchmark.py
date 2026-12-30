"""Run JD Lean's three offline Rust workloads on generated links."""
import argparse
import csv
from pathlib import Path
import re
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[1]

def test(name):
    result = subprocess.run(
        ["cargo", "test", "--release", "--frozen", name, "--",
         "--ignored", "--nocapture", "--test-threads=1"],
        cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace"
    )
    if result.returncode or "test result: ok. 1 passed;" not in result.stdout:
        raise SystemExit(result.stderr[-1200:] + result.stdout[-800:])
    return result.stdout

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("jd-samples.csv"))
    args = parser.parse_args()
    samples = [[] for _ in range(7)]
    for case, key, width in [("plugin_workload", "TIMES", 4), ("row_workload", "ROWS", 2)]:
        rows = re.findall("JDLEAN_" + key + r",([0-9,]+)", test(case))
        if len(rows) != 7:
            raise RuntimeError(f"Expected seven measurements from {case}")
        for i, row in enumerate(rows):
            num, *data = map(int, row.split(","))
            if num != i + 1 or len(data) != width:
                raise RuntimeError("Unexpected workload format")
            samples[i].extend(data)
    for i in range(8):
        result = re.search(r"JDLEAN_IMPORT,(\d+),(\d+),(\d+)", test("saved_lists_workload"))
        if result is None:
            raise RuntimeError("No import measurements")
        if i:
            samples[i-1].extend(map(int, result.groups()))
    header = ["routing_us", "parse_us", "collect_us", "reopen_us", "eager_us",
              "lazy_us", "downloads_us", "linkgrabber_us", "restore_us"]
    with args.output.open("x", encoding="utf-8", newline="") as out:
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(["round", *header])
        writer.writerows([i, *sample] for i, sample in enumerate(samples, 1))
    for label, values in zip(header, zip(*samples)):
        print(label, statistics.median(values))

if __name__ == "__main__":
    main()
