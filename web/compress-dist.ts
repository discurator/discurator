// Writes a Brotli (`.br`) and a gzip (`.gz`) copy beside each text file and
// `.wasm` of a build, for the server to send to a browser that accepts one
// (crates/server/src/web.rs, #1324). The image's build runs it once
// (Dockerfile), so both can take as long as they need to be small. Fonts and
// pictures are compressed already, and a copy that isn't smaller isn't kept.
//
//   node compress-dist.ts [<directory>]    (dist by default)

import { readdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip } from "node:zlib";

const COMPRESSED = new Set([".css", ".html", ".js", ".svg", ".wasm", ".webmanifest"]);

const root = process.argv[2] ?? path.join(import.meta.dirname, "dist");

async function compress(file: string) {
  const plain = await readFile(file);
  const copies = {
    br: await promisify(brotliCompress)(plain, {
      params: {
        [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
        [constants.BROTLI_PARAM_SIZE_HINT]: plain.length,
      },
    }),
    gz: await promisify(gzip)(plain, { level: constants.Z_BEST_COMPRESSION }),
  };
  for (const [extension, copy] of Object.entries(copies)) {
    if (copy.length < plain.length) await writeFile(`${file}.${extension}`, copy);
  }
  return { plain: plain.length, br: copies.br.length, gz: copies.gz.length };
}

const files = (await readdir(root, { recursive: true, withFileTypes: true }))
  .filter((entry) => entry.isFile() && COMPRESSED.has(path.extname(entry.name)))
  .map((entry) => path.join(entry.parentPath, entry.name));
if (files.length === 0) throw new Error(`nothing to compress in ${root}`);

const sizes = await Promise.all(files.map(compress));
const kB = (of: "plain" | "br" | "gz") =>
  `${Math.round(sizes.reduce((sum, size) => sum + size[of], 0) / 1000)} kB`;
console.log(`${files.length} files compressed: ${kB("plain")}, ${kB("br")} in Brotli, ${kB("gz")} in gzip`);
