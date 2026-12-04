# Release operations

The repository uses SHA-1 Git objects. A merged PR whose head branch starts
with `feat/`, `fix/`, `hotfix/`, or `security/` queues the release preparation
workflow. It uses release-plz and git-cliff to update the workspace version and
changelog, pushes `rc/vX.Y.Z`, opens its PR, and creates a prerelease tagged
`vX.Y.Z-rc.N`. Later changes can update the candidate without force-pushing.
The app enables auto-merge for the tagged candidate. Required checks and
branch protections must pass before GitHub merges it.
When only files outside the Rust packages have changed, the workflow uses a
patch version bump; a retry with no changes since the stable tag is a no-op.
The workflow may also be dispatched manually from the Actions tab.

The candidate PR must be created by the configured release GitHub App. After
it is merged, the release workflow checks the candidate and merged trees,
builds and tests every supported native target, creates the protected stable
tag, and promotes the prerelease. It uploads a deterministic source archive
for Homebrew, then opens or updates the formula PR in
`aRustyDev/homebrew-tap`. Intel macOS uses a tested binary with bundled
OpenSSL because Homebrew no longer supplies compatible Intel bottles for the
source build dependencies; other platforms use the source archive. The
release script updates only the marked version, URL, checksum, and dependency
block in an existing formula, preserving edits elsewhere. An unmanaged formula
stops the release for manual migration. The generic Homebrew bump action cannot
reliably update both platform-specific source URLs and checksums.

The tap's test-bot jobs must pass and provide a
nonempty bottle artifact for each required platform before the release
workflow dispatches the tap publication workflow with the tested head SHA;
the tap's publication workflow
merges the formula and bottles. A successful test-bot job can still skip a
formula when its dependencies have no compatible bottles, so that result
alone does not satisfy the release gate. The handoff also verifies the
published formula's bottle block against all three uploaded release assets and
their SHA-256 digests before it reports success.
Fresh installation and, when a previous release exists, an upgrade are tested
on Intel macOS, Apple Silicon, and x86-64 Linux. Install with
`brew install arustydev/tap/okf` and check with `okf version`.

The repository variables and secrets `OKF_RELEASE_APP_ID` and
`OKF_RELEASE_APP_PRIVATE_KEY` must identify an installed GitHub App with
contents and pull-request write access to both repositories. Repository
rulesets protect `main`, `rc/*`, and `v*`; the app is allowed to create and
update candidate branches and create tags, but stable tags cannot be changed
or deleted. GitHub auto-merge must be enabled for the OKF repository. The tap
must retain its test and publish workflows.

If a job fails, inspect its Actions log and rerun the failed workflow after
correcting the cause. Preparation, tag creation, source archive upload, and
promotion check existing state before repeating their changes. The Homebrew
handoff verifies the release checksum and PR head and refuses to publish if
the PR changes after its checks pass. Rerun a failed release workflow to send
the publication request again. Verify the tap formula
and bottles before considering the release complete.

Do not rewrite or replace stable release tags or upload a different asset under
an existing release filename. Those conflicts stop automation and require
investigation.
