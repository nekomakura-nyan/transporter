# web-transporter

Rust-powered HTTP server library for Node.js 22+ and Bun 1.4+.
The native core is written in Rust and exposed through N-API.

> Status: **M3** — JS API (`Router`, `createServer`, `Context`), middleware
> onion, params, JSON, error mapping. HTTP/2, TLS, WebSocket and static files
> are out of scope for v0.1.

## Layout

```
crates/transporter-abi    # std-only traits and value types (the adapter seam)
crates/transporter-core   # router / pipeline / lifecycle (M1+)
src/                      # N-API binding (cdylib)
tests/smoke.mjs           # Node and Bun smoke test
```

## Build and test

Requirements: Rust 1.98 (core/abi MSRV 1.85, N-API binding 1.88),
Node.js 22+, Bun 1.4+.

Run the HTTP server:

```powershell
cargo run -p transporter-server
# then open http://127.0.0.1:4040/
```

Library build and tests:
cargo test
npm install
npm run build
npm run test:all   # node tests/smoke.mjs && bun tests/smoke.mjs
```

The release build produces `web-transporter.<triple>.node` plus the generated
`index.js` / `index.d.ts` loader.

## Design

See [DESIGN.md](DESIGN.md). Key decisions:

- The core depends only on `transporter-abi`; external crates are isolated in
  adapter crates and can be replaced.
- Only MIT (or MIT-optional dual-licensed) dependencies are allowed.
- v0.1 targets Node.js 22+, Bun 1.4+, Windows x64 and Linux x64.

## License

MIT
