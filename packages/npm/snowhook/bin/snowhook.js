#!/usr/bin/env node
"use strict";
// Starts the program from the package for this system, which npm installs next to this one.
const { spawn } = require("node:child_process");

const name = `@snowhook/${process.platform}-${process.arch}`;

function findProgram() {
  try {
    return require.resolve(`${name}/bin/snowhook${process.platform === "win32" ? ".exe" : ""}`);
  } catch {
    console.error(
      `snowhook: the package ${name}, which holds the program for this system, is not installed.\n` +
        "Install it again with optional packages:\n" +
        "  npm install --include=optional\n" +
        "If node_modules was copied from another system, delete it first. Supported are macOS, Linux and\n" +
        "Windows on x64 and arm64.",
    );
    process.exit(2);
  }
}

const child = spawn(findProgram(), process.argv.slice(2), { stdio: "inherit" });

// The program stops its commands before it ends, so wait for it. Ctrl+C and Ctrl+\ reach it directly.
process.on("SIGINT", () => {});
process.on("SIGQUIT", () => {});
process.on("SIGTERM", () => child.kill("SIGTERM"));
process.on("SIGHUP", () => child.kill("SIGHUP"));

child.on("error", (error) => {
  console.error(`snowhook: cannot start the program: ${error.message}`);
  process.exit(2);
});
child.on("exit", (code) => process.exit(code ?? 1));
