# JD Lean 0.10.2

- Collect supported links in LinkGrabber and expand recognised folders and playlists on request. New children stay paused for review.
- Review multiple files using a package table or split view. Slint rows are generated on demand.
- Includes provider-specific metadata and transfer handling, limited static DASH and HLS workflows, optional external media resolution and verified Explorer Native integration.
- This source distribution includes the modified MEGA crate and synthetic fixtures. Account-backed and live-site behaviour needs separate validation.

## Source review update

- Clipboard and automatic name lookups remain on by default. The toolbar, LinkGrabber, settings and help explain when lookups can contact a site before Start. Existing preferences are preserved.
- Updated ZIP handling and the dependency lockfile. Unreadable ZIP entry names now return an error during extraction or import.

[Build guide](BUILDING.md) · [Coverage](docs/support.md) · [Measurements](docs/benchmarks.md)
