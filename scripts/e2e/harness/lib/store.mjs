// store.mjs — the app's own encrypted persistence as the harness reads it:
// one decryption path (store_read.js), an mtime cache so repeated polls
// skip the decrypt round-trip while the file is unchanged, and typed
// accessors the scenarios share.

import fs from 'node:fs';
import { readStoreJson } from '../../store_read.js';

export class Store {
  constructor(storePath) {
    this.storePath = storePath;
    this.mtime = null;
    this.parsed = {};
  }

  #readThrough() {
    let mtime = null;
    try {
      mtime = fs.statSync(this.storePath).mtimeMs;
    } catch {
      mtime = null;
    }
    if (mtime === null) {
      this.parsed = {};
      this.mtime = null;
      return;
    }
    if (mtime !== this.mtime) {
      try {
        this.parsed = readStoreJson(this.storePath);
      } catch {
        this.parsed = {};
      }
      this.mtime = mtime;
    }
  }

  /** history[0] is the front (newest); entries are strings or { image }. */
  history() {
    this.#readThrough();
    return Array.isArray(this.parsed.history) ? this.parsed.history : [];
  }

  frontText() {
    const front = this.history()[0];
    return typeof front === 'string' ? front : '';
  }

  textAt(index) {
    const item = this.history()[index];
    return typeof item === 'string' ? item : null;
  }

  occurrencesOf(text) {
    return this.history().filter((item) => item === text).length;
  }

  length() {
    return this.history().length;
  }
}
