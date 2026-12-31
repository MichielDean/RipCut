#!/usr/bin/env node
'use strict';

// Reads a RipCut store file and prints the decrypted store JSON to stdout,
// for the e2e harnesses. The run's store key comes from the RIPCUT_STORE_KEY
// env var (base64 of exactly 32 bytes; the app was launched with the same
// value and fully encrypts the store with it). One envelope serves every
// persisted secret: the clipboard stores (stores.json —
// src-tauri/src/storefile.rs) and the dictation store + per-take WAVs
// (dictations.json + dictations.json.audio/ — src/crypt.rs shared
// envelope, the same framing).
//
// Handles both on-disk forms:
// - the encrypted envelope:
//     {"v":1,"enc":"aes-256-gcm","data":"<base64(nonce||ciphertext||tag)>"}
//   with a 12-byte nonce prefix and a 16-byte GCM auth tag — the exact
//   framing of src-tauri/src/crypt.rs
// - the legacy plaintext store (untagged store JSON), passed through
//
// On any failure: non-zero exit, one lowercase message on stderr.

import fs from 'node:fs';
import crypto from 'node:crypto';

function fail(msg) {
  console.error(`store_read.js: ${msg}`);
  process.exit(1);
}

// CLI: print the decrypted store JSON to stdout. The run's store key comes
// from RIPCUT_STORE_KEY (base64 of exactly 32 bytes; the app was launched
// with the same value and fully encrypts the store with it). Handles both
// on-disk forms — the {"v":1,"enc":"aes-256-gcm","data":...} envelope with
// a 12-byte nonce prefix and 16-byte GCM tag (src-tauri/src/crypt.rs)
// and the legacy plaintext store (passed through). Non-zero exit with one
// lowercase stderr line on any failure. Exported for the node harness.
const executedDirectly = process.argv[1] && import.meta.url === (await import('node:url')).pathToFileURL(process.argv[1]).href;
const argPath = executedDirectly ? process.argv[2] : undefined;
if (argPath !== undefined) {
  // CLI branch: decode failures exit loudly; every exported decode call
  // (harness side) throws instead, so poll loops catch and keep running
  try {
    process.stdout.write(JSON.stringify(readStoreJson(argPath)));
  } catch (e) {
    fail(e.message);
  }
}

export function readStoreJson(storePath) {
  return decodeStoreText(readText(storePath), `store file "${storePath}"`);
}

// The decryption decode, throwing (the harnesses poll and catch): the
// same dual-form tolerance as the CLI — an envelope decrypts, legacy
// plaintext passes through. `what` names the file in error messages.
export function decodeStoreText(text, what = 'store file') {
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch (e) {
    throw new Error(`${what} is neither plaintext json nor the encrypted envelope: ${e.message}`);
  }
  if (!isEncrypted(parsed)) {
    // legacy plaintext store: parsed as-is (the caller's parser treats it
    // exactly like the pre-encryption harness reads)
    return parsed;
  }
  return JSON.parse(decryptEnvelope(parsed).toString('utf8'));
}

// The plaintext BYTES behind a store artifact — the dictation audio
// reader's surface (an audio envelope decrypts to the take's WAV; a
// legacy plain wav passes through unchanged).
export function readStoreBytes(storePath) {
  const bytes = (() => {
    try {
      return fs.readFileSync(storePath);
    } catch (e) {
      throw new Error(`unreadable store file "${storePath}": ${e.message}`);
    }
  })();
  // a plain wav carries the RIFF magic; everything else utf8 goes through
  // the decode (an envelope is utf8 JSON, so is a legacy plain store)
  if (bytes.subarray(0, 4).toString() === 'RIFF') {
    return bytes;
  }
  let parsed;
  try {
    parsed = JSON.parse(bytes.toString('utf8'));
  } catch (e) {
    throw new Error(`store artifact "${storePath}" is neither a plain wav nor the encrypted envelope: ${e.message}`);
  }
  if (!isEncrypted(parsed)) {
    // legacy plaintext artifact bytes, passed through
    return bytes;
  }
  // the per-take audio envelope wraps wav bytes, not JSON: no json check
  return decryptEnvelope(parsed, { requireJson: false });
}

function readText(storePath) {
  const text = fs.readFileSync(storePath, 'utf8'); // throws on absence
  if (!text.trim()) {
    throw new Error(`store file "${storePath}" is empty`);
  }
  return text;
}

function isEncrypted(parsed) {
  return (
    parsed && typeof parsed === 'object' && parsed.v === 1 && parsed.enc === 'aes-256-gcm' && typeof parsed.data === 'string'
  );
}

function sealedKey() {
  const keyB64 = process.env.RIPCUT_STORE_KEY;
  if (!keyB64) {
    throw new Error('ripcut store key missing: set RIPCUT_STORE_KEY to the base64 key the app ran with');
  }
  const key = Buffer.from(String(keyB64).trim(), 'base64');
  if (key.length !== 32) {
    throw new Error(`ripcut store key decodes to ${key.length} bytes, expected 32`);
  }
  return key;
}

function decryptEnvelope(parsed, { requireJson = true } = {}) {
  const key = sealedKey();
  const sealed = Buffer.from(String(parsed.data), 'base64');
  if (sealed.length <= 12) {
    throw new Error(`sealed payload too short (${sealed.length} bytes)`);
  }
  const nonce = sealed.subarray(0, 12);
  const ciphertext = sealed.subarray(12);
  if (ciphertext.length <= 16) {
    throw new Error('ciphertext too short for a 16-byte auth tag');
  }
  const tag = ciphertext.subarray(ciphertext.length - 16);
  const body = ciphertext.subarray(0, ciphertext.length - 16);
  let plain;
  try {
    const decipher = crypto.createDecipheriv('aes-256-gcm', key, nonce);
    decipher.setAuthTag(tag);
    plain = Buffer.concat([decipher.update(body), decipher.final()]);
  } catch (e) {
    throw new Error(`decryption failed (wrong key or corrupted data): ${e.message}`);
  }
  if (requireJson) {
    try {
      JSON.parse(plain.toString('utf8'));
    } catch (e) {
      throw new Error(`decrypted payload is not valid json: ${e.message}`);
    }
  }
  return plain; // Buffer: utf8 text or raw wav bytes, per the caller
}

