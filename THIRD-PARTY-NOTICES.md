# Third-party notices

## Application

Copyright (c) 2026 ITISTHELORD. JD Lean is free software. You can redistribute it and modify it under the terms of the GNU General Public License, version 3 only, as published by the Free Software Foundation. It comes without warranty. See the [complete licence](LICENSE).

The Slint components are used under the GPL-3.0-only option in their [declared package terms](docs/dependencies.md). No commercial Slint entitlement is assumed.

## Vendored client

The [MEGA Rust client](https://github.com/Hirevo/mega-rs) 0.8.0 is included under [vendor/mega](vendor/mega). Copyright 2023 Nicolas Polomack. Its original [MIT](vendor/mega/LICENSE-MIT) and [Apache 2.0](vendor/mega/LICENSE-APACHE) licence files are preserved. Local changes include client error reporting, validation of incomplete session data, handling optional response fields and project-specific build configuration. The client now imports the same integer type directly from its existing dependency, removing an unused library dependency.

## External programs and services

The Windows build consumes the [locked dependency graph](docs/dependencies.md). Independently installed programs such as Node.js, yt-dlp, FFmpeg, Firefox, Explorer Native and JDownloader retain their own licences. Their executables, user data and credentials are excluded from this source. Before distributing a compiled bundle, check every included tool and native component against its actual build options.

Service and product names identify compatibility targets. No affiliation, endorsement, availability or right to access third-party content is implied.
