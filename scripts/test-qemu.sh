#!/bin/bash
set -euo pipefail
binary=${1:-target/release/usbteroid}
version=${2:?provide a Linux kernel version with Dummy HCD and ConfigFS modules}
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
root=$temp/root
mkdir -p "$root"/{bin,sbin,proc,sys,dev,tmp} "$root/lib/modules/$version"
cp /bin/busybox "$root/bin/"
for applet in sh cat grep mktemp mkdir rm rmdir ln sleep mount umount poweroff; do
  ln -s busybox "$root/bin/$applet"
done
ln -s ../bin/busybox "$root/sbin/modprobe"
cp "$binary" "$root/bin/usbteroid"
cp scripts/test-dummy-hcd.sh "$root/bin/"
while IFS= read -r library; do
  cp -L --parents "$library" "$root"
done < <(ldd "$binary" | awk '{for (i=1; i<=NF; i++) if ($i ~ /^\//) print $i}')

for module in dummy_hcd libcomposite usb_f_acm; do
  modprobe -S "$version" --show-depends "$module" >> "$temp/modules"
done
while read -r kind module _; do
  if [[ "$kind" != insmod ]]; then continue; fi
  dest="$root/lib/modules/$version/${module#*/"$version"/}"
  mkdir -p "$(dirname "$dest")"
  case "$module" in
    *.zst) zstd -qdc "$module" > "${dest%.zst}" ;;
    *.xz) xz -dc "$module" > "${dest%.xz}" ;;
    *.gz) gzip -dc "$module" > "${dest%.gz}" ;;
    *) cp "$module" "$dest" ;;
  esac
done < <(sort -u "$temp/modules")
for index in modules.order modules.builtin modules.builtin.modinfo; do
  if [ -f "/lib/modules/$version/$index" ]; then
    cp "/lib/modules/$version/$index" "$root/lib/modules/$version/"
  fi
done
depmod -b "$root" "$version"

cat > "$root/init" <<'INIT'
#!/bin/sh
export PATH=/bin:/sbin
mount -t devtmpfs devtmpfs /dev || poweroff -f
exec </dev/console >/dev/console 2>&1
set -e
mount -t proc proc /proc
mount -t sysfs sysfs /sys
modprobe dummy_hcd
modprobe libcomposite
modprobe usb_f_acm
mount -t configfs configfs /sys/kernel/config
test -e /sys/class/udc/dummy_udc.0
/bin/test-dummy-hcd.sh /bin/usbteroid
echo USBTEROID_QEMU_PASS
poweroff -f
INIT
chmod +x "$root/init"
(cd "$root" && find . -print0 | cpio --null -o -H newc --quiet | gzip -1 > "$temp/initramfs.gz")
timeout 120 qemu-system-x86_64 -accel tcg -smp 2 -m 1024 -nodefaults -serial stdio -display none -no-reboot \
  -kernel "/boot/vmlinuz-$version" -initrd "$temp/initramfs.gz" \
  -append 'console=ttyS0 rdinit=/init panic=5' | tee "$temp/console"
grep -Fx 'USBTEROID_QEMU_PASS' < <(tr -d '\r' < "$temp/console")
