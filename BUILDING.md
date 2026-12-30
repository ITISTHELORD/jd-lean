# Building JD Lean 0.10.2

To reveal files in Explorer Native, build that app first and put the two versioned folders side by side. Set the expected companion hashes in the same PowerShell session before compiling JD Lean. Omit a hash assignment for a release you don’t have. JD Lean looks for 0.8.2 first, then 0.8.1. Without a verified match it uses Windows Explorer.

```powershell
$current = '..\Explorer Native 0.8.2\Explorer Native.exe'
$env:JD_EXPLORER_082_SHA256 = (Get-FileHash -LiteralPath $current -Algorithm SHA256).Hash.ToLowerInvariant()
$native = '..\Explorer Native 0.8.1\Explorer Native.exe'
$env:JD_EXPLORER_SHA256 = (Get-FileHash -LiteralPath $native -Algorithm SHA256).Hash.ToLowerInvariant()
```

The example is relative to the build directory. Adjust the input path to point at the actual Native build. At runtime the lookup is always relative to JD Lean.exe in its own versioned folder.

Build from this directory using `cargo build --release --frozen` with the cached Rust toolchain and dependencies. Run `cargo test --release --frozen -- --include-ignored --test-threads=1` for the complete suite, including an isolated 215 MiB temporary test and local FFmpeg muxing. For the offline user interface checks, run `JD Lean.exe --preview` in an empty test directory containing a file named `bench.marker`. Keep that marker out of the release and your own working folders.

This build treats the optional MEGA achievements flag as metadata and checks the session by resuming it directly with MEGA. Invalid setup data, truncated local sessions and short key fields fail before unsafe indexing. The session format stays compatible.

The test fixture in qa/mega_fixture.json contains synthetic data. The corresponding Rust tests use a temporary Windows-protected profile and a loopback server without reading real account files.

This is a Windows x64 Rust and Slint project. The queue, link validation, ranged file workers, limiting, verification, persistence and ZIP, 7z and RAR extraction are implemented in Rust. Direct transfers use Windows WinHTTP. Filename probes use reqwest with pinned public DNS results. The separate installed JDownloader application supplies the original Java feature set. No JDownloader binaries or configuration are distributed here.

## New in 0.10.2

The public folder parsers follow explicit pagination on supported templates. Bunkr accepts numbered pages. Expand also handles embedded YouTube playlists and visible video links on supported IMDb lists. Windows file version metadata now matches the application version.

## Included from 0.10.1

Rust validates interrupted media transfers, supports a limited static DASH profile and expands selected collections on request. The public channel and playlist adapter uses 500-position pages. The original clients and account data stay separate. See Guide.md and Feature coverage.md for limits.

## New in 0.10.0

- `src/expand.rs`, `collection_queue.rs` and `plugins.rs` separate user-triggered listings from the transfer queue. Transactions preserve paused parents on lookup or persistence errors. Protected saved lists have their own batch size independent of online limits.
- `src/support.rs`, `panel.rs` and `standalone.rs` report routing, saved-list counts and optional local tools. The public domain lists are hints for identifying shared page layouts. No Java bytecode is embedded. The saved-list audit reads only the two protected local copies. Its export contains service names, methods and counts.
- `src/provider_fixture.rs` is compiled only in tests. It exercises URL and request construction against synthetic replies. No production transport code can activate the mock.
- `src/transfer_rows.rs` holds a Slint row model with display fields only. An ignored benchmark compares the eager and on-demand renderers using the same inputs. Other opt-in benchmarks cover saved-list ingestion, routing and parsing.
- To repeat these elapsed times with no external requests, run `cargo test --release --frozen -- --ignored --nocapture --test-threads=1 plugin_workload saved_lists_workload row_workload`. Use a separate Windows desktop for any interactive trials.


Use a current stable Rust MSVC toolchain with the Windows SDK and Visual Studio C++ build tools. From the directory containing Cargo.toml run the following in PowerShell.

```powershell
cargo test --locked --release
cargo build --locked --release
```

With a default target directory, the executable is `target\release\jd-lean.exe`. No Java runtime is required for direct file transfers. See Guide.md for expected behavior.

## Browser and profile checks

The Windows listener uses a message-only window. Test modes never collect browser copies. The application opens directly to setup with `--accounts` or to the YouTube panel with `--youtube`. With a bench.marker in the working directory and the media-tools directory beside the binary, `--public-services` writes service status and elapsed time to services.txt. It has no access to the profile book or saved links. No command-line option takes credentials. See Guide.md for the JSON service-count input.

## Integrations

The local copy of the Rust mega 0.8.0 client in vendor/mega (MIT or Apache 2.0, licenses included) handles MEGA's authenticated API and integrity-checked transfers. JD Lean uses HTTPS with redirects disabled for the sign-in flow and opens a fresh HTTP/1.1 connection per request. Local library changes preserve the HTTP status, failure category and phase without including server text or account data. Only an explicit temporary request-level EAGAIN during connection setup can cause a second setup request. JD Lean never retries the password step automatically. The local manifest excludes upstream example and test targets. An upstream unused-event warning is expected. Synthetic loopback tests exercise account rejection, HTTP failures and a request for two-factor authentication. The dedicated TorBox submission uses reqwest, while list and download GETs use WinHTTP. Tests cover synthetic metadata, validators, queue persistence, UI callbacks and local transfers. Authenticated services require separate user testing. See Guide.md and Feature coverage.md.

## Optional YouTube resolver

For a personal build, copy the media-tools directory from the local release beside the EXE. The source archive includes no external binaries. The Rust host adapter verifies SHA-256 for the [2026.12.12 Windows release of yt-dlp](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12) before use. The application does not update the helper automatically. See src/hosts.rs for the expected digest and format constraints.

An installed FFmpeg executable with the expected SHA-256 in src/transfer.rs is needed only for split MP4 and M4A tracks. The test `cargo test --release synthetic_tracks_round_trip -- --ignored` generates half a second of local video and audio, serves both on loopback and checks the combined file and collision handling. The test uses no YouTube session or video. `--public-video-metadata` in a bench.marker folder checks Big Buck Bunny metadata without invoking a transfer.

The optional `--quality-sample` test uses three public metadata requests for the same public video with Auto, a 1080p ceiling and M4A. It requires bench.marker and the same media-tools folder. No media is transferred by these checks.

## YouTube transfer regression

To check a short signed-out public sample on a machine with the verified media helper, use `--retry-sample` in a fresh bench.marker test folder. This tests the same transfer code with a short byte limit, verifies signatures and SHA-256, and removes the sample directory. The default clip is Big Buck Bunny. The optional second argument is a public video ID. The report in retry-check.txt includes only the track type, method, byte count and status. This sample test is intended for MP4 formats. No account is used.

The Firefox shortcut in src/engine.rs assumes Firefox Nightly in Program Files and the local Nightly Lean profile. It does not retrieve the browser’s cookies.
