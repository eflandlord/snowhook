// A tiny npm registry on this machine, so the tests install the packages as a user would.
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";

/** Serves the packages in `dist`, except those in `missing`. */
export async function startRegistry(dist, missing = []) {
  const packages = new Map();
  for (const file of readdirSync(dist).filter((name) => name.endsWith(".tgz"))) {
    const data = readFileSync(join(dist, file));
    const manifest = JSON.parse(readFileSync(join(dist, file.replace(/\.tgz$/, ".json")), "utf8"));
    packages.set(manifest.name, { file, data, manifest });
  }
  const server = createServer((request, response) => {
    const path = decodeURIComponent(request.url.slice(1));
    const url = `http://127.0.0.1:${server.address().port}`;
    const tarball = [...packages.values()].find(({ file }) => path === `-/${file}`);
    if (tarball) return response.end(tarball.data);
    const found = missing.includes(path) ? undefined : packages.get(path);
    if (!found) return response.writeHead(404).end("{}");
    const { manifest, data, file } = found;
    const integrity = `sha512-${createHash("sha512").update(data).digest("base64")}`;
    const version = { ...manifest, dist: { tarball: `${url}/-/${file}`, integrity } };
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify({
        name: manifest.name,
        "dist-tags": { latest: manifest.version },
        versions: { [manifest.version]: version },
      }),
    );
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${server.address().port}/`, close: () => server.close() };
}
