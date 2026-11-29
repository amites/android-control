#!/bin/sh
# A source checkout has no release identity or trusted update keys. A release job generates the standalone
# install.sh (packaging/release.py installer) with both pinned, from the repository variables
# ANDROID_CONTROL_RELEASE_REPO and ANDROID_CONTROL_RELEASE_PUBKEY, and attaches it to the GitHub Release.
cat >&2 <<'HELP'
This install.sh is a placeholder: download install.sh from the GitHub Release of the
repository you install from (https://github.com/<owner>/<repo>/releases/latest/download/install.sh),
or build from source: cargo install --path apps/android-control
HELP
exit 1
