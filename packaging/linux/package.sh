#!/bin/sh
# Packages a Linux build of dseg as a .tar.gz archive, a .deb and an .rpm.
#
#   packaging/linux/package.sh VERSION TARGET OUT_DIR
#
# VERSION is the release version (0.1.0), TARGET the Rust target the binaries were built
# for (x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu), with dseg and dseg-app in
# target/TARGET/release, and OUT_DIR where the packages go. Run it from the repository
# root, with nfpm on the PATH and the third-party notices written by
# packaging/notices/generate.sh to target/notices/THIRD-PARTY-NOTICES.txt.

set -eu

version=${1:?usage: package.sh VERSION TARGET OUT_DIR}
target=${2:?usage: package.sh VERSION TARGET OUT_DIR}
out=${3:?usage: package.sh VERSION TARGET OUT_DIR}

case "$target" in
    x86_64-*) arch=x86_64 goarch=amd64 ;;
    aarch64-*) arch=aarch64 goarch=arm64 ;;
    *) echo "package.sh: no package architecture for $target" >&2; exit 1 ;;
esac

bin_dir="target/$target/release"
for f in dseg dseg-app; do
    [ -x "$bin_dir/$f" ] || { echo "package.sh: $bin_dir/$f is not built" >&2; exit 1; }
done
notices=target/notices/THIRD-PARTY-NOTICES.txt
[ -f "$notices" ] || {
    echo "package.sh: $notices is missing; run packaging/notices/generate.sh $notices" >&2
    exit 1
}
mkdir -p "$out"

# The newest glibc symbol version the binaries link against: the oldest glibc they run on.
glibc_min=$(
    for f in dseg dseg-app; do
        objdump -T "$bin_dir/$f" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//'
    done | sort -V | tail -n 1
)
echo "The binaries need glibc $glibc_min or newer."

# The archive, for any distribution: unpack and run install.sh.
name="dseg-$version-$arch-linux"
stage=$(mktemp -d)
mkdir "$stage/$name"
cp "$bin_dir/dseg" "$bin_dir/dseg-app" "$stage/$name/"
cp packaging/install.sh packaging/linux/60-dseg.rules packaging/linux/dseg.desktop "$stage/$name/"
cp app/public/icon.svg "$stage/$name/dseg.svg"
cp packaging/archive-README.md "$stage/$name/README.md"
cp LICENSE-MIT LICENSE-APACHE "$notices" "$stage/$name/"
chmod 755 "$stage/$name/dseg" "$stage/$name/dseg-app" "$stage/$name/install.sh"
tar -C "$stage" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
rm -rf "$stage"
echo "Wrote $out/$name.tar.gz"

# The .deb and the .rpm.
export VERSION="$version" ARCH="$goarch" BIN_DIR="$bin_dir" GLIBC_MIN="$glibc_min"
nfpm package --config packaging/linux/nfpm.yaml --packager deb --target "$out/"
nfpm package --config packaging/linux/nfpm.yaml --packager rpm --target "$out/"
