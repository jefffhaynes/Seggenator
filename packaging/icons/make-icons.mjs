// Renders the app's icon (app/public/icon.svg) into the icon files the installers need:
//   dseg.ico   Windows: Start menu shortcut, and the entry in Installed apps
//   dseg.icns  macOS: dseg.app
//   dseg.png   512 px, for anything that wants a bitmap
// Linux desktops use the SVG itself.
//
// The results are checked in, so builds don't need this. Run it again after changing the
// SVG, from a folder where @resvg/resvg-js is installed:
//
//   mkdir icon-work && cd icon-work && npm install @resvg/resvg-js
//   node <repo>/packaging/icons/make-icons.mjs <repo>

import { createRequire } from "node:module";
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const require = createRequire(join(process.cwd(), "noop.js"));
const { Resvg } = require("@resvg/resvg-js");

const repo = resolve(process.argv[2] ?? ".");
const svg = readFileSync(join(repo, "app/public/icon.svg"));
const out = join(repo, "packaging/icons");

function png(size) {
  return Buffer.from(
    new Resvg(svg, { fitTo: { mode: "width", value: size } }).render().asPng(),
  );
}

// ICO: a directory of images, each stored as a PNG (read by Windows Vista and later).
function ico(sizes) {
  const images = sizes.map(png);
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0); // reserved
  header.writeUInt16LE(1, 2); // 1 = icon
  header.writeUInt16LE(images.length, 4);
  const entries = [];
  let offset = 6 + 16 * images.length;
  images.forEach((data, i) => {
    const size = sizes[i];
    const entry = Buffer.alloc(16);
    entry.writeUInt8(size >= 256 ? 0 : size, 0); // 0 means 256
    entry.writeUInt8(size >= 256 ? 0 : size, 1);
    entry.writeUInt8(0, 2); // no palette
    entry.writeUInt8(0, 3);
    entry.writeUInt16LE(1, 4); // planes
    entry.writeUInt16LE(32, 6); // bits per pixel
    entry.writeUInt32LE(data.length, 8);
    entry.writeUInt32LE(offset, 12);
    offset += data.length;
    entries.push(entry);
  });
  return Buffer.concat([header, ...entries, ...images]);
}

// ICNS: typed chunks, each a PNG, after an 8-byte header.
function icns(types) {
  const chunks = types.map(([type, size]) => {
    const data = png(size);
    const head = Buffer.alloc(8);
    head.write(type, 0, "ascii");
    head.writeUInt32BE(8 + data.length, 4);
    return Buffer.concat([head, data]);
  });
  const body = Buffer.concat(chunks);
  const head = Buffer.alloc(8);
  head.write("icns", 0, "ascii");
  head.writeUInt32BE(8 + body.length, 4);
  return Buffer.concat([head, body]);
}

writeFileSync(join(out, "dseg.ico"), ico([16, 20, 24, 32, 40, 48, 64, 128, 256]));
writeFileSync(
  join(out, "dseg.icns"),
  icns([
    ["icp4", 16],
    ["icp5", 32],
    ["ic11", 32], // 16 pt at 2x
    ["ic12", 64], // 32 pt at 2x
    ["ic07", 128],
    ["ic13", 256], // 128 pt at 2x
    ["ic08", 256],
    ["ic14", 512], // 256 pt at 2x
    ["ic09", 512],
    ["ic10", 1024], // 512 pt at 2x
  ]),
);
writeFileSync(join(out, "dseg.png"), png(512));
console.log(`wrote dseg.ico, dseg.icns and dseg.png to ${out}`);
