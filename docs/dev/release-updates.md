# Publishing signed host updates

How a release is built, signed and published, and how `android-control update` finds, verifies and installs it.

## 1. The release channel is configured at build time

A build knows where its releases come from only if three values were given to the compiler. They are read with
`option_env!` in `apps/android-control/src/update.rs`, in one place:

| Build-time variable | Meaning |
| --- | --- |
| `ANDROID_CONTROL_RELEASE_REPO` | `owner/name` of the GitHub repository whose releases this build installs. |
| `ANDROID_CONTROL_RELEASE_PUBKEY` | Comma-separated Ed25519 public keys the build trusts for release manifests. Each is the lowercase hex of the raw 32-byte key (64 hex digits). |
| `ANDROID_CONTROL_RELEASE_TAP` | Optional `owner/tap` Homebrew identity. For `owner/tap` the formula is pushed to `owner/homebrew-tap`. |

**Without them the channel is inert.** A build needs both the repository (a well-formed `owner/name`) and at least one
well-formed key to count as having a channel (`update::channel_configured`). A build without that:
- reports "no release channel configured" from `android-control update`, `update check` and in the control page's
  "About and updates" panel (`availability: not_configured`, `release_channel_configured: false`);
- never contacts any release host, and offers no upgrade;
- accepts only the `manual` update policy;
- is updated the way it was built or installed (a source build is rebuilt from its repository, a package through its
  package manager).

The repository is never defaulted. A fork that distributes its own binaries sets its own repository and its own keys;
a release must not be signed with a key that the builds do not trust. The standalone `install.sh` is also bound at
release time (`packaging/release.py installer` writes the publisher and keys into it); the copy in the source tree has
neither and refuses to install.

## 2. Configure the publisher

Set these in the GitHub repository (Settings, Secrets and variables, Actions) before pushing a release tag. The
workflow is `.github/workflows/release.yml`.

**Repository variables**

| Variable | Value |
| --- | --- |
| `ANDROID_CONTROL_RELEASE_REPO` | Exact, case-sensitive `owner/name` of the repository that publishes the release. The `provenance` job fails when it differs from `GITHUB_REPOSITORY`. |
| `ANDROID_CONTROL_RELEASE_PUBKEY` | The public key(s) to trust, as above. |
| `ANDROID_CONTROL_RELEASE_TAP` | Optional `owner/tap`. With a tap, the `homebrew` job runs after every target is signed; configure the repository-specific write deploy key in the `HOMEBREW_TAP_DEPLOY_KEY` secret. |
| `ANDROID_CONTROL_RELEASE_UNATTENDED_TAG` | Optional. The one tag whose manifests are marked for unattended (automatic patch) installation. See 3. |

**Environment and secret.** Create the GitHub Actions environment `release-signing`, restrict it to release tags, and
configure the approval rules of the publisher. Store the PKCS#8 PEM signing key in its **environment secret**
`ANDROID_CONTROL_RELEASE_SIGNING_KEY`. The build jobs only get the public keys; only the signing jobs
(`sign-linux`, `sign-macos`) can read the private key. Keep access to it with the designated release signer.

To generate a key, work in a private directory outside the checkout. With OpenSSL 3 this writes the private key and
prints the public pin:

```sh
umask 077
openssl genpkey -algorithm ED25519 -out signing-key.pem
openssl pkey -in signing-key.pem -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
```

`packaging/release.py sign` refuses to sign unless the key in the environment matches one of the pinned public keys.

## 3. Roll out a release

The tag is `vX.Y.Z` and must equal the `android-control` crate's Cargo version (`release.py validate`). A tag with a
`-` in it is a prerelease: it is built and published, never signed, and never offered by `update`.

The jobs run in this order:
1. `provenance` checks the variables and the tag.
2. `binaries` builds the Linux archives and `.deb` packages (`linux-x86_64`/`amd64`, `linux-aarch64`/`arm64`) on
   Ubuntu 22.04, with the third-party license list generated from `Cargo.lock`.
3. `release` creates the GitHub release with notes from `CHANGELOG.md`.
4. `macos-binary` and `upload-macos` build and upload `macos-arm64` and `macos-x86_64` archives. These come after the
   release exists so that a queueing macOS runner does not hold up Linux.
5. `sign-linux` and `sign-macos` compare the published archives byte for byte with the build output and then sign
   them. They are independent: during a partial release a platform can have an archive before its signed manifest
   appears. `sign-linux` also signs each `.deb` and builds `install.sh`.
6. `homebrew` (only with a tap) writes the formula from the signed digests and pushes it.

**What is signed.** For every stable release, one manifest per archive and one per Debian package:
`android-control-vX.Y.Z-<target>.tar.gz.manifest.json` (and `android-control_X.Y.Z_<arch>.deb.manifest.json`) with a
detached Ed25519 signature `….manifest.json.sig` over the exact manifest bytes. A manifest holds `schema` (1),
`publisher`, `version`, `target`, `asset`, `sha256`, `size` (at most 128 MiB) and `unattended`.

Any newer signed stable release can be installed from any installed version. There is no rollback command and no
per-release compatibility setting. An upgrade whose new daemon fails its health check puts the old program back
(6).

**Unattended patches.** A manifest is marked `unattended: true` only when `ANDROID_CONTROL_RELEASE_UNATTENDED_TAG`
equals the tag being signed. Set it only after validating patch replacement and recovery without a connected phone,
with busy clients, and on the target service managers; each new tag needs a separate decision. Automatic installation
also requires the `auto-patch` policy (5), a managed unpinned installation, and a new version that differs only in the
patch number.

## 4. Install methods and bootstrap

`android-control update` works out how this copy was installed (`InstallMethod`) and updates it the matching way:

| Method | Updated by |
| --- | --- |
| managed (the signed installer) | `android-control update`: verified download and replacement by the program itself |
| Debian package | `android-control update` downloads the publisher-signed `.deb`, verifies it, and installs it with `sudo apt-get`; an APT hold (`apt-mark hold`) counts as pinned |
| Homebrew | `android-control update` runs `brew update` and `brew upgrade` for the configured tap |
| development (a Cargo build) and anything unrecognised | rebuild or reinstall as it was installed; nothing is changed by `update` |

**The signed installer.** `install.sh` is a release asset. It needs Python 3 and OpenSSL 3 on `PATH`, embeds the
publisher and public keys of the release it came from, and installs for the current user (it refuses to run as root).
With the repository `<owner>/<repo>`:

```sh
curl -fsSL https://github.com/<owner>/<repo>/releases/latest/download/install.sh | sh
```

Options go after `-s --`, for example `sh -s -- --prefix "$HOME/tools" --version v0.2.1`. A version-selected install
records a pin (`android-control update unpin` releases it). `--no-service` skips the background service. The
installer writes a receipt, `install-receipt.json`, in the settings directory (`~/.config/android-control/`), checks
the canonical executable path and binary digest before uninstalling or delegating, and registers the hourly update
check (5) when a service is set up. Running the signed installer again on an installation with a receipt hands a
normal upgrade to `android-control update apply`.

To move from an older installation made another way, close clients, stop the daemon, uninstall the old binary and
service as they were installed, then run the signed installer at the intended prefix. The existing settings and
device data are kept. Package-managed users stay with their Debian package or Homebrew tap.

## 5. What the client does between releases

- **Check.** A check asks `https://api.github.com/repos/<repo>/releases/latest` (HTTPS only; redirects only to GitHub's
  release-asset hosts) and keeps the answer in a cache shared by the CLI, the control page and the scheduled job
  (`~/.cache/android-control/updates/`). A background check runs at most daily (with a little jitter), hourly after an
  error, and honours GitHub's retry-after.
- **Policy.** `manual` (never check in the background), `notify` (check and report; the default for a managed
  installation) and `auto-patch` (install patch releases marked unattended). The policy is stored per installation in
  the settings directory. `auto-patch` is only allowed for a managed, unpinned installation, and falls back to
  `manual` if that stops being true.
- **Scheduled job.** `android-control update policy <policy>` (and the installer) set up a user job outside the daemon,
  so stopping the daemon cannot kill its own updater: a launchd agent `io.github.android-control.updates`
  (`StartInterval` one hour) on macOS, a systemd user timer `android-control-updates.timer` (one hour) on Linux.
- **When a release is applied.** Only after the manifest signature, the manifest's fields (publisher, version, target,
  asset name, digest, size) and the downloaded bytes all agree, and no task is active in any instance (see
  `docs/dev/multi-instance.md` 5.3 for how an update treats several instances).

## 6. Verification, replacement and recovery

1. **Verify before parsing.** The manifest and its signature are fetched and the signature is checked over the exact
   response bytes with one of the build's trusted keys before any download instruction is read. Limits: archive 128
   MiB, expanded 256 MiB, manifest 16 KiB.
2. **Stage.** The archive is downloaded into a private staging directory on the same filesystem as the destination and
   its digest checked; only the expected regular executable is taken out of it (the archive owns no paths on disk).
3. **Replace.** With the maintenance lock held exclusively, a hard link keeps the old program as a recovery copy
   (`.android-control-update/recovery` beside the binary), the daemons are stopped, the binary is replaced, and the
   daemon is started again. Each step is written to a journal in the same directory, with its rename synced:
   `prepared`, `replaced`, `confirmed`.
4. **Health check.** The new daemon must report the new version and its own pid within 60 seconds. If it does not, or
   if a named instance's daemon fails the same check, the old program is put back and everything is started on it. A
   candidate that failed is not retried automatically.
5. **Recovery.** If the updater is killed, `android-control update recover` finishes or reverts from the journal alone:
   before the swap it restores the original, after a confirmed swap it commits. A starting daemon only reports an
   unfinished update and tells the user to run `update recover`; it does not act.

Debian and Homebrew updates do not have step 3's recovery copy: the package manager replaces the program. The
updater stops the daemons first and starts the services again afterwards, and checks that they answer with the new
version.

## 7. Key rotation

Publish a normally signed release that embeds both the current and the next public key
(`ANDROID_CONTROL_RELEASE_PUBKEY=<current>,<next>`). After users have installed it, change the environment secret to
the next key. Keep earlier releases' assets immutable. A client that missed the overlap needs a newly trusted
installer from its publisher. A compromised trust root needs a fresh bootstrap through a separately trusted channel.

## 8. Local checks

- `cargo test --workspace --all-features --locked` covers the shared release checks, channel ownership, signature
  checks, interrupted replacements and the CLI and control page contract. The transaction tests start disposable
  child daemons on Unix sockets and kill the updater between journal phases, then check the executable digest and
  service state after recovery.
- `python3 packaging/test_installer.py` runs the signed offline installer tests with a temporary key, a custom prefix
  and isolated service manager commands.

Before enabling unattended updates for a distribution, exercise a good patch and a failing daemon build through the
native launchd and systemd user services, using isolated installations and keeping a working CLI for recovery. Public
GitHub release assets, the production key, the tap and native Linux user systemd need verification in the release
environment itself.
