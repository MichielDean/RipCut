# Changelog

## [0.4.0](https://github.com/MichielDean/RipCut/compare/v0.3.13...v0.4.0) (2026-12-16)


### Features

* **ci:** adopt release-please for version calculus and drop the homegrown bump scripts ([#28](https://github.com/MichielDean/RipCut/issues/28)) ([9a5549a](https://github.com/MichielDean/RipCut/commit/9a5549a32d541d4518494e4e2db9a6f2ea8cdcd9))
* **ci:** run release-please with a PAT so GITHUB_TOKEN's PR-creation restriction never applies ([#34](https://github.com/MichielDean/RipCut/issues/34)) ([ce4d302](https://github.com/MichielDean/RipCut/commit/ce4d302f06889509b96f264114c99b1f987f9552))


### Bug Fixes

* **ci:** capture the version digits for the Cargo.toml updater and drop the lock regex ([#37](https://github.com/MichielDean/RipCut/issues/37)) ([9f224f6](https://github.com/MichielDean/RipCut/commit/9f224f6c40ab39eccd3a3181e07778995aab5fa3))
* **ci:** give the generic updaters version capture groups and quote the PR list ([#36](https://github.com/MichielDean/RipCut/issues/36)) ([9779a1e](https://github.com/MichielDean/RipCut/commit/9779a1ec3eb7f40cda3bf355350eb8b971857d84))
* **ci:** key the release-please root package by path ([#32](https://github.com/MichielDean/RipCut/issues/32)) ([278e35d](https://github.com/MichielDean/RipCut/commit/278e35d29c086d381d99906a18bc115abc78c985))
* **ci:** pin the release-please manifest to the current released version ([#30](https://github.com/MichielDean/RipCut/issues/30)) ([18685d6](https://github.com/MichielDean/RipCut/commit/18685d6e97f4e8f4992c84c44d91b864ccc9bffc))
* **ci:** point the release-please ripcut package at the repo root path ([#31](https://github.com/MichielDean/RipCut/issues/31)) ([2dfb993](https://github.com/MichielDean/RipCut/commit/2dfb993a8ebda39130ee581cd75fb7636576a641))
* **ci:** switch the release-please package to the simple release type ([#40](https://github.com/MichielDean/RipCut/issues/40)) ([ed3ab4c](https://github.com/MichielDean/RipCut/commit/ed3ab4c6f2f64ef098920ee090c6ceaec52ba30e))
* **ci:** use an x-release-please-version annotation hint in Cargo.toml for the release bump ([#39](https://github.com/MichielDean/RipCut/issues/39)) ([b7ef9bd](https://github.com/MichielDean/RipCut/commit/b7ef9bd755a00c8a12a0012e94816ccdeb54f179))
* **ci:** use the json extra-file updater in the release-please config ([#33](https://github.com/MichielDean/RipCut/issues/33)) ([0b78b08](https://github.com/MichielDean/RipCut/commit/0b78b08e2b7c5e10a132fa0e3bbcb2177cba2d20))
* **ci:** use the rust release type so Cargo.toml bumps come from release-please itself ([#38](https://github.com/MichielDean/RipCut/issues/38)) ([5ac9883](https://github.com/MichielDean/RipCut/commit/5ac9883f678bed12de889dd9f3222effe9778203))
