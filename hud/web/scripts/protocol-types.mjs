import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const web = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const archive = path.join(
  web,
  "../../codex-rs/app-server-protocol/schema/precomputed/app-server-exports-experimental.json.zst",
);
const out = path.join(web, "src/protocol");

const exports = JSON.parse(zlib.zstdDecompressSync(fs.readFileSync(archive)));
fs.rmSync(out, { recursive: true, force: true });
for (const [file, source] of Object.entries(exports.typescript)) {
  const target = path.join(out, file);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, source);
}
