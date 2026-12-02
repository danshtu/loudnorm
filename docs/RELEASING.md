# Releasing Loudnorm

A release is one tag, `v<version>`. Pushing it runs `.github/workflows/release.yml`, which builds, installs and smoke-tests every package and attaches them to a **draft** GitHub release (handoff §5 decision 11). The workflow can't publish: it only ever creates drafts. The owner checks the draft on clean machines and publishes it by hand (handoff §9).

## Before the first public release (owner)

Open owner decisions that a public release depends on:

- **The app's licence.** Our crates carry the placeholder `LicenseRef-Loudnorm-Proprietary` (D-14), and the release notes say "licence to be added" until it is chosen.
- **The AAC and WMA patent question** for the bundled engine (D-26).
- **Signing** (D-10). Until then, the release notes tell users how to open an unsigned app. See [Signing](#signing-later).
- **The bundle identifier** `io.github.danshtu.loudnorm` (D-11). It names the settings and log folders, so change it before the first public release or never.
- **Repository settings** (once, below): a tag ruleset for `v*` and a reviewer on the `release` environment.

The repository is public, so a published release and its assets are visible to everyone (a draft only to people with write access). The engine source is attached to every release (D-26, `engine/LICENSES/SOURCE-OFFER.md`), and the Rust crates' licence notices too (`THIRD-PARTY-LICENSES.txt`).

## Repository settings (owner, once)

The workflow already refuses a tag whose commit is not on `master`, and it can only make drafts. Two settings make sure only the owner can start or approve a release:

1. **Tag ruleset for release tags.** Settings → Rules → Rulesets → New ruleset → *New tag ruleset*. Name it `release tags`, enforcement *Active*, target *Include by pattern* `v*`. Turn on *Restrict creations*, *Restrict updates* and *Restrict deletions*, and add only yourself (or the *Repository admin* role) to the bypass list. Then nobody else, and no agent with write access, can create, move or delete a `v*` tag. (The throwaway `v0.0.0-rc.1` used to test the workflow then also needs the owner, or a bypass.)
2. **A required reviewer on the `release` environment.** The `release` job runs in the environment `release`; GitHub creates it on the first draft run, or create it under Settings → Environments → New environment. Add yourself under *Required reviewers*, and under *Deployment branches and tags* choose *Selected branches and tags* with the tag rule `v*`. The `release` job then waits for your approval before it creates the draft; everything before it (build, smoke tests, assets) still runs unattended.

## Cutting a release

### 1. Bump the version

The version is in five places, and the workflow fails unless they all agree:

- `Cargo.toml`: `[workspace.package] version` (the app crate inherits it)
- `Cargo.lock`: run `cargo update -w` after changing `Cargo.toml`
- `app/packaging/linux.toml`, `macos.toml` and `windows.toml`: `version`

If `Cargo.lock` changed in any other way since the last release, also regenerate `THIRD-PARTY-LICENSES.txt` with `.github/scripts/third-party-licenses.sh` (CI and the release fail while it is out of date). The script also fails when the result holds an unfilled licence-template placeholder (`<year>`, `<owner>`, …) or when a crate ships a licence file that cargo-about did not use; for those, add a `[<crate>.clarify]` entry to `about.toml` pointing at the crate's real file and its SHA-256. Check the version, then commit through the usual PR to `dev` and merge `dev` into `master`:

```sh
python3 .github/scripts/release-version.py --tag v0.2.0   # prints version=0.2.0 … or the mismatch
```

Use plain SemVer: `0.2.0`, or `0.2.0-rc.1` for a release candidate. Every `0.x` version and every version with a `-` suffix is marked as a pre-release on GitHub. Build metadata (`+…`) is refused.

### 2. Tag

Tag the merged commit on `master` and push the tag. The workflow refuses a tag whose commit is not on `origin/master`:

```sh
git switch master && git pull
git tag -a v0.2.0 -m "Loudnorm 0.2.0"
git push origin v0.2.0
```

Optional, before tagging: a **dry run** builds exactly what the tag would, without a release. Go to Actions → Release → Run workflow, pick the branch and keep `dry_run` ticked, or run `gh workflow run release.yml --ref master -f dry_run=true`. The assets appear as the run's `release-assets` artifact. (GitHub offers *Run workflow* only for workflows on the default branch, or ones that have run before.)

### 3. CI produces the draft

`release.yml` takes about 45 minutes and runs these jobs:

| Job | What it does |
|---|---|
| `version` | The tagged commit must be on `origin/master`; the tag must be `v` + the app crate's version, and the five places above must agree (`.github/scripts/release-version.py`); `THIRD-PARTY-LICENSES.txt` must match `Cargo.lock`. |
| `build` | Calls `app-build.yml` for Linux, Windows, and macOS **arm64 and x86_64**. Each job runs `cargo xtask fetch-engine` and `verify-engine` for its target triple, builds, signs if the signing secrets exist, and packages. In a release, a macOS package that could not be signed (even ad-hoc) fails the job instead of being packaged unsigned. It then installs the package, launches the installed app headless (the engine launch check: format, pinned SHA-256 where it applies, and a test encode), and runs the §7 acceptance subset (`a01_`, `a04_`, `a05_`, `a10_`) against the packaged engine. Linux also checks Wayland, X11, the AppImage and a damaged engine. A package that fails any of these is never attached. |
| `assets` | Renames the packages, builds the engine source bundle (`.github/scripts/engine-sources.sh`: the tarballs checked against `engine/engine.lock.toml`, every file against the engine release's `SHA256SUMS`, and that release's binary hashes against the lock), copies `THIRD-PARTY-LICENSES.txt`, collects the engine hashes, fills in `.github/release-notes.md`, and writes `SHA256SUMS`. Uploaded as the `release-assets` artifact. |
| `release` | Tag runs only, in the `release` environment, and the only job with `contents: write`. Creates the draft release `Loudnorm v<version>` (a pre-release for 0.x and `-rc` versions) and checks that it is still a draft with every asset. It goes on only when GitHub answers "release not found" for the tag: an existing release, or any error while checking, stops it, so there is never a second draft. |

The draft carries:

| Asset | What it is |
|---|---|
| `Loudnorm-<v>-macos-arm64.dmg`, `Loudnorm-<v>-macos-x86_64.dmg` | One `.dmg` per architecture, each with its own architecture's pinned engine. The x86_64 one is cross-compiled on the arm64 runner and tested under Rosetta. |
| `Loudnorm-<v>-windows-x64-setup.exe` | NSIS installer, per-user (no admin prompt) |
| `Loudnorm-<v>-linux-amd64.deb`, `Loudnorm-<v>-linux-x86_64.AppImage` | Linux x86_64 |
| `Loudnorm-<v>-engine-sources.tar` | The engine's complete corresponding source (D-26): the five upstream tarballs, the `build-ffmpeg.sh`, `engine.lock.toml`, `buildinfo-*.txt` and `SHA256SUMS` of the engine release that built the shipped binaries, and `LICENSES/` |
| `THIRD-PARTY-LICENSES.txt` | The licence notices of the Rust crates in the app, the same file each package carries next to the engine's `LICENSES` |
| `engine-sha256.txt` | The engine's SHA-256 inside each package (see below) |
| `SHA256SUMS` | SHA-256 of every other asset |

**If the run fails**, fix the cause on `dev`/`master`, then move the tag. This is safe only while nothing was published:

```sh
gh release delete v0.2.0 --yes            # only if a draft was created; never a published release
git push --delete origin v0.2.0 && git tag -d v0.2.0
# tag the fixed commit again (step 2)
```

A failed job can also be re-run from the Actions page. To recreate a deleted draft from an existing tag without moving it, run the workflow on the tag with `dry_run` unticked: `gh workflow run release.yml --ref v0.2.0 -f dry_run=false`.

### 4. The owner checks the draft on clean machines

Follow `app/INSTALL-CHECK.md`: install each package on a machine with no developer tools (macOS, a Windows 11 VM, Ubuntu, and Fedora for the AppImage), launch it, run the one-file acceptance check and uninstall. On the Mac and the Windows VM, the pending hand checks of `app/CHECKLIST.md` (steps 15–21) are done in the same session.

Also read the draft's notes (edit them on GitHub if this release needs more) and check that its assets are the ones listed above.

### 5. The owner publishes

On GitHub: Releases → the draft → **Edit** → check **Set as a pre-release** (ticked for 0.x) → **Publish release**. Or: `gh release edit v0.2.0 --draft=false`.

After publishing, never replace or delete assets and never move the tag. A fix is a new version.

## The engine's hashes after signing (D-45)

`engine/engine.lock.toml` pins the SHA-256 of each engine binary as built. Code signing rewrites a binary, so a signed engine no longer matches the lock. The release keeps both:

- **Before signing**, every build job runs `cargo xtask verify-engine` for its target: the engine about to be packaged is the pinned build, byte for byte.
- **After packaging**, each job hashes the engine as it sits in the package. The `assets` job collects these into the release asset **`engine-sha256.txt`**, one line per package and binary: `package path sha256 status`. The status is `pinned` (same bytes as the lock) or `signed; pinned build before signing: <sha256>`.

This file is the place for post-signing hashes. Today the Linux and Windows lines are `pinned`. The macOS lines already show `signed`, because cargo-packager ad-hoc signs the bundle (D-10), and they will change again with Developer ID signing. At runtime, macOS checks only the format, version and test encode; Windows and Linux also check the pinned hash (D-45). That is why the Windows engine is never Authenticode-signed (see below).

## Signing (later)

The signing steps are already in `app-build.yml` and stay off until their secrets exist. Add the secrets under Settings → Secrets and variables → Actions (repository secrets). `release.yml` passes exactly these secrets on to `app-build.yml`. The secrets reach only the packaging and signing steps, never a build step, where a dependency's build script could read them.

### macOS: Apple Developer ID and notarization

Needs the Apple Developer Program (USD 99 a year; handoff §9: the owner decides). Then:

1. Create a **Developer ID Application** certificate (Xcode → Settings → Accounts, or developer.apple.com) and export it with its private key as a `.p12` file with a password.
2. Create an **app-specific password** for the Apple ID at account.apple.com.
3. Add these secrets:

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | `base64 -i DeveloperID.p12` (one line) |
| `APPLE_CERTIFICATE_PASSWORD` | the `.p12` export password |
| `APPLE_SIGNING_IDENTITY` | the certificate's name, `Developer ID Application: <Name> (<TEAMID>)` |
| `APPLE_ID` | the Apple ID email |
| `APPLE_PASSWORD` | the app-specific password |
| `APPLE_TEAM_ID` | the 10-character team ID |

With `APPLE_CERTIFICATE` set, the macOS job switches from ad-hoc to the step *Package (.dmg), Developer ID signed, app notarized and stapled*. It fails at once if any of the other five secrets is missing. cargo-packager imports the certificate into a temporary keychain and signs, with the hardened runtime and a secure timestamp, every Mach-O file in the bundle (`ffmpeg`, `ffprobe` and `loudnorm`, in no fixed order among themselves), then `Loudnorm.app` itself last. Because `codesign` refuses to sign `loudnorm` while a sibling executable has no signature at all, the job first gives any unsigned engine copy (the x86_64 ones) an ad-hoc signature, which this step replaces. It then notarizes the app with `notarytool`, staples the ticket, and signs the `.dmg`. The engine is checked against the lock before this step, and its signed hashes land in `engine-sha256.txt`.

On the first signed run, check the job's `macos-packages.txt`: the `## gatekeeper` section must say `accepted` with `source=Notarized Developer ID`, and the launch and acceptance steps must pass with the hardened runtime. If the hardened runtime blocks something, add an entitlements file (`entitlements = "…"` under `[macos]` in `app/packaging/macos.toml`). Then remove the macOS workaround from `.github/release-notes.md` and update D-10.

### Windows: Azure Trusted Signing (recommended) or an OV certificate

**Azure Trusted Signing** (Azure "Artifact Signing"): a monthly Azure subscription, an identity validation, a signing account and a certificate profile, plus an app registration (service principal) that has the certificate-profile signer role on that profile. Check Microsoft's current eligibility rules for individuals first. Secrets:

| Secret | Value |
|---|---|
| `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` | the app registration |
| `AZURE_SIGNING_ENDPOINT` | the account's region endpoint, e.g. `https://eus.codesigning.azure.net/` |
| `AZURE_SIGNING_ACCOUNT` | the signing account name |
| `AZURE_CERTIFICATE_PROFILE` | the certificate profile name |

With `AZURE_CLIENT_ID` set, `azure/artifact-signing-action` (pinned by commit) signs `loudnorm.exe` before packaging and the setup `.exe` after it. The NSIS uninstaller inside the installer stays unsigned on this route.

**An OV code-signing certificate** in a `.pfx` file: add `WINDOWS_CERTIFICATE` (`base64` of the `.pfx`) and `WINDOWS_CERTIFICATE_PASSWORD`. The job imports the certificate and gives cargo-packager its thumbprint. cargo-packager then signs `loudnorm.exe`, the uninstaller and the installer with `signtool`, timestamped by DigiCert. Since June 2023, OV certificate keys must live on a hardware token or a cloud HSM, so a new OV certificate usually can't be exported as a `.pfx`. In that case, replace the thumbprint lines of the *Signing config (OV certificate)* step with cargo-packager's `sign-command` for the vendor's signing tool.

Either way, signing puts the publisher's name in the install prompt and builds SmartScreen reputation over time. The SmartScreen warning can still appear for the first signed releases.

**The engine stays unsigned on Windows.** An Authenticode signature is written into the `.exe` and changes its SHA-256. The Windows launch check compares `ffmpeg.exe` and `ffprobe.exe` with the pinned hashes and would then refuse the engine (D-45). Handoff decision 11 asks for the engine to be signed too, so signing it later needs an app change first: either hash the PE without its signature (the Authenticode digest), or check the signature instead of the hash. Until then, `engine-sha256.txt` shows the Windows engine as `pinned`.

### Linux

Not signed. Users check the download against `SHA256SUMS`. A GPG signature over `SHA256SUMS` could be added later.

### All secrets

| Secret | Used by | Effect when missing |
|---|---|---|
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | macOS packaging | ad-hoc signed, not notarized (D-10) |
| `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_CERTIFICATE_PROFILE` | Windows, Azure route | falls back to the OV route, else unsigned |
| `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD` | Windows, OV route | unsigned (D-10) |

No other secrets are needed: the workflow's own `GITHUB_TOKEN` fetches the engine and creates the draft.

## Pinned tooling

- **GitHub Actions:** every third-party action is pinned to a commit SHA, with its version in a comment. To update one, resolve the new tag with `gh api repos/<owner>/<action>/commits/<tag> -q .sha` and replace both the SHA and the comment.
- **AppImage tools:** linuxdeploy, its AppImage plugin, AppRun and the AppImage runtime are pinned by version and SHA-256 in `.github/scripts/appimage-tools.sh`. cargo-packager finds them in its cache and doesn't download its unpinned defaults.
- **cargo-packager** is pinned by version (`CARGO_PACKAGER_VERSION` in `app-build.yml`), the Rust toolchain by `rust-toolchain.toml` (D-13), and the engine by `engine/engine.lock.toml` (D-22).
- **Reproducible engine builds:** `build-ffmpeg.sh` sets `SOURCE_DATE_EPOCH` and links the Windows binaries with `-Wl,--no-insert-timestamp`. The PE header then carries the fixed `SOURCE_DATE_EPOCH` time instead of the link time (seen in the Phase 7 branch's `engine.yml` build). These were added after `engine-ffmpeg-9.1-r2`, so they take effect from the next engine revision; the engine of this release is unchanged.
- **cargo-about** `0.9.3` finds the linked crates and their licence files (`about.toml`, with clarifications for crates it misreads); `.github/scripts/third-party-licenses.py` renders `THIRD-PARTY-LICENSES.txt`, adds the Rust standard library, lists the authors of crates that publish no licence file, and links MPL-2.0 crates to their source; `.github/scripts/third-party-licenses.sh` runs both.

## Testing the workflow itself

Changes to `release.yml` or `app-build.yml` are tested without publishing anything:

1. A dry run from the branch: `gh workflow run release.yml --ref <branch> -f dry_run=true`.
2. If the draft step changed, a throwaway release candidate: a commit (on no branch) whose version is `0.0.0-rc.1`, tagged `v0.0.0-rc.1`. Its commit is not on `master`, so the run that the tag push starts stops in `version` (this checks the guard). Then run it on purpose with the testing input: `gh workflow run release.yml --ref v0.0.0-rc.1 -f dry_run=false -f unmerged_rc=true`. `unmerged_rc` is accepted only on a dispatch, only with `dry_run=false`, and only for a tag of the form `vX.Y.Z-rc.N`; a `vX.Y.Z` tag can never skip the `master` check.
3. Check the draft with `gh release view v0.0.0-rc.1`, then delete the draft and the tag: `gh release delete v0.0.0-rc.1 --yes && git push --delete origin v0.0.0-rc.1`.

Phase 7 tested the workflow this way.
