#!/bin/sh
set -eu
version=$1
input=$2
out=$3
mkdir -p "$out/usbteroid"
cp packaging/npm/package.json packaging/npm/usbteroid.cjs README.md LICENSE-MIT LICENSE-APACHE "$out/usbteroid/"
node -e 'if (require(process.argv[1]).version !== process.argv[2]) process.exit(1)' "$(cd "$out/usbteroid" && pwd)/package.json" "$version"
for pair in x64:x86_64 arm64:aarch64; do
  arch=${pair%:*}
  rust_arch=${pair#*:}
  name=usbteroid-linux-$arch
  artifact=usbteroid-linux-$rust_arch
  package=$out/$name
  mkdir -p "$package/bin"
  tar -xOzf "$input/$artifact.tar.gz" "./$artifact" > "$package/bin/usbteroid"
  tar -xOzf "$input/$artifact.tar.gz" ./SHA256SUMS > "$package/SHA256SUMS"
  expected=$(awk -v binary="$artifact" '$2 == binary {print $1}' "$package/SHA256SUMS")
  test "$(sha256sum "$package/bin/usbteroid" | cut -d ' ' -f 1)" = "$expected"
  chmod 755 "$package/bin/usbteroid"
  cp README.md LICENSE-MIT LICENSE-APACHE "$package/"
  cat > "$package/package.json" <<JSON
{"name":"$name","version":"$version","description":"USBteroid Linux binary","repository":"github:codevilot/usbteroid","license":"MIT OR Apache-2.0","os":["linux"],"cpu":["$arch"],"files":["bin","SHA256SUMS","LICENSE-MIT","LICENSE-APACHE","README.md"]}
JSON
done
