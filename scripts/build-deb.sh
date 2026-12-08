#!/bin/sh
set -eu
version=$1
arch=$2
binary=$3
out=$4
case "$arch" in amd64|arm64) ;; *) exit 2 ;; esac
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -Dm755 "$binary" "$stage/usr/bin/usbteroid"
install -Dm644 packaging/systemd/usbteroid.service "$stage/usr/share/usbteroid/usbteroid.service"
install -Dm644 LICENSE-MIT "$stage/usr/share/doc/usbteroid/copyright"
install -Dm644 LICENSE-APACHE "$stage/usr/share/doc/usbteroid/LICENSE-APACHE"
mkdir -p "$stage/DEBIAN" "$out"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: usbteroid
Version: $version
Architecture: $arch
Maintainer: USBteroid contributors <18400730+codevilot@users.noreply.github.com>
Depends: libc6 (>= 2.35)
Section: utils
Priority: optional
Description: Lightweight, self-healing USB infrastructure
CONTROL
dpkg-deb --root-owner-group --build "$stage" "$out/usbteroid_${version}_${arch}.deb"
