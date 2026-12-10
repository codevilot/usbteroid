#!/bin/sh
set -eu
binary=${1:-target/release/usbteroid}
root=/sys/kernel/config/usb_gadget
udc=
for candidate in /sys/class/udc/dummy_udc.*; do
  if [ -e "$candidate" ]; then udc=${candidate##*/}; break; fi
done
if [ ! -d "$root" ] || [ -z "$udc" ]; then
  echo 'SKIP: ConfigFS gadget support and a dummy UDC are required'
  exit 0
fi
gadget=$root/usbteroid-test-$$
output=$(mktemp)
mkdir "$gadget"
watcher=
cleanup() {
  if [ -n "$watcher" ]; then kill "$watcher" 2>/dev/null || true; fi
  printf '\n' > "$gadget/UDC" 2>/dev/null || true
  rm -f "$gadget/configs/c.1/acm.test"
  rmdir "$gadget/functions/acm.test" "$gadget/configs/c.1" "$gadget/strings/0x409" "$gadget" 2>/dev/null || true
  rm -f "$output"
}
trap cleanup EXIT
printf '0x1d6b\n' > "$gadget/idVendor"
printf '0x0104\n' > "$gadget/idProduct"
mkdir "$gadget/strings/0x409" "$gadget/configs/c.1" "$gadget/functions/acm.test"
printf 'USBteroid virtual fixture\n' > "$gadget/strings/0x409/product"
printf 'usbteroid-synthetic-%s\n' "$$" > "$gadget/strings/0x409/serialnumber"
ln -s "$gadget/functions/acm.test" "$gadget/configs/c.1/acm.test"
"$binary" watch --json --timeout 75 > "$output" &
watcher=$!
sleep 1
printf '%s\n' "$udc" > "$gadget/UDC"
fixture=
for iteration in 1 2 3; do
  for entry in /sys/bus/usb/devices/*/serial; do
    if [ -r "$entry" ] && [ "$(cat "$entry")" = "usbteroid-synthetic-$$" ]; then
      fixture=${entry%/serial}
      break
    fi
  done
  if [ -n "$fixture" ]; then break; fi
  sleep "$iteration"
done
test -n "$fixture"
port=${fixture##*/}
"$binary" --json --device "$port" | grep -F 'USBteroid virtual fixture'
"$binary" tree --json --device "$port" | grep -F '"parent":'
"$binary" test --device "$port" --dry-run --json | grep -F '"recovery":null'
"$binary" topology --companion --json --device "$port" | grep -F '"type":"topology"'
"$binary" diagnose --superspeed --json --device "$port" | grep -F '"type":"diagnosis"'
"$binary" recover --device "$port" --dry-run --json | grep -F '"strategy":"observe"'


printf '\n' > "$gadget/UDC"
for attempt in 1 2 3 4 5 6 7 8 9 10; do
  if grep -F '"kind":"Disconnected"' "$output" | grep -F "\"path\":\"$port\""; then
    break
  fi
  sleep 1
done
grep -F '"kind":"Connected"' "$output" | grep -F "\"path\":\"$port\""
grep -F '"kind":"Disconnected"' "$output" | grep -F "\"path\":\"$port\""
kill "$watcher" 2>/dev/null || true
wait "$watcher" 2>/dev/null || true
watcher=
