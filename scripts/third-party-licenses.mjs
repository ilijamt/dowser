// Writes the licences of the npm packages bundled into the QAM panel (the repository root) and
// the web UI (web/) to stdout, for dist/THIRD_PARTY_LICENSES.
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const packages = new Map();
for (const dir of [".", "web"]) {
  const out = execFileSync("pnpm", ["licenses", "list", "--prod", "--json"], { cwd: dir });
  for (const [license, list] of Object.entries(JSON.parse(out))) {
    for (const pkg of list) {
      pkg.versions.forEach((version, i) => {
        packages.set(`${pkg.name}@${version}`, { ...pkg, version, path: pkg.paths[i], license });
      });
    }
  }
}

const licenseText = (path) => {
  const file = readdirSync(path).find((f) => /^(licen[cs]e|copying)/i.test(f));
  return file ? readFileSync(join(path, file), "utf8").trim() : null;
};

let text = "Third-party licences of the npm packages in the QAM panel and the web UI.\n";
for (const key of [...packages.keys()].sort()) {
  const pkg = packages.get(key);
  text += `\n${"=".repeat(80)}\n${pkg.name} ${pkg.version} (${pkg.license})\n`;
  if (pkg.homepage) text += `${pkg.homepage}\n`;
  text += `\n${licenseText(pkg.path) ?? `${pkg.license}, ${pkg.author ?? "no author listed"}. No licence file in the package.`}\n`;
}
process.stdout.write(text);
