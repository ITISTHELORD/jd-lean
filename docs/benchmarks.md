# JD Lean 0.10.2 queue and listing tests

[Overview](../README.md) · [Raw CSV](benchmarks/windows.csv) · [Run script](../tools/benchmark.py)

## Results

| Step | Median | Fastest to slowest |
| --- | ---: | ---: |
| Classify 19,050 generated links | 38.342 ms | 28.533–45.856 ms |
| Parse a 5,000-link directory page | 34.713 ms | 28.466–44.021 ms |
| Collect 5,000 paused links | 199.875 ms | 195.070–218.063 ms |
| Reopen the 5,000-link queue | 181.245 ms | 170.961–190.322 ms |
| Eager refresh of 19,050 display rows | 34.373 ms | 32.927–38.940 ms |
| On-demand refresh of the same rows | 8.826 ms | 8.388–10.260 ms |
| Import 15,370 saved download records | 184.956 ms | 168.619–192.856 ms |
| Add 3,680 saved LinkGrabber records | 122.422 ms | 113.388–138.771 ms |
| Reopen and check the combined queue | 119.774 ms | 100.322–129.536 ms |

## Method

The Rust harness used generated addresses, HTML and saved entries. Each task had a warm-up and seven recorded samples. The raw CSV uses microseconds. The runner reports each independently measured phase in milliseconds here. A row in the CSV combines the same ordinal observation from separate workloads.

The display test changed the selection, refreshed either an eager model or the on-demand Slint model, requested the first 40 rows and checked sample rows for equality. Eager ran first. Queue checks verified counts, pause state, duplicate handling and reloading. The restore timer covers the open call. Assertions run afterwards.

The 31 December 2026 run used one Windows 11 Home Insider Preview PC, build 26320, with an AMD Ryzen 9 7900 and 31.1 GiB of usable RAM. Rust 1.100.1, the Windows x64 MSVC target and Python 3.14.7 were used. The system was in normal use. These local results reflect a warm filesystem. Performance varies with background load and hardware.

This measures model preparation, parsing and persistence. It cannot predict internet throughput, provider availability, rendered frame rate or authenticated account performance. No external website or user queue was needed.

## Reproduce

Run from the root of a fresh checkout. The script creates temporary fixtures and refuses to overwrite an existing CSV. Choose a fresh output name for another run.

~~~powershell
cargo test --release --locked -- --test-threads=1
py -3.14 -I -B tools/benchmark.py --output jd-samples.csv
~~~

## Other verification

All 180 release tests passed with optional checks enabled, including the three workloads, a generated 215 MiB loopback transfer interrupted partway through and local media fixtures using a separately installed verified FFmpeg. The default suite passed 173 tests with seven opt-in cases skipped. The interface preview rendered generated downloads.
