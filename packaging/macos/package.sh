#!/bin/sh
# Packages a macOS build of dseg as a universal (Apple silicon and Intel) .tar.gz archive
# and .pkg installer.
#
#   packaging/macos/package.sh VERSION OUT_DIR
#
# dseg and dseg-app must be built for both aarch64-apple-darwin and x86_64-apple-darwin, in
# target/<target>/release, and the third-party notices written by
# packaging/notices/generate.sh to target/notices/THIRD-PARTY-NOTICES.txt. Run it from the
# repository root, on macOS.
#
# The .pkg installs dseg.app in /Applications, holding dseg and dseg-app, and links
# /usr/local/bin/dseg to the dseg inside it. Neither is signed with a Developer ID or
# notarized, only signed ad hoc, so Gatekeeper asks before opening a downloaded .pkg; see
# docs/getting-started.md.

set -eu

version=${1:?usage: package.sh VERSION OUT_DIR}
out=${2:?usage: package.sh VERSION OUT_DIR}
notices=target/notices/THIRD-PARTY-NOTICES.txt
[ -f "$notices" ] || {
    echo "package.sh: $notices is missing; run packaging/notices/generate.sh $notices" >&2
    exit 1
}
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# One binary for both architectures. Signing ad hoc gives the merged file a signature
# again, which Apple silicon requires of every executable.
mkdir "$work/bin"
for f in dseg dseg-app; do
    lipo -create -output "$work/bin/$f" \
        "target/aarch64-apple-darwin/release/$f" \
        "target/x86_64-apple-darwin/release/$f"
    codesign --force --sign - "$work/bin/$f"
    lipo -info "$work/bin/$f"
done

# The archive: the two programs, and install.sh to put them on the PATH.
name="dseg-$version-macos-universal"
mkdir "$work/$name"
cp "$work/bin/dseg" "$work/bin/dseg-app" packaging/install.sh "$work/$name/"
cp packaging/archive-README.md "$work/$name/README.md"
cp LICENSE-MIT LICENSE-APACHE "$notices" "$work/$name/"
tar -C "$work" -czf "$out/$name.tar.gz" "$name"
echo "Wrote $out/$name.tar.gz"

# The app bundle.
root="$work/root"
app="$root/Applications/dseg.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$root/usr/local/bin"
cp "$work/bin/dseg" "$work/bin/dseg-app" "$app/Contents/MacOS/"
cp packaging/icons/dseg.icns "$app/Contents/Resources/dseg.icns"
cp LICENSE-MIT LICENSE-APACHE "$notices" "$app/Contents/Resources/"
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
ln -s /Applications/dseg.app/Contents/MacOS/dseg "$root/usr/local/bin/dseg"

# The installer. The bundle must not be relocatable: otherwise Installer puts the new
# version wherever it finds a bundle with the same identifier, such as a copy in Downloads,
# and the link in /usr/local/bin would point at nothing.
pkgbuild --analyze --root "$root" "$work/components.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$work/components.plist"
pkgbuild --root "$root" \
    --component-plist "$work/components.plist" \
    --identifier io.github.jefffhaynes.dseg \
    --version "$version" \
    --install-location / \
    "$work/dseg.pkg"
productbuild --package "$work/dseg.pkg" \
    --identifier io.github.jefffhaynes.dseg.installer \
    --version "$version" \
    "$out/$name.pkg"
echo "Wrote $out/$name.pkg"
