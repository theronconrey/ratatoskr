# Loro, as vendored for the web client

These files are the `web/` directory of the npm package `loro-crdt` version
1.21.3, unchanged: Loro's document engine compiled to WebAssembly, with its
JavaScript wrapper. They are the same engine, at the same version, as the
`loro` crate the server uses.

- Source: <https://www.npmjs.com/package/loro-crdt/v/1.21.3>, built from
  <https://github.com/loro-dev/loro>.
- Licence: MIT, in `LICENSE`.
- `SHA256SUMS` lists the files as they were taken from the package. Check
  them with `sha256sum -c SHA256SUMS` in this directory.
- Left out: the TypeScript declarations and the source map.

To move to another version, replace the files from the new package's `web/`
directory, regenerate `SHA256SUMS`, update the asset list in
`crates/toskr-server/src/web.rs`, and keep the `loro` crate at the same
version. The decision to vendor a prebuilt build is recorded in
`docs/roadmap/decisions/web-client.md`.
