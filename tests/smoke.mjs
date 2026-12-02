import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const addon = require("../index.js");

assert.equal(typeof addon.version, "function");
assert.equal(addon.version(), "0.0.0");
assert.equal(addon.abiVersion(), 1);
assert.match(addon.describe(), /^transporter-core 0\.0\.0 \(abi 1\)$/);
assert.equal(addon.hello(), "Hello, world!");
assert.equal(addon.hello("Bun"), "Hello, Bun!");
assert.equal(addon.hello("  "), "Hello, world!");
assert.match(addon.nativeTarget(), /^(x86_64|aarch64)-(windows|linux|macos)$/);

const runtime = typeof Bun !== "undefined" ? "bun" : "node";
console.log(`ok web-transporter ${addon.version()} (${addon.nativeTarget()}) via ${runtime}`);
