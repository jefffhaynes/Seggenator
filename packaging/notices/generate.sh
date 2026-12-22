#!/bin/sh
# Writes THIRD-PARTY-NOTICES.txt: the licences of the open-source software built into the
# released dseg and dseg-app, which those licences require to travel with the binaries.
#
#   packaging/notices/generate.sh OUT_FILE
#
# Run it from the repository root, with `npm ci` run in app/ and cargo-about 0.9 on the
# PATH:
#   cargo install cargo-about --locked --features cli --version 0.9.3
# It covers the Rust crates dseg-cli is built from (dseg-launcher uses nothing beyond the
# standard library), for every platform dseg is released for (about.toml), and the npm
# packages bundled into the app's front end (npm-notices.mjs). A dependency under a
# licence about.toml does not accept, or an npm package with no licence file, fails it.
#
# The release workflow runs it once and every package script copies the result in from
# target/notices/THIRD-PARTY-NOTICES.txt.

set -eu

out=${1:?usage: generate.sh OUT_FILE}
mkdir -p "$(dirname "$out")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo about generate --locked --fail \
    --manifest-path crates/dseg-cli/Cargo.toml \
    --config packaging/notices/about.toml \
    --output-file "$work/rust.txt" \
    packaging/notices/about.hbs
node packaging/notices/npm-notices.mjs app >"$work/npm.txt"

{
    cat <<'HEADER'
Third-party software notices for dseg

dseg and dseg-app are licensed under the MIT license or the Apache License 2.0, at your
option (LICENSE-MIT and LICENSE-APACHE, beside this file). They are built from the
open-source components listed here, each under its own licence. Each licence's text
follows the list of components it covers, with where each component's source code can
be found. The components under the Mozilla Public License 2.0 are used unmodified.


RUST CRATES, BUILT INTO dseg
HEADER
    cat "$work/rust.txt"
    printf '\nJAVASCRIPT PACKAGES, BUILT INTO THE APP THAT dseg SERVES\n\n'
    cat "$work/npm.txt"
} >"$out"
echo "Wrote $out"
