// Puts the npm packages together from built programs: one for each system, and `snowhook` itself.
//
//   node build.js <folder with a folder for each Rust target> <output folder>
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  cpSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));

/** Node's name for each system, and the Rust target that is built for it. */
export const TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-musl",
  "linux-x64": "x86_64-unknown-linux-musl",
  "win32-arm64": "aarch64-pc-windows-msvc",
  "win32-x64": "x86_64-pc-windows-msvc",
};

/** The version in Cargo.toml, so that it is written in one place only. */
function cargoVersion() {
  const cargo = readFileSync(join(here, "../../Cargo.toml"), "utf8");
  const found = cargo.match(/^\[workspace\.package\]\s[^[]*?^version = "(.+?)"/m);
  if (!found) throw new Error("there is no version in Cargo.toml");
  return found[1];
}

/** `programs` has the path of the built program for each key of TARGETS. */
export function build({ programs, out, version = cargoVersion() }) {
  const work = mkdtempSync(join(tmpdir(), "snowhook-build-"));
  mkdirSync(out, { recursive: true });
  const base = JSON.parse(readFileSync(join(here, "snowhook/package.json"), "utf8"));
  const names = Object.keys(TARGETS);
  try {
    for (const name of names) {
      const [os, cpu] = name.split("-");
      const folder = join(work, name);
      const file = `bin/snowhook${os === "win32" ? ".exe" : ""}`;
      mkdirSync(join(folder, "bin"), { recursive: true });
      copyFileSync(programs[name], join(folder, file));
      // Files that were downloaded from another CI job are no longer executable.
      chmodSync(join(folder, file), 0o755);
      copyFileSync(join(here, "snowhook/LICENSE"), join(folder, "LICENSE"));
      const { license, repository, homepage, engines } = base;
      const description = `The snowhook program for ${name}. Install the package "snowhook" instead`;
      writeFileSync(join(folder, "README.md"), `# @snowhook/${name}\n\n${description}.\n`);
      pack(folder, out, {
        name: `@snowhook/${name}`,
        version,
        description,
        license,
        repository,
        homepage,
        engines,
        os: [os],
        cpu: [cpu],
        files: ["bin"],
        preferUnplugged: true,
      });
    }
    const main = join(work, "snowhook");
    cpSync(join(here, "snowhook"), main, { recursive: true });
    const optionalDependencies = Object.fromEntries(
      names.map((name) => [`@snowhook/${name}`, version]),
    );
    pack(main, out, { ...base, version, optionalDependencies });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** Writes package.json and packs the folder. The manifest is kept next to the archive. */
function pack(folder, out, manifest) {
  const json = `${JSON.stringify(manifest, null, 2)}\n`;
  writeFileSync(join(folder, "package.json"), json);
  const windows = process.platform === "win32";
  const target = windows ? `"${resolve(out)}"` : resolve(out);
  const args = ["pack", "--silent", "--pack-destination", target];
  const file = execFileSync("npm", args, { cwd: folder, encoding: "utf8", shell: windows }).trim();
  writeFileSync(join(out, file.replace(/\.tgz$/, ".json")), json);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [from, out] = process.argv.slice(2);
  if (!from || !out) {
    console.error(
      "usage: node build.js <folder with a folder for each Rust target> <output folder>",
    );
    process.exit(2);
  }
  const programs = Object.fromEntries(
    Object.entries(TARGETS).map(([name, target]) => [
      name,
      join(from, target, `snowhook${name.startsWith("win32") ? ".exe" : ""}`),
    ]),
  );
  build({ programs, out });
}
