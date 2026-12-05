# The update feed (until 0.2.0)

Copies of Queqiao built from 2026-11-29 to 2026-12-05 look here for a newer version, at
`https://raw.githubusercontent.com/GuoWQ222/Queqiao/main/update/`. When that cannot be reached, they ask the account
server, which keeps the same files. Later builds read the shared `update` folder on the cloud drive releases are
published to (`queqiao_update::FEED`, docs/DEVELOPMENT.md); the first release there also puts its manifests here,
naming the cloud drive's downloads, so that the earlier copies move over to it.

- `queqiao-update.json`: Windows (`queqiao-setup-<version>.exe`)
- `queqiao-update-deb.json`: the .deb
- `queqiao-update-rpm.json`: the .rpm
- `queqiao-update-apk.json`: the Android app (`queqiao-<version>.apk`; on the cloud drive only)

Each manifest names its version, its installer's file name, size and SHA-256, and where the installer is downloaded
(from 0.3.0 on, the version's shared folder on the cloud drive). Each `.sig` is an Ed25519 signature over the manifest's exact
bytes, by Queqiao's release key (public key `816a700b5eb3be714124368e8748ad214749628f330d43b2e64ad6130b98f0aa`, built
into every program). A program takes only a manifest that this key signed, and only an installer with the manifest's
size and SHA-256. Never edit these files by hand: write them with `queqiao-setup release` and `release-package`
(docs/DEVELOPMENT.md).

The manifests here are 0.3.0's, the first release on the cloud drive, the same files as in its `update` folder: the
copies that read this folder find 0.3.0 and download it from the cloud drive, and later versions are found there. The
Android app's manifest is not here: Android builds that read this folder have no self-update.
