# Changelog

## v0.1.2


### Fixes
- Verify Homebrew upgrades on preconfigured runners (#5)


## v0.1.1


### Other changes
- Fix Intel Homebrew linking and document installation (#2)

* docs: add Homebrew installation instructions

* fix: keep Intel OpenSSL libraries private

* fix: migrate existing Homebrew Intel install block
- Prepare v0.1.1
- Merge pull request #4 from aRustyDev/rc/v0.1.1

Release v0.1.1


## v0.1.0


### Other changes
- Initial commit
- Implement Rust OKF CLI and graph engine
- Merge pull request #1 from aRustyDev/codex/rust-okf-implementation

Implement Rust OKF CLI and graph engine
- Add CI, release, and Homebrew publication (#1)

* Add pull request CI checks

* Fix checkout for SHA-256 repositories

* Run native integration tests serially

* Fix ARM64 fp16 debug compilation

* Prepare versioned release candidates

* Verify merged release candidates

* Report OpenLore transport exit codes

* Supersede prior app-owned release candidates

* Complete guarded release promotion and Homebrew handoff

* Fix nonblocking OpenLore test sockets on macOS

* Generate Homebrew formula using supported style

* Require actual bottles before Homebrew publication

* Document Homebrew bottle verification

* Package tested Intel macOS binary for Homebrew

* Verify unmanaged Homebrew formulas are preserved

* Use Apple lipo argument order

* fix: prepare releases for non-package changes

* test: allow workspace bump tests on release candidates

* fix: use Homebrew resource for Intel package

* fix: verify published Homebrew bottles

* fix: validate bottles when retrying publication

* Automate release promotion and Homebrew handoff
- Prepare v0.1.0
- Merge pull request #3 from aRustyDev/rc/v0.1.0

Release v0.1.0


