// Every test worker gets its own service home, so modules that read JT_BROWSER_HOME at import
// time find one and tests never touch a real data folder.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

if (!process.env.JT_BROWSER_HOME) {
  process.env.JT_BROWSER_HOME = fs.mkdtempSync(path.join(os.tmpdir(), "jt-browser-test-home-"));
}
