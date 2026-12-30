# Building JD Lean 0.10.2

[Overview](README.md) · [Supported workflows](docs/support.md) · [Benchmarks](docs/benchmarks.md)

## Compile

Use Windows x64, stable Rust for MSVC, the Visual Studio C++ Build Tools and a Windows SDK. The first Cargo build downloads dependencies listed in [Cargo.lock](Cargo.lock). No media helper, browser or account is required to compile.

~~~powershell
cargo build --release --locked
cargo test --release --locked -- --test-threads=1
~~~

By default the executable is `target\release\jd-lean.exe`. A warning about an unused event structure in the vendored client can appear. Keep the executable in a folder you control.

## Offline interface preview

The built-in preview operates on generated content in a dedicated directory. Do not put a marker in your normal installation. The app closes the preview after its UI checks, leaving example screenshots.

~~~powershell
$app = (Resolve-Path .\target\release\jd-lean.exe).Path
$dir = Join-Path $env:TEMP ('jd-preview-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
New-Item -ItemType File -Path (Join-Path $dir 'bench.marker') | Out-Null
$preview = Start-Process -FilePath $app -WorkingDirectory $dir -ArgumentList '--preview' -Wait -PassThru -WindowStyle Hidden
$preview.ExitCode
Get-ChildItem -LiteralPath $dir -Filter *.png
~~~

## Explorer Native

Windows Explorer is the default fallback. To use your own Explorer Native 0.8.2 build, compile it separately and place the release folders side by side. The example uses the folder containing the JD Lean checkout as their common parent.

~~~powershell
$explorer = Join-Path $PWD '..\Explorer Native 0.8.2\Explorer Native.exe'
$env:JD_EXPLORER_082_SHA256 = (Get-FileHash -LiteralPath $explorer -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
cargo build --release --locked
~~~

Only set the hash after verifying the file you built and intend to use. Put the JD Lean executable in its own versioned folder next to `Explorer Native 0.8.2`. A separately built 0.8.1 can use `JD_EXPLORER_SHA256`. The 0.8.2 match takes priority. Unset the build variables when finished.

## Optional media tools

The source archive includes no media tools. The resolver in [hosts.rs](src/hosts.rs) checks the expected SHA-256 of `media-tools\yt-dlp.exe` beside the executable. It expects a specific release and can use Node.js in Program Files. [transfer.rs](src/transfer.rs) checks `C:\ffmpeg\bin\ffmpeg.exe` for supported muxing operations. A different build can legitimately have a different hash. Review the release, provenance and tests before updating a pin. Never disable verification to work around an error.

The three generated media tests require the matching FFmpeg. The larger interruption test uses approximately 215 MiB of temporary payload. After the tool checks and an initial build, run the extended suite from a disposable checkout.

~~~powershell
cargo test --release --frozen -- --include-ignored --test-threads=1
~~~

The offline checks exercise deterministic responses, synthetic files and loopback transfers. They require no account or private link. A normal app launch has different behaviour, including the user's saved queue and optional clipboard monitoring.
