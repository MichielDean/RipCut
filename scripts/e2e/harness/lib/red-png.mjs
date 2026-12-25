// image-capture plumbing: build a minimal valid 8x8 red RGB PNG
// dependency-free and drop it on the pasteboard; the front store entry then
// carries { image } and the file lands under images/.
import zlib from 'node:zlib';
import fs from 'node:fs';

export function makeMinimalRedPng(filePath) {
  const w = 8;
  const h = 8;
  const raw = Buffer.alloc(h * (1 + w * 3));
  for (let y = 0; y < h; y += 1) {
    const row = y * (1 + w * 3);
    raw[row] = 0;
    for (let x = 0; x < w; x += 1) {
      const off = row + 1 + x * 3;
      raw[off] = 0xff;
      raw[off + 1] = 0x00;
      raw[off + 2] = 0x00;
    }
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, 'utf8'), data]);
    const crc = Buffer.from([0, 0, 0, 0]);
    crc.writeInt32BE(crcInt(body), 0);
    return Buffer.concat([Buffer.from([0, 0, 0, data.length]), body, crc]);
  };
  const crcTable = (() => {
    const t = new Int32Array(256);
    for (let n = 0; n < 256; n += 1) {
      let c = n;
      for (let k = 0; k < 8; k += 1) {
        c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      }
      t[n] = c;
    }
    return t;
  })();
  const crcInt = (buf) => {
    let c = -1;
    for (const byte of buf) {
      c = crcTable[(c ^ byte) & 0xff] ^ (c >>> 8);
    }
    return c ^ -1;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // color type rgb
  const png = Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ]);
  fs.writeFileSync(filePath, png);
  return filePath;
}
