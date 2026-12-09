"use strict";

const native = require("./index.js");

class Router {
  constructor() {
    this.middlewares = [];
    this.routes = [];
  }

  use(middleware) {
    if (typeof middleware !== "function") {
      throw new TypeError("middleware must be a function");
    }
    this.middlewares.push(middleware);
    return this;
  }

  _register(method, path, handlers) {
    if (typeof path !== "string" || path.length === 0 || path[0] !== "/") {
      throw new TypeError(`route path must be a non-empty string starting with '/': ${path}`);
    }
    const fns = handlers.flat().filter((fn) => typeof fn === "function");
    if (fns.length === 0) {
      throw new TypeError(`route ${method} ${path} requires at least one handler`);
    }
    this.routes.push({ method, path, handlers: fns });
    return this;
  }

  get(path, ...handlers) { return this._register("GET", path, handlers); }
  post(path, ...handlers) { return this._register("POST", path, handlers); }
  put(path, ...handlers) { return this._register("PUT", path, handlers); }
  patch(path, ...handlers) { return this._register("PATCH", path, handlers); }
  delete(path, ...handlers) { return this._register("DELETE", path, handlers); }
  head(path, ...handlers) { return this._register("HEAD", path, handlers); }
  options(path, ...handlers) { return this._register("OPTIONS", path, handlers); }
}

class Context {
  constructor(arg, server) {
    this.method = arg.method;
    this.path = arg.path;
    this.params = arg.params || {};
    this.query = new URLSearchParams(arg.query || "");
    this.headers = {};
    for (const header of arg.headers || []) {
      const name = String(header.name).toLowerCase();
      if (!(name in this.headers)) this.headers[name] = header.value;
    }
    this.traceId = arg.traceId;
    this.requestId = arg.requestId;
    this.server = server;
    this.state = new Map();

    this._status = 204;
    this._statusSet = false;
    this._headers = [];
    this._body = null;
    this._contentType = null;
    this._responded = false;
    this._rawBody = Buffer.from(arg.body || []);
  }

  status(code) {
    this._status = code;
    this._statusSet = true;
    return this;
  }

  get statusCode() {
    return this._status;
  }

  setHeader(name, value) {
    this._headers.push({ name: String(name), value: String(value) });
    return this;
  }

  getHeader(name) {
    const lower = String(name).toLowerCase();
    for (let i = this._headers.length - 1; i >= 0; i--) {
      if (this._headers[i].name.toLowerCase() === lower) return this._headers[i].value;
    }
    return this.headers[lower];
  }

  text(body) {
    this._body = Buffer.from(String(body ?? ""), "utf8");
    this._contentType = "text/plain; charset=utf-8";
    if (!this._statusSet) this._status = 200;
    return this;
  }

  json(body) {
    this._body = Buffer.from(JSON.stringify(body ?? null), "utf8");
    this._contentType = "application/json; charset=utf-8";
    if (!this._statusSet) this._status = 200;
    return this;
  }

  send(body) {
    this._body = Buffer.isBuffer(body) ? body : Buffer.from(body ?? "");
    if (!this._statusSet) this._status = 200;
    return this;
  }

  redirect(location, code = 302) {
    this.status(code);
    this.setHeader("location", location);
    this._body = Buffer.alloc(0);
    return this;
  }

  body() {
    return this._rawBody;
  }

  jsonBody() {
    const text = this._rawBody.toString("utf8");
    return text.length === 0 ? null : JSON.parse(text);
  }

  _finish() {
    if (this._responded) return;
    this._responded = true;

    const headers = [...this._headers];
    if (this._contentType && !headers.some((h) => h.name.toLowerCase() === "content-type")) {
      headers.push({ name: "content-type", value: this._contentType });
    }

    const body = this._body === null ? Buffer.alloc(0) : this._body;
    this.server._native.respond(this.requestId, this._status, headers, body);
  }
}

class Server {
  constructor(options) {
    if (!options || typeof options !== "object") throw new TypeError("options is required");
    if (!options.router || !(options.router instanceof Router)) {
      throw new TypeError("options.router must be a Router");
    }
    this.options = options;
    this.router = options.router;
    this.handlers = [];
    this._closed = false;

    const nativeRouter = new native.NativeRouter();
    for (const route of this.router.routes) {
      const id = this.handlers.length;
      this.handlers.push(route.handlers);
      nativeRouter.add(route.method, route.path, id);
    }

    this._native = new native.NativeServer(
      {
        port: options.port,
        host: options.host,
        maxBodyBytes: options.maxBodyBytes,
        handlerTimeoutMs: options.handlerTimeoutMs,
        maxInFlight: options.maxInFlight,
      },
      nativeRouter,
      (err, payload) => {
        try {
          this._dispatch(payload);
        } catch (error) {
          // Swallow dispatch errors; the request has already failed.
        }
      }
    );
  }

  get port() {
    return this._native.port;
  }

  async listen() {
    await this._native.listen();
  }

  async close(options) {
    if (this._closed) return;
    this._closed = true;
    await this._native.close();
  }

  _dispatch(payload) {
    let arg;
    try {
      arg = typeof payload === "string" ? JSON.parse(payload) : payload;
    } catch (error) {
      return;
    }
    if (!arg) return;

    const handlers = this.handlers[arg.handlerId] || [];
    const ctx = new Context(arg, this);

    const chain = [...this.router.middlewares, ...handlers];
    let index = 0;
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      ctx._finish();
    };

    const next = async () => {
      if (index >= chain.length) return;
      const fn = chain[index++];
      await fn(ctx, next);
    };

    (async () => {
      try {
        await next();
        finish();
      } catch (error) {
        if (!ctx._responded) {
          ctx.status(500);
          ctx.text(error && error.message ? error.message : String(error));
          finish();
        }
      }
    })();
  }
}

function createServer(options) {
  return new Server(options);
}

module.exports = {
  Router,
  Server,
  Context,
  createServer,
  native,
};
