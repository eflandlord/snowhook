// Installs the packed packages in new projects. Needs SNOWHOOK_PROGRAM, the path of a built program.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { build, TARGETS } from "../build.js";
import { startRegistry } from "./registry.js";

const windows = process.platform === "win32";
const here = `${process.platform}-${process.arch}`;
const work = mkdtempSync(join(tmpdir(), "snowhook npm "));
const dist = join(work, "dist");
let registry;

before(async () => {
  const program = process.env.SNOWHOOK_PROGRAM;
  assert.ok(program, "set SNOWHOOK_PROGRAM to the path of a built program");
  // The packages for other systems get a small file, because npm must not install them here.
  const other = fileURLToPath(import.meta.url);
  const programs = Object.fromEntries(
    Object.keys(TARGETS).map((name) => [name, name === here ? program : other]),
  );
  build({ programs, out: dist });
  registry = await startRegistry(dist);
});

after(() => {
  registry.close();
  rmSync(work, { recursive: true, force: true, maxRetries: 5 });
});

/** A new project with its own npm cache, where no other copy of Snowhook can be found. */
function project(registryUrl = registry.url) {
  const root = mkdtempSync(join(work, "project "));
  const env = { ...process.env, npm_config_registry: registryUrl };
  for (const name of Object.keys(env)) {
    if (/^(CI|SNOWHOOK.*|GIT_.*|npm_(?!config_registry).*)$/i.test(name)) delete env[name];
  }
  Object.assign(env, {
    npm_config_cache: join(root, "..", "cache"),
    npm_config_update_notifier: "false",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_AUTHOR_NAME: "Test",
    GIT_AUTHOR_EMAIL: "test@example.invalid",
    GIT_COMMITTER_NAME: "Test",
    GIT_COMMITTER_EMAIL: "test@example.invalid",
  });
  const run = (command, ...args) =>
    new Promise((resolve) => {
      // npm and npx are batch files on Windows, which need a shell.
      const shell = windows && command !== "git" && command !== process.execPath;
      const quoted = shell ? args.map((arg) => `"${arg}"`) : args;
      execFile(command, quoted, { cwd: root, env, shell }, (error, stdout, stderr) =>
        resolve({ code: error ? error.code : 0, text: stdout + stderr }),
      );
    });
  const succeed = async (...command) => {
    const { code, text } = await run(...command);
    assert.equal(code, 0, text);
    return text;
  };
  const write = (file, text) => writeFileSync(join(root, file), text);
  return { root, env, run, succeed, write };
}

async function installed() {
  const it = project();
  await it.succeed("git", "init", "-q");
  it.write("snowhook.toml", "[messages]\n");
  it.write(
    "package.json",
    JSON.stringify({ name: "example", private: true, scripts: { prepare: "snowhook install" } }),
  );
  await it.succeed("npm", "install", "-D", "snowhook");
  return it;
}

test("a new project blocks a bad commit, and so does a clone of it", async () => {
  const { root, run, succeed, write } = await installed();
  // npm runs `prepare` after a plain `npm install`, but not when it adds a package.
  await succeed("npm", "run", "prepare");
  const blocked = await run("git", "commit", "--allow-empty", "-m", "Add login");
  assert.notEqual(blocked.code, 0);
  assert.match(blocked.text, /feat: add login/);
  write(".gitignore", "node_modules\n");
  await succeed("git", "add", ".");
  await succeed("git", "commit", "-m", "feat: add login");
  assert.match(await succeed("npx", "snowhook", "doctor"), /No problems/);

  const clone = project();
  await clone.succeed("git", "clone", "-q", root, ".");
  await clone.succeed("npm", "install");
  assert.notEqual((await clone.run("git", "commit", "--allow-empty", "-m", "Add login")).code, 0);
});

test("only the package for this system is installed", async () => {
  const { root } = await installed();
  assert.deepEqual(readdirSync(join(root, "node_modules/@snowhook")), [here]);
});

test("exit codes, arguments, stdin and output pass through", async () => {
  const { root, env, run } = await installed();
  const launcher = join(root, "node_modules/snowhook/bin/snowhook.js");
  const title = "feat: 'a' \"b\" $(c) %PATH%  d";
  assert.equal((await run(process.execPath, launcher, "pr", "--title", title)).code, 0);
  assert.equal((await run(process.execPath, launcher, "pr", "--title", "Add login")).code, 1);
  assert.equal((await run(process.execPath, launcher, "nonsense")).code, 2);

  writeFileSync(join(root, "snowhook.toml"), "[pr.body]\nenabled = true\nrequire_issue = true\n");
  const child = spawn(process.execPath, [launcher, "pr", "--body-file", "-"], { cwd: root, env });
  child.stdin.end("Closes #12");
  assert.equal(await new Promise((resolve) => child.on("exit", resolve)), 0);
});

test("a missing platform package is explained", async () => {
  const without = await startRegistry(dist, [`@snowhook/${here}`]);
  try {
    const { run, succeed, write } = project(without.url);
    write("package.json", JSON.stringify({ name: "example", private: true }));
    await succeed("npm", "install", "-D", "snowhook");
    const { code, text } = await run("npx", "snowhook", "--version");
    assert.equal(code, 2);
    assert.match(text, new RegExp(`@snowhook/${here}`));
    assert.match(text, /--include=optional/);
  } finally {
    without.close();
  }
});

for (const signal of ["SIGINT", "SIGQUIT", "SIGHUP", "SIGTERM"]) {
  test(`the launcher waits for the program after ${signal}`, { skip: windows }, async () => {
    const { root, env } = await installed();
    writeFileSync(
      join(root, "snowhook.toml"),
      `[[hooks.pre-commit.commands]]
name = "slow"
shell = true
run = 'trap "sleep 0.5; echo saved > file; exit 1" TERM; echo > ready; sleep 30 & wait'
`,
    );
    const launcher = join(root, "node_modules/snowhook/bin/snowhook.js");
    const args = [launcher, "run", "pre-commit"];
    // A terminal sends the signal to the whole group, which `detached` makes.
    const child = spawn(process.execPath, args, { cwd: root, env, detached: true });
    const deadline = Date.now() + 10_000;
    while (!existsSync(join(root, "ready"))) {
      assert.ok(Date.now() < deadline, "the command never started");
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    process.kill(signal === "SIGTERM" ? child.pid : -child.pid, signal);
    assert.notEqual(await new Promise((resolve) => child.on("exit", resolve)), 0);
    assert.equal(readFileSync(join(root, "file"), "utf8"), "saved\n");
  });
}
