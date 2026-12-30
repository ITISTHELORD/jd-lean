# Site support and limits

[JD Lean](../README.md) · [Building](../BUILDING.md)

A recognised domain tells JD Lean which handler to try. Listing a package, reading a title, authorising a request and transferring bytes are separate steps. Test with your own files before relying on any provider for a migration.

| Input | What to expect | A common limit |
| --- | --- | --- |
| Direct HTTP or HTTPS file | Name lookup, pause and resume, optional range requests | The server must support continuing a partial response. An expired link may need to be refreshed. |
| Public directory and supported album links | **Expand** parses recognised templates and builds paused entries | Login pages, changed markup and unsupported pagination can interrupt a listing. |
| Bunkr and GoFile | Dedicated public listing or file handlers on supported URLs | The provider can change domains or require an account or approval. |
| MEGA | Public file and folder links, optional account support through the vendored client | Quotas, missing link information, account and second-factor requirements still apply. |
| TorBox | Account-backed provider requests on supported routes | Use a service account you control. Availability and limits depend on that service. |
| Internet Archive | Recognised item or file routes and optional account support | Access depends on the item and your permissions. |
| YouTube | Metadata, quality choices and supported playlist expansion, with an external media resolver for transfers | Resolving a title does not guarantee playback or a downloadable stream. Some formats need FFmpeg. |
| Supported HLS and static DASH | Selected unencrypted playlists, segments and tracks | Live, encrypted and unsupported manifest variants are outside the tested scope. |

The browser action for YouTube targets an existing Firefox Nightly setup with a Nightly Lean profile. Use your normal browser if that local setup is absent. Account details and browser sessions are not supplied in the source.

## Before replacing another downloader

1. Keep the original application, account setup and queues intact during review.
2. Compare the **Plugins** view with a short list of the services you actually use. Classification alone is insufficient to confirm support.
3. Try a small permitted file, pause and resume it, then check the result against the publisher's checksum if one is available.
4. Repeat with any account, playlist or extraction workflow you need. Keep separate backups until each has been verified.

When reporting a problem, include the app version, route, visible error and whether failure happened during lookup, collection or download. Use a generated or public test case you have permission to share. Omit private URLs and sign-in information.
