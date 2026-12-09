export type Handler = (ctx: Context) => void | Promise<void>;
export type Middleware = (ctx: Context, next: () => Promise<void>) => void | Promise<void>;

export interface ServerOptions {
  port?: number;
  host?: string;
  router: Router;
  maxBodyBytes?: number;
  maxHeaderBytes?: number;
  handlerTimeoutMs?: number;
  maxInFlight?: number;
  keepAliveMs?: number;
  trailingSlash?: "strict" | "ignore";
  logging?: {
    level?: "trace" | "debug" | "info" | "warn" | "error" | "off";
    format?: "text" | "json";
    sink?: (record: unknown) => void;
  };
  onError?: (err: Error, ctx: Context) => void;
}

export interface ServerStats {
  connections: number;
  requests: number;
  inflight: number;
  rejected: number;
  timeouts: number;
  uptimeMs: number;
}

export class Router {
  use(middleware: Middleware): this;
  get(path: string, ...handlers: Handler[]): this;
  post(path: string, ...handlers: Handler[]): this;
  put(path: string, ...handlers: Handler[]): this;
  patch(path: string, ...handlers: Handler[]): this;
  delete(path: string, ...handlers: Handler[]): this;
  head(path: string, ...handlers: Handler[]): this;
  options(path: string, ...handlers: Handler[]): this;
}

export class Context {
  readonly method: string;
  readonly path: string;
  readonly params: Readonly<Record<string, string>>;
  readonly query: URLSearchParams;
  readonly headers: Readonly<Record<string, string>>;
  readonly traceId: string;
  readonly remoteAddress?: string;

  status(code: number): this;
  setHeader(name: string, value: string): this;
  getHeader(name: string): string | undefined;

  text(body: string): this;
  json(body: unknown): this;
  send(body: Uint8Array): this;
  redirect(location: string, code?: 301 | 302 | 303 | 307 | 308): this;

  body(): Uint8Array;
  jsonBody<T = unknown>(): T;
  readonly state: Map<string, unknown>;
}

export class Server {
  constructor(options: ServerOptions);
  readonly port: number;
  readonly host: string;
  readonly stats: ServerStats;
  listen(): Promise<void>;
  close(options?: { force?: boolean; graceMs?: number }): Promise<void>;
}

export function createServer(options: ServerOptions): Server;
