/**
 * Trash helpers for data under the browser service's profiles folder.
 */
import path from "node:path";
import { movePathToTrash as movePathToTrashWithAllowedRoots } from "@openclaw/fs-safe/advanced";
import { CONFIG_DIR } from "#host/text-utility-runtime";

/** Moves a path to trash only when it lives under the service's profiles folder. */
export async function movePathToTrash(targetPath: string): Promise<string> {
  return await movePathToTrashWithAllowedRoots(targetPath, {
    // Limit authority to the managed profiles; fs-safe also checks target identity,
    // realpaths, and symlinks.
    allowedRoots: [path.join(CONFIG_DIR, "profiles")],
  });
}
