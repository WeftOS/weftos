/**
 * The Tapestry project directory: `.tapestry/` is what WeftOS writes; a pre-rename `.grok/`
 * is still read, never deleted and never moved. Same rule as crates/weftos/src/init/project_dir.rs.
 */
import { existsSync, statSync } from "node:fs";
import { join } from "node:path";

export const PROJECT_DIR = ".tapestry";
export const LEGACY_PROJECT_DIR = ".grok"; // deprecated pre-rename name, read-only fallback

function isDir(p) {
  try {
    return statSync(p).isDirectory();
  } catch {
    return false;
  }
}

/**
 * Pick the project directory under `base`: `.tapestry` when it exists, else `.grok` when only that
 * exists, else `.tapestry`. `notice` is one line when both exist or only the legacy one does.
 * @returns {{ name: string, path: string, notice: string | null }}
 */
export function resolveProjectDir(base) {
  const current = isDir(join(base, PROJECT_DIR));
  const legacy = isDir(join(base, LEGACY_PROJECT_DIR));
  let name = PROJECT_DIR;
  let notice = null;
  if (current && legacy) {
    notice = `${PROJECT_DIR}/ and ${LEGACY_PROJECT_DIR}/ both exist in ${base}; using ${PROJECT_DIR}/`;
  } else if (legacy) {
    name = LEGACY_PROJECT_DIR;
    notice = `reading legacy ${LEGACY_PROJECT_DIR}/ in ${base}; ${PROJECT_DIR}/ is preferred`;
  }
  return { name, path: join(base, name), notice };
}

/** Path of `rel` (relative to the project directory) to read: the `.tapestry` copy, else the legacy copy, else null. */
export function locateProjectFile(base, rel) {
  for (const dir of [PROJECT_DIR, LEGACY_PROJECT_DIR]) {
    const p = join(base, dir, rel);
    if (existsSync(p)) return p;
  }
  return null;
}
