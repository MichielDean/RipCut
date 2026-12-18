#!/usr/bin/env node
'use strict';

// Reads a RipCut store file (stores.json) and prints the decrypted store
// JSON to stdout, for the e2e harnesses. The run's store key comes from
// the RIPCUT_STORE_KEY env var (base64 of exactly 32 bytes; the app was
// launched with the same value and fully encrypts the store with it).
//
// Handles both on-disk forms:
// - the encrypted envelope:
//     {"v":1,"enc":"aes-256-gcm","data":"<base64(nonce||ciphertext||tag)>"}
//   with a 12-byte nonce prefix and a 16-byte GCM auth tag — the exact
//   framing of src-tauri/src/storefile.rs (formerly crypt.rs)
// - the legacy plaintext store (untagged store JSON), passed through
//
// On any failure: non-zero exit, one lowercase message on stderr.

import fs from 'node:fs';
import crypto from 'node:crypto';

function fail(msg) {
  console.error(`store_read.js: ${msg}`);
  process.exit(1);
}

const keyB64 = process.env.RIPCUT_STORE_KEY;
if (!keyB64) {
  fail('ripcut store key missing: set RIPCUT_STORE_KEY to the base64 key the app ran with');
}

const path = process.argv[2];
if (!path) {
  fail('usage: node store_read.js <stores.json> (ripecut key in RIPCUT_STORE_KEY)');
}

let text;
try {
  text = fs.readFileSync(path, 'utf8');
} catch (e) {
  fail(`unreadable store file "${path}": ${e.message}`);
}
if (!text.trim()) {
  fail('store file is empty');
}

let parsed;
try {
  parsed = JSON.parse(text);
} catch (e) {
  // legacy plaintext stores are raw JSON; anything unparseable fails loud
  fail(`store is neither plaintext json nor the encrypted envelope: ${e.message}`);
}

const isEnvelope =
  parsed && typeof parsed === 'object' && parsed.v === 1 && parsed.enc === 'aes-256-gcm' && typeof parsed.data === 'string';

if (!isEnvelope) {
  // legacy plaintext store: print as-is (the caller's parser treats it
  // exactly like the pre-encryption harness reads)
  process.stdout.write(text);
  process.exit(0);
}

const key = Buffer.from(String(keyB64).trim(), 'base64');
if (key.length !== 32) {
  fail(`ripcut store key decodes to ${key.length} bytes, expected 32`);
}

const sealed = Buffer.from(String(parsed.data), 'base64');
if (sealed.length <= 12) {
  fail(`sealed payload too short (${sealed.length} bytes)`);
}
const nonce = sealed.subarray(0, 12);
const ciphertext = sealed.subarray(12);
if (ciphertext.length <= 16) {
  fail('ciphertext too short for a 16-byte auth tag');
}
const tag = ciphertext.subarray(ciphertext.length - 16);
const body = ciphertext.subarray(0, ciphertext.length - 16);

let plain;
try {
  const decipher = crypto.createDecipheriv('aes-256-gcm', key, nonce);
  decipher.setAuthTag(tag);
  plain = Buffer.concat([decipher.update(body), decipher.final()]);
} catch (e) {
  fail(`decryption failed (wrong key or corrupted data): ${e.message}`);
}

const payload = plain.toString('utf8');
try {
  JSON.parse(payload);
} catch (e) {
  fail(`decrypted payload is not valid json: ${e.message}`);
}

process.stdout.write(payload);
