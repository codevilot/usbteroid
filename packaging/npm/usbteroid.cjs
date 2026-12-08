#!/usr/bin/env node
'use strict';
const { createHash, timingSafeEqual } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { spawnSync } = require('node:child_process');

try {
  if (process.platform !== 'linux' || !['x64', 'arm64'].includes(process.arch)) {
    throw new Error(`Unsupported platform ${process.platform}/${process.arch}. USBteroid requires Linux x64 or arm64.`);
  }
  const name = `usbteroid-linux-${process.arch}`;
  const binary = require.resolve(`${name}/bin/usbteroid`);
  const expected = readFileSync(require.resolve(`${name}/SHA256SUMS`), 'utf8').split(/\s+/)[0];
  const actual = createHash('sha256').update(readFileSync(binary)).digest();
  if (!/^[a-f0-9]{64}$/.test(expected) || !timingSafeEqual(actual, Buffer.from(expected, 'hex'))) {
    throw new Error('USBteroid binary checksum mismatch');
  }
  const result = spawnSync(binary, process.argv.slice(2), { stdio: 'inherit' });
  if (result.error) throw result.error;
  if (result.signal) process.kill(process.pid, result.signal);
  else process.exitCode = result.status ?? 1;
} catch (error) {
  console.error(`usbteroid: ${error.message}`);
  process.exitCode = 1;
}
