# JD Lean

Collect links in one place, inspect a package and choose what to transfer. JD Lean is an independent Windows download manager with a Rust transfer queue and a Slint interface.

**0.10.2 for Windows x64** · [Build guide](BUILDING.md) · [Site support](docs/support.md) · [Benchmarks](docs/benchmarks.md) · [Licence](LICENSE)

![JD Lean with a sample download package expanded into files](docs/images/downloads.png)

## First transfer

1. Build the [Windows app](BUILDING.md). Use **Add** to paste a link you have permission to download, or enable **Clipboard** to pick up newly copied links while the app runs.
2. Open **LinkGrabber**. Review the destination, file name, account and quality where applicable. A supported folder or playlist can be listed with **Expand**. This contacts the provider and can create several paused entries.
3. Select just the files you want and choose **Start**. Use **Pause** before changing plans. The queue retains its state between launches.
4. Double-click an item to open its folder. JD Lean selects a completed file when it is available. The [optional Explorer Native integration](BUILDING.md#explorer-native) uses a verified local executable.

### Two ways to review a package

Use **Table** to read progress and status across packages. Use **Split** to keep packages on the left while selecting individual files on the right. Use the file type checklist and sort menu to narrow a long queue.

![Split view with three sample files selected](docs/images/split.png)

*The interface captures use example downloads. Speeds in the screenshots are illustrative. See the [measured workloads](docs/benchmarks.md) for timings.*

## What runs locally

Rust handles queue persistence, URL classification, supported folder listings, transfer workers, retry and resume logic, file checks and archive handling. No Java installation or JDownloader process is required for the native workflows. A recognised site can still need a separate resolver, account, verification step or a provider-specific update. [Coverage and limits](docs/support.md) explain the distinction.

**Privacy.** Copied URLs may include private access parameters. Turn clipboard collection off when copying sensitive material. Title and filename lookups can contact the destination even while a transfer is paused. Never share queue files, account stores, session files or unredacted logs in a bug report.

## Development

[Contributing](CONTRIBUTING.md) · [Build dependencies](docs/dependencies.md) · [Third-party notices](THIRD-PARTY-NOTICES.md)

JD Lean is distributed under [GPL version 3 only](LICENSE). The vendored MEGA client retains its upstream licence options. This is an independent project. It does not include JDownloader, its binaries or the complete JDownloader plugin catalogue.
