# Security

Please report security problems privately through **Report a vulnerability** on the
[Security](../../security) tab, not as a public issue. Only the latest release gets fixes.

Areas where reports are especially welcome:

- the local connection between browser and app (`core/src/ipc.rs`, `core/src/native_host.rs`)
- file names and paths that come from servers or torrents (`core/src/files.rs`, `core/src/torrent.rs`)
- the handling of cookies in the browser extension (`extension/`)
