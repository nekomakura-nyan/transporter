import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { createServer, Router } = require("../lib.js");

const app = new Router();
const seen = [];

app.use(async (ctx, next) => {
  seen.push(`before:${ctx.method}:${ctx.path}`);
  ctx.setHeader("x-middleware", "yes");
  await next();
  seen.push(`after:${ctx.statusCode}`);
});

app.get("/hello/:name", (ctx) => {
  ctx.json({ message: `Hi ${ctx.params.name}`, query: ctx.query.get("x") });
});

app.post("/echo", async (ctx) => {
  const body = ctx.body();
  ctx.status(201).setHeader("content-type", "application/json").send(body);
});

app.get("/state", (ctx) => {
  ctx.state.set("value", 42);
  ctx.json({ value: ctx.state.get("value") });
});

const server = createServer({ host: "127.0.0.1", port: 0, router: app });
await server.listen();
const base = `http://127.0.0.1:${server.port}`;

try {
  const hello = await fetch(`${base}/hello/world?x=42`);
  assert.equal(hello.status, 200);
  assert.equal(hello.headers.get("x-middleware"), "yes");
  assert.deepEqual(await hello.json(), { message: "Hi world", query: "42" });

  const echo = await fetch(`${base}/echo`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ ok: true }),
  });
  assert.equal(echo.status, 201);
  assert.deepEqual(await echo.json(), { ok: true });

  const state = await fetch(`${base}/state`);
  assert.equal(state.status, 200);
  assert.deepEqual(await state.json(), { value: 42 });

  const missing = await fetch(`${base}/nope`);
  assert.equal(missing.status, 404);

  assert.deepEqual(seen, [
    "before:GET:/hello/world", "after:200",
    "before:POST:/echo", "after:201",
    "before:GET:/state", "after:200",
  ]);
} finally {
  await server.close();
}

console.log(`ok m3 ${server.port}`);
