// Only type checked, by `npm run check`.
import type { Config } from "../snowhook/index.js";

export const config: Config = {
  hooks: {
    "pre-commit": {
      parallel: true,
      commands: [{ name: "eslint", run: "npx eslint", glob: ["*.js"] }],
    },
  },
  messages: { max_length: 50 },
};

// @ts-expect-error: a command needs something to run
export const incomplete: Config = { hooks: { "pre-commit": { commands: [{ name: "eslint" }] } } };

// @ts-expect-error: there is no such hook
export const misspelled: Config = { hooks: { "pre-comit": {} } };
