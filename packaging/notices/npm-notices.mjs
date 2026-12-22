// Prints the licences of the npm packages bundled into dseg's app front end, in the format
// of about.hbs. generate.sh runs it; see its header.
//
//   node packaging/notices/npm-notices.mjs APP_DIR
//
// APP_DIR is the app's folder, with `npm ci` already run in it. The packages are the ones
// package-lock.json does not mark as development-only: the ones the front end's build
// bundles. Each must ship a licence file; a package without one fails the run, so that
// its notice is found by hand before it ships.

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const appDir = process.argv[2];
if (!appDir) {
  console.error("usage: node npm-notices.mjs APP_DIR");
  process.exit(2);
}

const lock = JSON.parse(readFileSync(join(appDir, "package-lock.json"), "utf8"));
const bundled = Object.entries(lock.packages)
  .filter(([path, entry]) => path.startsWith("node_modules/") && !entry.dev && !entry.devOptional)
  .map(([path]) => path)
  .sort();

const LICENCE_FILE = /^(licen[cs]e|copying)(\.(md|txt))?$/i;

function repositoryUrl(repository) {
  const url = typeof repository === "string" ? repository : repository?.url;
  if (!url) return null;
  return url.replace(/^git\+/, "").replace(/^git:\/\//, "https://").replace(/\.git$/, "");
}

let failed = false;
for (const path of bundled) {
  const dir = join(appDir, path);
  if (!existsSync(join(dir, "package.json"))) {
    console.error(`npm-notices: ${path} is not installed; run npm ci in ${appDir} first`);
    failed = true;
    continue;
  }
  const manifest = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const file = readdirSync(dir).find((name) => LICENCE_FILE.test(name));
  if (!file) {
    console.error(`npm-notices: ${manifest.name} ${manifest.version} ships no licence file`);
    failed = true;
    continue;
  }
  const source = [`https://www.npmjs.com/package/${manifest.name}/v/${manifest.version}`];
  const repository = repositoryUrl(manifest.repository);
  if (repository) source.push(repository);
  console.log("--------------------------------------------------------------------------------");
  console.log(manifest.license ?? "See the licence text");
  console.log("");
  console.log("Used by:");
  console.log(`  ${manifest.name} ${manifest.version}, source at ${source.join(" and ")}`);
  console.log("");
  console.log(readFileSync(join(dir, file), "utf8").trimEnd());
  console.log("");
}
if (failed) process.exit(1);
