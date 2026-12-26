// The schema is written by hand, so this keeps it in step with what the program accepts.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import Ajv from "ajv";
import { compileFromFile } from "json-schema-to-typescript";
import { parse } from "smol-toml";

const folder = new URL("../snowhook/", import.meta.url);
const schema = JSON.parse(readFileSync(new URL("schema.json", folder), "utf8"));
const accepts = new Ajv({ allErrors: true }).compile(schema);
const work = mkdtempSync(join(tmpdir(), "snowhook-schema-"));
execFileSync("git", ["init", "-q", work]);
after(() => rmSync(work, { recursive: true, force: true }));

/** What the program says about a config, or undefined when it accepts it. */
function problem(config) {
  writeFileSync(join(work, "snowhook.toml"), config);
  const done = spawnSync(process.env.SNOWHOOK_PROGRAM, ["pr", "--title", "feat: x"], {
    cwd: work,
    encoding: "utf8",
  });
  assert.equal(done.error, undefined);
  return done.status === 2 ? done.stderr : undefined;
}

const hook = schema.definitions["pre-commit-hook"];
const command = schema.definitions["pre-commit-command"];
for (const [table, properties] of [
  ["", schema.properties],
  ["[messages]", schema.properties.messages.properties],
  ["[pr]", schema.properties.pr.properties],
  ["[pr.body]", schema.properties.pr.properties.body.properties],
  ["[hooks.pre-commit]", hook.properties],
  ["[[hooks.pre-commit.commands]]", command.properties],
]) {
  test(`the schema has the same keys as the program in ${table || "the top level"}`, () => {
    // The program answers an unknown key with every key it knows.
    const known = problem(`${table}\nzzzzzz = 1\n`)
      .split("Valid keys:")[1]
      .match(/[a-z_]+/g);
    assert.deepEqual(Object.keys(properties).sort(), known.sort());
  });
}

test("only pre-commit may stage files", () => {
  const { stages_files: _, ...others } = command.properties;
  assert.deepEqual(schema.definitions.command.properties, others);
  assert.deepEqual(schema.definitions.hook.properties.parallel, hook.properties.parallel);
});

test("the schema has the same hooks as the program", () => {
  const known = problem("[hooks.zzzzzz]\n")
    .split("Valid hooks:")[1]
    .match(/[a-z-]+/g);
  assert.deepEqual(Object.keys(schema.properties.hooks.properties).sort(), known.sort());
});

for (const [name, config] of Object.entries({
  "an empty file": "",
  "every setting": `
[hooks.pre-commit]
parallel = true
[[hooks.pre-commit.commands]]
name = "a"
run = "echo {staged_files}"
glob = ["*.js", "*.ts"]
exclude = "dist/**"
cwd = "web"
shell = false
stages_files = true
[hooks.pre-commit.commands.env]
A = "1"
[messages]
types = ["feat"]
scopes = ["api"]
require_scope = true
max_length = 50
forbid_capital = true
forbid_full_stop = true
[pr.body]
enabled = true
required_sections = ["Summary"]
require_issue = true
require_checked = ["Tested"]
require_breaking_details = true
ignore_authors = ["dependabot[bot]"]
`,
})) {
  test(`the schema and the program both accept ${name}`, () => {
    assert.equal(problem(config), undefined);
    assert.ok(accepts(parse(config)), JSON.stringify(accepts.errors));
  });
}

const commandWith = (line) => `[[hooks.pre-commit.commands]]\nname = 'a'\nrun = 'a'\n${line}`;

for (const config of [
  "[mesages]",
  "[messages]\nmax_length = '72'",
  "[messages]\nmax_length = -1",
  "[messages]\nscopes = 'api'",
  "[[hooks.pre-commit.commands]]\nname = 'a'",
  "[[hooks.pre-commit.commands]]\nrun = 'a'",
  "[[hooks.pre-commit.commands]]\nname = ''\nrun = 'a'",
  "[[hooks.pre-commit.commands]]\nname = 'a'\nrun = 'a'\nenv = { A = 1 }",
  "[hooks.pre-comit]",
  "[[hooks.pre-push.commands]]\nname = 'a'\nrun = 'a'\nstages_files = false",
  "[messages]\ntypes = []",
  "[messages]\ntypes = ['bug fix']",
  "[messages]\nmax_length = 0",
  ...["cwd = '/tmp'", "cwd = '../x'", "cwd = 'a/../..'"].map(commandWith),
  ...["[]", "''", "' '", "'./*.js'", "'/a.js'", "['*.js', '']"].map((glob) =>
    commandWith(`glob = ${glob}`),
  ),
]) {
  test(`the schema and the program both reject ${JSON.stringify(config)}`, () => {
    assert.ok(problem(config));
    assert.ok(!accepts(parse(config)));
  });
}

test("the TypeScript types are generated from the schema", async () => {
  const types = await compileFromFile(
    new URL("schema.json", folder).pathname.replace(/^\/(\w:)/, "$1"),
  );
  const committed = readFileSync(new URL("index.d.ts", folder), "utf8").replaceAll("\r\n", "\n");
  assert.equal(committed, types, "run `npm run types`");
});
