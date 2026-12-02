import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const addon = require("../index.js");
const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

assert.equal(typeof addon.version, "function");
assert.equal(addon.version(), pkg.version);
assert.equal(addon.abiVersion(), 1);
assert.match(addon.describe(), /^transporter-core \d+\.\d+\.\d+ \(abi 1\)$/);
assert.equal(addon.hello(), "Hello, world!");
assert.equal(addon.hello("Bun"), "Hello, Bun!");
assert.equal(addon.hello("  "), "Hello, world!");
assert.match(addon.nativeTarget(), /^(x86_64|aarch64)-(windows|linux|macos)$/);

const runtime = typeof Bun !== "undefined" ? "bun" : "node";
console.log(`ok web-transporter ${addon.version()} (${addon.nativeTarget()}) via ${runtime}`);
