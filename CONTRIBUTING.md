# Contributing

Issues and pull requests are welcome. Code comments are mostly English with Chinese halves in the bilingual strings
(`tr!("中文", "English")`); follow the language of the code you are editing, and write new commit messages in English.

## Before you start

- **Bugs:** include the phone model and Android version, whether scrcpy-server is in use (`android_status` says so), the
  host system (Linux or macOS), how you built or installed it, and the output of `android-control doctor`, with private
  data removed. The [issue template](.github/ISSUE_TEMPLATE/bug_report.yml) asks for these.
- **Larger changes:** open an issue first. The design decisions and their reasons are in
  [docs/decisions.md](docs/decisions.md), the Android specifics in [docs/dev/android-port.md](docs/dev/android-port.md).
- **Tests:** a pull request must pass the checks in [Required tests](#required-tests); the device part needs a phone.
- **Security problems:** do not open an issue, see [SECURITY.md](SECURITY.md).

## Building and testing without a phone

You need Rust 1.89 or later (CI pins 1.99.1) and a C compiler. Everything except the device tests runs offline:

```bash
# --all-features also builds the debug-cmds feature, as CI does
cargo test --workspace --all-features --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo fmt --all -- --check
# terminal menu regression in a PTY; temporary settings only, no daemon or device actions
python3 tests/terminal.py --binary target/debug/android-control --test-dir target/debug/deps
# the control page's tests (Node 22, no packages); the page is apps/android-control/web/, assembled by build.rs
node --test tests/viewer/*.test.mjs
# headless Chrome smoke test of the page (Node 22, no packages; temporary directory and mock daemon, no device touched)
node tests/viewer/smoke.mjs --binary target/debug/android-control
# the device scripts' parsing and assertions, offline
python3 -m unittest discover -s tests/device -p 'test_*.py'
```

The fish completion test needs `fish` installed. `cargo build -p android-control --features debug-cmds` adds hidden
`android-control debug ...` diagnostics that talk to the phone through adb directly, without the daemon; do not run them
while a daemon controls the same phone.

The pure logic is covered by unit tests: element-tree parsing (real `uiautomator` dumps used as fixtures are in
[crates/actl-ui/tests/fixtures](crates/actl-ui/tests/fixtures)), occlusion, the auto-unlock rules (against a fake
screen), the device state machine, the adb wire protocol (against a fake server), MCP argument handling and the
control page's server.

## Testing on a real phone

Anything that touches the device, timing or scrcpy behaviour needs a real phone with USB debugging allowed. With the
daemon running:

```bash
python3 -m venv .venv && .venv/bin/pip install -r tests/device/requirements.txt
export MCP_CMD="$PWD/target/release/android-control mcp"   # your build; the daemon must be the same build
.venv/bin/python tests/device/run.py            # default steps: harmless (Home, Settings rows, Back, a search field)
.venv/bin/python tests/device/run.py '[["android_launch_app", {"app": "com.android.settings"}], ["android_screenshot", {}]]'
```

`run.py` prints every result with its wall time, ends with a line counting calls and failures, saves screenshots to
`./shots` and exits with 1 if any step failed. It starts with a `###` line naming the device it controls. A step of your
own may carry a third element saying what to expect (`has`, `lacks`, `error`, `max_s`, `image`; see `judge` in
`tests/device/device.py`). `MCP_CMD` defaults to `android-control mcp` on your `PATH`. To test your branch, run its
daemon too: stop the installed service with `android-control service stop`, start `target/release/android-control
daemon` in another terminal, and `service start` afterwards.

The tools have scenarios in `tests/device/scenarios.py`, each check a PASS / FAIL line:

```bash
.venv/bin/python tests/device/scenarios.py                  # tools, typing, editing, fresh, batch, delivery, collect, navigation, menu
.venv/bin/python tests/device/scenarios.py typing batch     # only these
.venv/bin/python tests/device/scenarios.py --url url        # opens https://example.com in the default browser
.venv/bin/python tests/device/scenarios.py --lock lock      # locks the phone and lets it unlock itself
```

`lock` types the saved passcode into the phone: make sure the passcode saved for this device is this device's
(`android-control passcode set`) before passing `--lock`, or the phone counts a wrong attempt and auto-unlock is switched
off.

To compare times with `main`, let `run.py` write them down and `compare.py` judge them:

```bash
.venv/bin/python tests/device/run.py --repeat 5 --json main.json      # with main's daemon running
.venv/bin/python tests/device/run.py --repeat 5 --json branch.json    # with your branch's
python3 tests/device/compare.py main.json branch.json                 # marks steps that became SLOWER
```

AI tasks (anything in `crates/actl-daemon/src/tasks.rs`, `task`, the viewer's task API, the MCP server's task handling)
have scenarios in `tests/device/tasks.py`:

```bash
export ACTL_BIN="$PWD/target/release/android-control"         # your build (the daemon too)
.venv/bin/python tests/device/tasks.py                       # every scenario but restart
.venv/bin/python tests/device/tasks.py pause confirm         # only these
```

With `MCP_URL` (the viewer's `/mcp`) the agents connect over HTTP instead of stdio, and `ACTL_VIEWER_TOKEN` is the
viewer's login token (`android-control viewer token`); `ACTL_VIEWER` (the viewer's address) adds the checks through its
API. `MCP_CA` trusts the viewer's self-signed certificate for an `https://` address. `tests/device/instances.py` runs the
scripts for several named instances at once.

Notes:

- Wait until `android-control status` says Ready before calling tools after a restart.
- Never run two daemons against the same phone at once.
- Do not automate anything that sends messages, pays, deletes data or changes account or privacy settings in tests.
- None of this has been run on real hardware yet; expect scripts that need adjusting for a phone's launcher or Settings
  layout, and fix them in the same pull request.

### Adding an element-tree fixture

1. On the phone, show the screen you want and run `adb shell uiautomator dump /dev/tty` (or
   `adb exec-out uiautomator dump /dev/tty`); keep the XML between `<?xml` and `</hierarchy>`.
2. **Scrub it:** names, phone numbers, email addresses, locations, notification contents, the device name. Check with
   `grep -o 'text="[^"]*"' fixture.xml | sort -u` and the same for `content-desc`.
3. Put it in `crates/actl-ui/tests/fixtures` and add a test.

## Rules of thumb

- **Pin exact versions** (`=x.y.z`) and keep `Cargo.lock` committed; upgrade dependencies in separate commits
  ([decisions D3](docs/decisions.md#d3-dependencies-are-pinned-to-exact-versions)).
- **Do not break the MCP interface:** tool names, parameters and default outputs stay compatible; add optional
  parameters instead ([D4](docs/decisions.md#d4-the-tool-interface-follows-iphone-control)).
- **Keep licenses intact.** New third-party code is recorded in [THIRD_PARTY.md](THIRD_PARTY.md); cargo-about rejects
  dependencies outside `packaging/licenses/about.toml`.
- **Never commit** the data directory, `~/.config/android-control/env` or other settings files with secrets,
  certificates, login tokens or screenshots from a real phone (`shots/` is ignored).
- Comments explain why, especially device quirks; put measured numbers next to timeouts and thresholds.
- **Text:** every user-facing string is a bilingual pair (`tr!` / `trf!`; `log_tr!` / `log_trf!` for logs). English is
  the default.
- **Errors:** the daemon returns `crate::error::Result`; device errors pass through `?` as they are. The CLI uses
  `anyhow`; the control page's JSON carries a `message` string. New facts a client acts on go into a structured field
  (`Outcome`, `Data`), never into wording a client has to match.
- **Environment variables** are listed in one place, `crates/actl-protocol/src/env.rs`: add a new one there (an
  `ANDROID_CONTROL_...` name, with its kind) and read it through the constant. Its tests fail when code uses a name that
  is not there, or when a setting is missing from [docs/configuration.md](docs/configuration.md) or
  `packaging/env.example`. Do not rename existing ones: they are in people's settings files.

## Required tests

Every pull request must pass these, and its description must show it (the
[pull request template](.github/PULL_REQUEST_TEMPLATE.md) has a section for each).

1. **Unit tests, every pull request.** `cargo test`, clippy with `-D warnings` and `cargo fmt --check` pass. New
   behaviour and every bug fix come with a unit test when the logic can run without a phone; for a fix, the test fails
   without it. Do not delete, `#[ignore]` or loosen an existing test to make a change pass.
2. **Real-device regression, every pull request that touches the phone.** Needed when the change touches code that talks
   to a phone or changes what it does or how long it takes (anything under `crates/` and `apps/` except pure text
   changes). Run `tests/device/run.py` with the default steps and `tests/device/scenarios.py` on a real phone; every step
   passes. Run the same on `main` for comparison (`run.py --repeat 5 --json` and `compare.py`); a step that became
   clearly slower (more than about 20 %, or 0.5 s) needs a reason. Changes that could affect long-running behaviour
   (scrcpy-server start-up and recovery, reconnecting, unlocking, the live picture) need a longer run.
3. **Proof of the fix or feature, every bug fix and every feature.** Show on a real phone that it works: for a bug,
   reproduce it on `main` and show it gone on your branch, same device, same steps; for a feature, exercise it the way a
   user or an agent would, including the error cases (unauthorized, locked, disconnected, rotated). Unit tests, fakes
   and headless browsers are welcome in addition but are not the proof. State the phone model, Android version, host
   system and the output. If you cannot test some part, say which; a maintainer then tests it before merging.

The pull request template asks for the device model and Android version, and the outputs (the `===` lines and the last
line are enough; remove private data).

## Pull requests

- Keep them focused; describe what changed and why.
- CI must pass: format, clippy with `-D warnings`, tests on Linux and macOS, the minimum Rust version check, gitleaks and
  the package checks (`.deb`, `install.sh`, the Homebrew formula).
- User-visible changes get a line in [CHANGELOG.md](CHANGELOG.md) under *Unreleased*. Write for someone deciding whether
  to upgrade: one or two sentences about what the user sees or can now do, without causes, timeouts or endpoints.
  Internal changes (refactors, tests, CI, docs) get no line.

## Releasing (maintainers)

Releases need a release repository and signing key; without them the builds contain no update channel.

1. Move the *Unreleased* entries of [CHANGELOG.md](CHANGELOG.md) under `## [x.y.z] - YYYY-MM-DD`.
2. Set `version` in the root `Cargo.toml` (`[workspace.package]`) and run `cargo check --workspace` to update
   `Cargo.lock`.
3. Configure the repository variables and secrets named at the top of
   [.github/workflows/release.yml](.github/workflows/release.yml) (`ANDROID_CONTROL_RELEASE_REPO`,
   `ANDROID_CONTROL_RELEASE_PUBKEY`, the signing key secret, optionally a Homebrew tap). Commit, tag `vx.y.z` and push the
   tag. The workflow builds the Linux archives and Debian packages and the macOS archives, creates the release from the
   changelog, and for stable releases publishes the installer and signed platform manifests.

By contributing you agree that your contributions are licensed under the MIT license.
