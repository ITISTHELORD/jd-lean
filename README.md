# JD Lean 0.10.2

A Windows download manager built in Rust and Slint. LinkGrabber collects new links while monitoring is enabled. Review the paused entries, use **Expand** for supported collections and start only the items you choose. The app supports package views, multi-file selection, file-type filters, host-specific handlers, a persistent queue and optional Explorer Native integration.

## Build and test

Use Windows x64, a recent stable Rust MSVC toolchain, Visual C++ build tools and the Windows SDK.

```powershell
cargo test --locked
cargo build --locked --release
```

See [build notes](BUILDING.md) for optional tools and integration checks. The `qa/` directory contains generated fixtures. Links are classified by capability. Recognising a domain does not establish that every page, account or transfer works. Use only material you are authorised to download.

## Scope of this private source snapshot

- Source, Cargo lockfile, app resources and the test fixtures are included.
- Accounts, queue data, clipboard history, private links, application binaries and optional media executables are excluded.
- Optional helpers and site availability affect which transfers work. The native app is independent of JDownloader and does not implement its entire plugin library.
- The modified MEGA crate is bundled with its [MIT](vendor/mega/LICENSE-MIT) and [Apache 2.0](vendor/mega/LICENSE-APACHE) notices. Consult the respective upstream projects for other dependency terms. No project-wide public licence is granted by this snapshot.
