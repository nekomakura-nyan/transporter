# transporter 設計書

- ステータス: ドラフト v0.1
- 対象: Node.js / Bun 向け Web サーバー構築ライブラリ
- 実装言語: Rust（コア） + TypeScript（公開APIの一部） + N-API
- リポジトリ: `E:\transporter`
- 配布名: `web-transporter`（npm）
- ツールチェーン: Rust 1.98（開発） / MSRV 1.85 / edition 2024
- 実行環境: Node.js 22 以上 / Bun 1.4 以上

---

## 1. ゴールと非ゴール

### 1.1 ゴール

1. Rust が HTTP/1.1 の受信・解析・応答書き込みを担当し、JS/Bun 側には
   「ルーター登録」「ミドルウェア」「ハンドラ」だけを見せる。
2. Node.js 22+ と Bun 1.4+ の**同一 API・同一バイナリ配布**（N-API アドオン）。
3. 1リクエストあたりの FFI 往復を最小化し、JS 側の非同期ハンドラを自然に扱う。
4. 外部クレートは MIT（または MIT を選択できるデュアルライセンス）のみ。
5. 外部クレートへの依存を**継ぎ目（trait）の裏に隔離**し、後から自前実装へ
   差し替えられる構造にする。コアは外部クレートに依存しない。

### 1.2 非ゴール（v0.1 では作らない）

- TLS / HTTP/2 / HTTP/3
- WebSocket
- ストリーミングリクエスト/レスポンス（v0.1 はボディを全バッファ）
- 静的ファイル配信（v0.2 以降）
- Node の `http` モジュール互換レイヤ
- クラスタリング / worker_threads 連携
- Unix ドメインソケット（設計上は差し込めるようにする）

---

## 2. 設計原則

### 2.1 依存の向き（依存性逆転）

```
        +-------------------+
        |  transporter-abi  |   std のみ。trait と値型だけ。
        +---------+---------+
                  ^
                  |  (core は abi 以外に依存しない)
        +---------+---------+
        | transporter-core  |   ルーター / パイプライン / ライフサイクル
        +---------+---------+
                  ^
     +------------+-------------+----------------+-------------+
     |            |             |                |             |
 http-hyper   rt-tokio     cpu-rayon        cache-moka    chan-flume
 telemetry-tracing     codec-serde-json    (各アダプタは1クレート)
                  ^
        +---------+---------+
        |  バインディング    |   napi-rs はここだけ
        +-------------------+
```

- **コアは `std` + `transporter-abi` のみ**。tokio / hyper / serde / moka /
  flume / rayon / tracing / napi を一切知らない。
- アダプタクレートは「型変換とライフサイクル管理」だけを行う薄い層
  （各 300〜600 行を目安）。
- 公開 API に外部クレートの型を出さない。`hyper::Request` などは
  アダプタ境界で自前の値型に変換する。

### 2.2 MIT のみ・依存予算

- 直接依存は MIT で提供されているものに限る。
  MIT と Apache-2.0 のデュアルライセンスは「MIT を選択できる」ため許可。
- Apache-2.0 単独、ISC 単独、GPL 系は不許可。
- `cargo-deny` で `licenses` / `bans` / `sources` を CI で検査。
- `Cargo.lock` をコミットし、依存の増減をレビュー対象にする。
- 依存クレート数の予算を設定し、超過したら CI を落とす
  （初期値: デフォルト機能ビルドで 80 crate 以下）。
- 使わない依存を検出するため `cargo-machete` を CI に追加。

### 2.3 置き換え可能な継ぎ目

| 継ぎ目 | 現在のアダプタ | 将来の自前実装 | 影響範囲 |
|---|---|---|---|
| `HttpEngine` | hyper | 自作 HTTP/1.1 パーサ | アダプタ1個 |
| `Runtime` | tokio | 自作スレッドプール / io_uring | アダプタ1個 |
| `CpuExecutor` | rayon | 自作 work-stealing | アダプタ1個 |
| `RouteCache` | moka | 自作 sharded LRU+TTL | アダプタ1個 |
| `CompletionQueue` | flume + crossbeam | 自作リングバッファ | アダプタ1個 |
| `JsonCodec` | serde_json | 自作 / simd-json | アダプタ1個 |
| `EventSink` | tracing | 自作ロガー | アダプタ1個 |
| JS バインディング | napi-rs | 生 N-API FFI | ルートクレートのみ |

「継ぎ目は 8 個まで」を上限とする。これ以上分割すると間接呼び出しの
コストと認知負荷が上回るため、ルーターやミドルウェアは自前実装を基本とし
trait 化しない。

### 2.4 ゼロコスト寄りの適応

- ホットパス（ルーター照合・パイプライン）はジェネリクスで静的ディスパッチ。
- 動的ディスパッチ（`dyn`）はサーバー組み立て時と FFI 境界のみ。
- アダプタ未使用時は `Null*` 実装でビルドでき、コアのテストは
  外部クレートなしで実行できる。

### 2.5 feature flags

```toml
# ルート（バインディング）クレート
[features]
default = [
  "http-hyper", "rt-tokio", "cpu-rayon", "cache-moka",
  "chan-flume", "telemetry-tracing", "codec-json",
]
http-hyper        = ["dep:adapter-http-hyper"]
rt-tokio          = ["dep:adapter-rt-tokio"]
cpu-rayon         = ["dep:adapter-cpu-rayon"]
cache-moka        = ["dep:adapter-cache-moka"]
chan-flume        = ["dep:adapter-chan-flume"]
telemetry-tracing = ["dep:adapter-telemetry-tracing"]
codec-json        = ["dep:adapter-codec-json"]
```

`--no-default-features` では `NullHttp`（即 501）などのスタブでリンクが通り、
コアの単体テストと差し替え検証ができる状態を維持する。

---

## 3. 全体アーキテクチャ

### 3.1 レイヤ

```
[ accept / IO ]            adapter-http-hyper
      |
      v
[ リクエスト正規化 ]        core::Request（ヘッダは小文字化・重複保持）
      |
      v
[ ルーティング ]            core::router（radix tree + Moka キャッシュ）
      |
      v
[ ディスパッチ ]            JS へ 1 回だけ ThreadsafeFunction 呼び出し
      |
      v
[ JS: middleware onion ]    JS 側で next() を合成
      |
      v
[ 応答確定 ]                native.respond(id, status, headers, body)
      |
      v
[ 応答書き込み ]            flume 経由で Tokio タスクを起床 → hyper
```

### 3.2 スレッドモデル

| スレッド | 数 | ブロック可否 | 役割 |
|---|---|---|---|
| JS メイン | 1 | **禁止** | N-API 呼び出し、TSfn コールバック、ミドルウェア実行 |
| ランタイム制御 | 1 | 可 | `Runtime::block_on(serve())` で常駐。終了時に join |
| Tokio ワーカー | CPU コア数（既定） | 不可 | accept、読み書き、タイマー、ルーティング |
| Rayon プール | `max(1, cores/2)`（既定） | 可 | 大きい JSON、ルート表構築などの CPU 作業 |
| テレメトリ排出 | Tokio 上の周期タスク | 不可 | crossbeam キューを drain して sink へ |

JS メインスレッドから Tokio の処理を直接待たない。`listen()` / `close()` は
Promise を返し、完了は TSfn 経由で JS 側の deferred を解決する。

### 3.3 リクエストの流れ

```
JS main            TSfn queue         Tokio worker              socket
   |                   |                    |                      |
   |                   |<--- accept/read ---|<---------------------|
   |                   |  route match       |                      |
   |                   |  (Moka pattern)    |                      |
   |<-- dispatch -------|                    |                      |
   |  middleware onion  |                    |                      |
   |  handler           |                    |                      |
   |-- respond(id,res)-> flume(bounded) ---->|-- write response --->|
   |                   |                    |  span end / metrics  |
```

- リクエストごとの FFI 呼び出しは **dispatch 1 回 + respond 1 回**。
  `ctx.status()` などの呼び出しは JS 側のオブジェクトに溜め、最後に 1 回で返す。
- ハンドラ ID は JS 側の配列インデックス。ルートごとに TSfn を作らない
  （TSfn は 1 個を共有）。
- リクエスト ID は `u64` の単調増加。Rust 側で `HashMap<u64, Pending>` を
  shard 分割して保持し、`respond` で oneshot を完了させる。

---

## 4. クレート構成

```
E:\transporter\
├─ Cargo.toml                     # [workspace] + ルートのバインディングcrate
├─ rust-toolchain.toml            # channel = "1.98.0"
├─ package.json                   # npm "web-transporter" / napi 設定
├─ src/                           # バインディング（cdylib, napi はここだけ）
│   ├─ lib.rs
│   ├─ router.rs                  # JS Router -> core::RouteTable
│   ├─ server.rs                  # listen/close, 設定変換
│   ├─ context.rs                 # #[napi] Context
│   └─ respond.rs                 # respond() の受信と flume 送信
├─ crates/
│   ├─ transporter-abi/           # trait + 値型（std only）
│   ├─ transporter-core/          # router / pipeline / lifecycle
│   ├─ adapter-http-hyper/
│   ├─ adapter-rt-tokio/
│   ├─ adapter-cpu-rayon/
│   ├─ adapter-cache-moka/
│   ├─ adapter-chan-flume/
│   ├─ adapter-telemetry-tracing/
│   └─ adapter-codec-json/
├─ index.js / index.d.ts          # napi build 生成物
├─ npm/<platform>/                 # プリビルド配布用
├─ examples/
├─ tests/                          # Node/Bun 共通スペック
├─ benches/
├─ deny.toml
└─ .github/workflows/
```

### 4.1 依存ルール（CI で強制）

| クレート | 依存してよいもの |
|---|---|
| `transporter-abi` | なし（`std` のみ） |
| `transporter-core` | `transporter-abi` のみ |
| `adapter-*` | `transporter-abi` + 担当ライブラリ |
| ルート（バインディング） | 全コア/アダプタ + `napi`, `napi-derive` |

CI で `cargo tree -p transporter-core --edges normal` の出力に
許可リスト以外が現れたら失敗させる。

### 4.2 名前

- npm パッケージ: `web-transporter`
  （2026-12-02 時点でレジストリ未登録を確認済み。`transporter` は既存のため使用しない）
- プラットフォームパッケージ: `web-transporter-<triple>`
  （unscoped。組織スコープを作らずに `optionalDependencies` で配布する）
- Rust クレート: `transporter-node`（cdylib）/ `transporter-core` /
  `transporter-abi` / `adapter-*`
- crates.io: `web-transporter`（M1 で予約公開。将来の facade 用）/
  内部クレートは `publish = false`
- 生成バイナリ: `web-transporter.<triple>.node`
- `package.json` の `engines`: `node >= 22`、Bun は README で `>= 1.4` を明記

### 4.3 facade クレート（計画のみ・v0.1 では実装しない）

Rust 利用者向けに `crates/transporter` という facade クレートを将来追加する。
v0.1 では**計画だけを置き、実装しない**。追加する場合の条件:

- napi に依存しない（`transporter-core` + 選択したアダプタのみ）
- feature flags はバインディングと同一の名前・意味にする
- ロジックを持たず、型と関数の再エクスポートに徹する
- バージョンは npm パッケージと揃える（同一リポジトリで同時リリース）
- JS 側の `Context` に相当する使いやすいラッパーは facade 側で別途設計する

---

## 5. コア抽象（transporter-abi）

以下は方針を示すシグネチャ。コンパイル可能な最終形は M0 で確定する。

```rust
pub struct RequestId(pub u64);
pub struct RouteId(pub u32);

pub enum Method { Get, Head, Post, Put, Patch, Delete, Options }

pub struct Request {
    pub id: RequestId,
    pub method: Method,
    pub path: String,          // デコード済み・正規化済み
    pub query: String,
    pub headers: Vec<(String, String)>, // 小文字名・出現順
    pub body: Vec<u8>,
    pub peer: Option<SocketAddr>,
    pub trace_id: [u8; 16],
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// HTTP 実装の継ぎ目。hyper アダプタが実装する。
pub trait HttpEngine {
    type Conn;
    fn accept<'a>(&'a self) -> BoxFuture<'a, std::io::Result<Self::Conn>>;
    fn read_request<'a>(&'a self, c: &'a mut Self::Conn) -> BoxFuture<'a, Result<Request, HttpError>>;
    fn write_response<'a>(&'a self, c: &'a mut Self::Conn, r: Response) -> BoxFuture<'a, std::io::Result<()>>;
}

/// 非同期タスクの生成。tokio アダプタが実装する。
pub trait Runtime: Send + Sync + 'static {
    fn spawn(&self, task: BoxFuture<'static, ()>);
    fn spawn_blocking(&self, f: Box<dyn FnOnce() + Send + 'static>);
}

/// CPU バウンド作業。rayon アダプタが実装する。
pub trait CpuExecutor: Send + Sync + 'static {
    fn submit(&self, job: Box<dyn FnOnce() + Send + 'static>);
}

/// パターンコンパイル結果のキャッシュ。moka アダプタが実装する。
pub trait RouteCache: Send + Sync + 'static {
    fn get(&self, pattern: &str) -> Option<Arc<CompiledPattern>>;
    fn put(&self, pattern: String, value: Arc<CompiledPattern>);
    fn clear(&self);
}

/// JS からの応答受け取り。flume アダプタが実装する。
pub trait CompletionQueue: Send + Sync + 'static {
    type Receiver;
    fn sender(&self) -> CompletionSender;
    fn receiver(&self) -> Self::Receiver;
}

/// 構造化イベント。tracing アダプタが実装する。
pub trait EventSink: Send + Sync + 'static {
    fn span_start(&self, meta: &SpanMeta) -> SpanGuard;
    fn event(&self, event: ServerEvent);
}

/// 時刻。テストで差し替え可能にする。
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
    fn monotonic_ms(&self) -> u64;
}

/// JSON 変換。serde_json アダプタが実装する。
pub trait JsonCodec: Send + Sync + 'static {
    fn from_slice<'a, T: DeserializeOwnedLike>(&self, b: &'a [u8]) -> Result<T, CodecError>;
    fn to_vec<T: SerializeLike>(&self, v: &T) -> Result<Vec<u8>, CodecError>;
}
```

補足:

- `BoxFuture` は `std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>` の
  エイリアス。`futures` クレートへの依存を避ける。
- `SerializeLike` / `DeserializeOwnedLike` は abi 側の最小 trait。
  serde の型をコアに漏らさないための境界で、`adapter-codec-json` が
  serde 型へのブリッジを実装する。
- `HttpEngine::Conn` はアダプタ固有。コアは `Conn` を不透明に扱う。

---

## 6. ルーター

### 6.1 データ構造

- メソッドごとに radix tree（圧縮トライ）を持つ。
- ノードは静的セグメント、`:param`、`*wildcard`（末尾のみ）を区別。
- 優先順位: 静的 > パラメータ > ワイルドカード。同順位の重複登録は
  `createServer` 時にエラー（起動失敗）とする。
- パスは登録時・照合時に正規化する（`//` の縮約、`.`/`..` の解決、
  末尾スラッシュは設定 `trailingSlash: "strict" | "ignore"`、既定 strict）。
- パラメータは `%XX` デコード後に UTF-8 検証。不正なら 400。

### 6.2 キャッシュ（Moka）

- キー: パターン文字列（例 `/users/:id`）。
- 値: `Arc<CompiledPattern>`（セグメント列、パラメータ名、優先度）。
- TTL を持たせず容量上限のみ（既定 4096）。ルート登録・削除時に
  `clear()` するため実質的な無効化は明示的。
- 具体的なパス→照合結果はキャッシュしない（カーディナリティ爆発を避ける）。
- Moka が使えないビルドでは `NullRouteCache`（毎回コンパイル）で動く。

### 6.3 404 / 405

- パスが一致しメソッドが無い場合は 405 + `Allow` ヘッダ。
- パス不一致は 404。
- `HEAD` は `GET` ルートへフォールバックし、ボディを破棄。
- `OPTIONS` は明示ルートが無ければ自動応答（`Allow` を返す）。

### 6.4 ルート表の渡し方

v0.1 は「起動前に JS で登録 → ネイティブへスナップショットを渡す」方式。

```ts
type NativeRoute = {
  method: number;        // 1..=7
  pattern: string;       // "/users/:id"
  handlerId: number;     // JS 側のハンドラ配列の添字
};
```

- 登録は `listen()` 前に確定。`listen()` 後の追加は v0.2（ホットスワップ）。
- ルート表のコンパイルは Rayon に投げ、結果を Moka に格納する。

---

## 7. ミドルウェアと JS 実行モデル

### 7.1 JS 側オニオン

ミドルウェアは JS 側で合成する（Rust から JS 関数を何度も呼ぶより速く、
`next()` の意味論も自然になる）。

```ts
export type Handler = (ctx: Context) => void | Promise<void>;
export type Middleware = (ctx: Context, next: () => Promise<void>) => void | Promise<void>;

export class Router {
  use(mw: Middleware): this;
  get(path: string, ...h: Handler[]): this;
  post(path: string, ...h: Handler[]): this;
  // put / patch / delete / head / options も同様
}
```

実行順:

```
before middleware (登録順)
  -> route handler(s) (登録順、next() を呼ばなければ以降をスキップ)
  -> after middleware (逆順、next() の後続処理として自然に書ける)
```

Rust 側の組み込み処理（リクエスト ID 付与、ボディ上限、タイムアウト、
tracing span、アクセスログ）は設定で有効化し、JS ミドルウェアより前に動く。

### 7.2 ハンドラ呼び出し

1. Tokio タスクが `Request` を生成し、`dispatch(handlerId, snapshot)` を
   TSfn（NonBlocking）で呼ぶ。
2. JS ラッパーが `Context` を生成し、ミドルウェア/ハンドラを `await`。
3. ラッパーが最終的な `{ status, headers, body }` を組み立て、
   `native.respond(requestId, status, headersFlat, body)` を 1 回呼ぶ。
4. `respond` は flume の bounded チャネルへ `try_send` し、Tokio タスクの
   oneshot を完了させる（Tokio 側で受信して wake）。

`Context` の全メソッド（`status`, `setHeader`, `json` など）は JS 側の
プレーンオブジェクトを更新するだけで、FFI を呼ばない。

### 7.3 エラーとタイムアウト

- ハンドラが throw → `HttpError` ならその status、それ以外は 500。
  スタックトレースはログへ、レスポンスには汎用メッセージ。
- ハンドラのタイムアウト（既定 60 秒、`0` で無効）→ 504 を返し、
  リクエストを aborted 扱い。遅れて届いた `respond` は破棄。
- クライアント切断 → 待機中の oneshot を drop。JS の結果は破棄。
- JS 側の未捕捉 Promise 拒否はプロセスを落とさず 500 に変換
  （`unhandledRejection` フックは導入しない。ハンドラ内で catch する）。

### 7.4 バックプレッシャ

- 同時処理数は `maxInFlight`（既定 4096）。
- 超過時は 503 + `Retry-After: 1`。
- `respond` のチャネルが満杯なら、その応答は破棄しログに記録
  （タイムアウトが先に成立しているはず）。
- 接続あたりの in-flight は 1（HTTP/1.1 のパイプラインは v0.1 非対応）。

---

## 8. 公開 API（TypeScript）

```ts
export interface ServerOptions {
  port: number;
  host?: string;                  // 既定 "127.0.0.1"
  router: Router;
  maxBodyBytes?: number;          // 既定 1 MiB
  maxHeaderBytes?: number;        // 既定 16 KiB
  handlerTimeoutMs?: number;      // 既定 60_000
  maxInFlight?: number;           // 既定 4096
  keepAliveMs?: number;           // 既定 60_000
  trailingSlash?: "strict" | "ignore";
  logging?: {
    level?: "trace" | "debug" | "info" | "warn" | "error" | "off";
    format?: "text" | "json";
    sink?: (record: LogRecord) => void; // 省略時は stderr
  };
  onError?: (err: Error, ctx: Context) => void;
}

export function createServer(opts: ServerOptions): Server;

export interface Server {
  readonly port: number;          // OS 採番時は実ポート
  readonly host: string;
  listen(): Promise<void>;
  close(opts?: { force?: boolean; graceMs?: number }): Promise<void>;
  readonly stats: ServerStats;    // 接続数・処理数・拒否数（スナップショット）
}

export interface ServerStats {
  connections: number;
  requests: number;
  inflight: number;
  rejected: number;
  timeouts: number;
  uptimeMs: number;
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

  text(body: string): void;
  json(body: unknown): void;
  send(body: Uint8Array): void;
  redirect(location: string, code?: 301 | 302 | 303 | 307 | 308): void;

  body(): Uint8Array;             // v0.1 は全バッファ済み
  jsonBody<T = unknown>(): T;
  readonly state: Map<string, unknown>; // ミドルウェア間の受け渡し
}
```

意味論:

| 状況 | 結果 |
|---|---|
| ハンドラが何も設定しない | 204 No Content |
| `status` のみ設定 | 空ボディでその status |
| `json()` / `text()` / `send()` を複数回呼ぶ | 最後の呼び出しが勝つ（警告ログ） |
| ヘッダ名の重複 | `setHeader` は置換。複数値は `appendHeader`（v0.2） |
| 不明なメソッド | ルート登録時に TypeError |
| パターン重複 | `listen()` 時に `RouteConflictError` |

---

## 9. ボディと Serde

- v0.1 はリクエストボディを全バッファ（上限 `maxBodyBytes`、既定 1 MiB）。
- 超過は 413 を即返し、読み取りを中断して接続を閉じる。
- `Content-Encoding` 付きボディは 415（v0.1）。gzip 対応は v0.2。
- JSON のパース/シリアライズは `adapter-codec-json` に隔離。
  - 8 KiB 未満: 呼び出し元スレッドで処理。
  - 8 KiB 以上: `CpuExecutor`（Rayon）へ submit し、完了を flume で受ける。
- `serde` の derive はアダプタとバインディング設定型のみ。コアの
  ホットパスに serde 型を持ち込まない。

---

## 10. キャッシュ（Moka）

v0.1 の用途は「パターンコンパイル結果」に限定する。

- `RouteCache` trait の Moka 実装。`sync` feature のみ使用（async 不要）。
- 容量 4096、TTL なし、ルート変更時に全消去。
- 将来のレスポンスキャッシュ（v0.2）は `middleware` として別クレートにし、
  コアには入れない。
- 置き換え時は `RouteCache` を実装するだけで済むよう、Moka の
  `Cache` 型を外へ出さない。

---

## 11. 可観測性

### 11.1 Tracing

- リクエスト span: `method`, `path`（テンプレート）, `route_id`, `trace_id`,
  `status`, `duration_ms`, `body_bytes`。
- サーバー span: `listen`, `shutdown`。
- 既定は `stderr` に text 形式。`format: "json"` で JSON 行。
- `logging.sink` が指定された場合のみ、TSfn で JS へ転送する
  （転送は非同期・非ブロッキング、リングバッファで落とす）。
- レベルは起動時に固定（動的変更は v0.2）。

### 11.2 メトリクス

- `crossbeam-utils::CachePadded<AtomicU64>` でカウンタを保持
  （false sharing 回避）。`stats` 取得時にスナップショット。
- 高頻度イベントは `crossbeam-queue::SegQueue<ServerEvent>` に積み、
  Tokio の周期タスク（1 秒）が drain して sink へ渡す。
- リングが一定数を超えたら古いイベントを捨てる（ログで通知）。

### 11.3 依存の棲み分け

- `tracing` はアダプタ内のみ。コアは `EventSink` に `ServerEvent`
  （自前の enum）を渡すだけ。
- `crossbeam` は「ロックフリーのイベント/カウンタ」用途に限定。
- `flume` は「JS→Tokio の応答チャネル」用途に限定。
  ※ flume 自体が crossbeam を内部利用するため、同じ用途で二重に使わない。

---

## 12. ライフサイクル

### 12.1 起動

1. `createServer` は設定を検証し、ネイティブ側でルート表を構築。
2. `listen()`:
   - 制御スレッドで Tokio Runtime を起動。
   - TCP バインド（`SO_REUSEADDR`、Windows は `SO_EXCLUSIVEADDRUSE` を考慮）。
   - accept ループ開始。実際のポートを JS に返す。
3. 失敗（ポート使用中など）は Promise を reject。エラーコード付き。

### 12.2 停止

1. `close()` で accept を停止。
2. 既存接続の in-flight を最大 `graceMs`（既定 5000）待つ。
3. 残タスクを abort。接続を FIN → 必要なら RST。
4. Runtime を shutdown、制御スレッドを join、TSfn を解放。
5. Promise を解決。以後の `listen()` は `ERR_SERVER_CLOSED`。

`force: true` は待たずに即時停止。Node プロセスが確実に終了することを
テストで検証する（ハンドルリーク検査）。

---

## 13. 制限・エラー・セキュリティ

### 13.1 既定リミット

| 項目 | 既定値 | 超過時 |
|---|---|---|
| リクエストライン | 8 KiB | 414 / 400 |
| ヘッダ数 | 100 | 431 |
| ヘッダ合計 | 16 KiB | 431 |
| ボディ | 1 MiB | 413 |
| 接続数 | 10,000 | accept 一時停止 |
| ハンドラ時間 | 60 秒 | 504 |
| ヘッダ読取 | 10 秒 | 408 |
| keep-alive アイドル | 60 秒 | 閉じる |

### 13.2 パース防御

- `Content-Length` と `Transfer-Encoding` の同時指定は 400（smuggling 対策）。
- `Transfer-Encoding` は `chunked` のみ許可、それ以外は 501。
- obs-fold（行折り返し）は 400。
- ヘッダ名はトークン検証、値から CR/LF/NUL を拒否。
- パスは正規化後に `..` が残らないことを保証。
- メソッドは既知の 7 種のみ（それ以外は 501）。

### 13.3 panic / 例外

- アダプタ境界と FFI コールバックは `catch_unwind` で包み、500 に変換。
- panic メッセージは tracing に記録。プロセスは落とさない。
- JS 例外は `napi::Error` として捕捉し、レスポンスに変換。

---

## 14. ビルドと配布

### 14.1 ローカル（Windows）

```powershell
# 初回
cargo build                      # コア/アダプタのビルド確認
npm install -D @napi-rs/cli
npx napi build --platform --release
node -e "const t = require('./'); console.log(t.version)"
bun -e "import t from './'; console.log(t.version)"
```

- 生成物: `web-transporter.win32-x64-msvc.node` + `index.js` + `index.d.ts`。
- 4040 番でサンプルを起動（ファイアウォール規則は追加しない）。

### 14.2 配布ターゲット

v0.1 は **Windows x64 と Linux x64 のみ**をビルド・配布する
（macOS は GitHub Actions の macOS ARM ランナー確保が不安定なため対象外）。

| triple | npm パッケージ | v0.1 |
|---|---|---|
| x86_64-pc-windows-msvc | `web-transporter-win32-x64-msvc` | 対象 |
| x86_64-unknown-linux-gnu | `web-transporter-linux-x64-gnu` | 対象 |
| aarch64-unknown-linux-gnu | `web-transporter-linux-arm64-gnu` | 将来 |
| x86_64-apple-darwin | `web-transporter-darwin-x64` | 将来 |
| aarch64-apple-darwin | `web-transporter-darwin-arm64` | 将来 |

- ルート `package.json` の `optionalDependencies` でプラットフォーム
  パッケージを参照。`index.js` は triple を判定して `require`。
- `napi artifacts` で CI の成果物を集約し、`npm publish` を実行。
- macOS / Linux arm64 は「ビルドさえ通れば追加できる」状態にしておき、
  v0.2 以降でランナーが安定したタイミングで有効化する。

### 14.3 CI（GitHub Actions）

1. `fmt` / `clippy -D warnings` / `cargo test`
2. `cargo deny check` / `cargo machete` / 依存数チェック
3. Node 22・24 と Bun 1.4 で結合テスト
4. M2 から: **Windows x64 (MSVC) + Linux x64 (GNU)** のビルドとテスト
5. macOS と Linux arm64 は v0.1 の CI に含めない
6. タグ push で OIDC（Trusted Publishing）により npm 公開

- ビルド job は Windows / Linux の 2 本。公開 job は `ubuntu-latest` で
  成果物を集めて `npm publish` する（`id-token: write` 必須）。
- GitHub ホストランナーのみ対応（セルフホストは Trusted Publishing 非対応）。

### 14.4 ツールチェーン方針

- `rust-toolchain.toml` で開発ツールチェーンを `1.98` に固定
  （`rustfmt` / `clippy` を含む）。
- core/abi は `edition = "2024"`、`rust-version = "1.85"`。
  edition 2024 の最低要件が 1.85 のため、MSRV と一致する。
- N-API バインディング（`transporter-node`）は napi-rs 3.x が 1.88 を
  要求するため `rust-version = "1.88"`。公開クレートではない。
- CI は 2 系統:
  - `stable`（1.98 系）: テスト・clippy・ビルド・ベンチ
  - `1.85.0`: `cargo check -p transporter-abi -p transporter-core --all-targets`
    のみ（core/abi の MSRV 担保）
- Node は 22 と 24 のマトリクス、Bun は 1.4 系で結合テスト。
- `npm` の `engines.node` は `>=22`。Bun は `package.json` の
  `engines` に書かず README で明記する（npm が警告を出すため）。

### 14.5 名前の確保（M1）

npm と crates.io の両方で、実装前に行う「場所取り公開」を明文化する。

**npm**

1. `web-transporter@0.0.0` を `--tag reserved` で公開する
   （`latest` を 0.0.0 に向けない。README に「予約版」と明記）。
2. 公開後、パッケージ Settings → Publishing access で
   「Require two-factor authentication and disallow tokens」を有効化。
3. Trusted Publishing の設定は M5 まで行わない（設定から 2 日以内に
   最初の publish を完了する必要があるため、リリース直前に設定する）。

**crates.io**

- `web-transporter` は未登録を確認済み（`transporter` は既存）。
- M1 で `web-transporter@0.0.0` をメタデータのみのクレートとして公開し、
  名前を確保する。中身は README と `#![doc]` のみで、API は提供しない。
- 内部クレート（`web-transporter-core` など）は当面 `publish = false`。
  facade を実装する時点で、必要なものだけ公開に切り替える。
- crates.io は公開済みバージョンを削除できない（yank のみ）。0.0.0 は
  「予約である」ことを README に明記し、実利用を推奨しない。
- 補足: `GET /api/v1/me` は API トークンを受け付けず、403
  （`this action can only be performed on the crates.io website`）を返す。
  トークンの疎通確認にこのエンドポイントを使わない。

### 14.6 公開フロー（Trusted Publishing）

前提:

- npm CLI 11.5.1 以上、Node 22.14 以上（手元は npm 11.17 / Node 24.19）。
- GitHub の**公開リポジトリ**（provenance 生成の条件）。
- npm パッケージの `repository.url` が GitHub の URL と完全一致していること。

手順:

1. リリース用 workflow（`.github/workflows/publish.yml`）を作成。
   - `permissions: { id-token: write, contents: read }`
   - `actions/setup-node`（`registry-url` 指定、キャッシュ無効）
   - Windows / Linux のビルド成果物を集めて `npm publish`
2. Trusted Publisher を登録する。方法は 2 つ。
   - **CLI（推奨・再現可能）**:
     ```powershell
     npm trust github web-transporter --file publish.yml `
       --repo <owner>/<repo> --allow-publish
     npm trust list web-transporter   # 登録確認
     ```
     2FA のワンタイムコードを求められる。
   - **ブラウザ**: npmjs.com → パッケージ Settings → Trusted Publisher →
     GitHub Actions を選択し、次を登録する。
     - Organization or user: GitHub アカウント/組織
     - Repository: リポジトリ名
     - Workflow filename: `publish.yml`（ファイル名のみ・大文字小文字一致）
     - Allowed actions: 直接 publish を許可（`npm publish`）
3. **2 日以内**にタグを push して最初の OIDC publish を成功させる。
   成功しないと設定は失効し、作り直しになる。
4. 成功後、署名済み provenance が自動付与される（公開リポジトリのみ）。
5. 以降はトークンを持たずに公開する。必要なら dist-tag 権限だけ別途許可。

補足:

- 設定は `npm trust github`（npm 11.17 で利用可能）でも、npmjs.com の
  ブラウザ操作でも行える。2FA のワンタイムコード入力だけハンドオフする。
- 初回（M1）の 0.0.0 公開はトークン/手動で行い、M5 の 0.1.0 から OIDC に移行する。

---

## 15. テストとベンチマーク

### 15.1 テスト

- **単体（Rust）**: ルーターの優先順位、404/405、パラメータデコード、
  正規化、ヘッダ・リミット、シャットダウン状態遷移。
- **適合性（contract test）**: `HttpEngine` の共通テストスイートを
  hyper アダプタに適用。将来の自作実装にも同じスイートを適用する。
- **結合（Node/Bun 共通）**: `tests/*.test.ts` を `node --test` と
  `bun test` の両方で実行。ルーティング、ミドルウェア順序、JSON、
  タイムアウト、413/503/504、グレースフル停止、プロセス終了。
- **負荷**: autocannon（MIT）で hello world と JSON エコー。
  keep-alive、同時 100 接続、30 分ソーク（fd/メモリの増加なし）。
- **ファズ（v0.2）**: パス・ヘッダパーサに cargo-fuzz。

### 15.2 性能目標（初期ベースライン）

- hello world: 20,000 req/s 以上（1 接続、keep-alive、loopback）
- JSON エコー: 10,000 req/s 以上
- p99 レイテンシ: 5 ms 未満（loopback、負荷 50%）
- 数値は M4 で実測し、回帰閾値（±15%）を CI のベンチで監視。

---

## 16. 依存カタログ（MIT 確認）

| クレート | ライセンス | 用途 | 隔離先 |
|---|---|---|---|
| tokio | MIT | 非同期ランタイム | adapter-rt-tokio |
| hyper | MIT | HTTP/1.1 | adapter-http-hyper |
| http | MIT | ヘッダ型（hyper の内部） | adapter-http-hyper |
| bytes | MIT | バッファ（hyper の内部） | adapter-http-hyper |
| rayon | MIT / Apache-2.0 | CPU プール | adapter-cpu-rayon |
| crossbeam-utils / crossbeam-queue | MIT / Apache-2.0 | カウンタ / イベントキュー | adapter-telemetry-tracing |
| flume | Apache-2.0 / MIT | 応答チャネル | adapter-chan-flume |
| serde / serde_json | MIT / Apache-2.0 | JSON | adapter-codec-json |
| moka | Apache-2.0 / MIT | パターンキャッシュ | adapter-cache-moka |
| tracing / tracing-subscriber | MIT | ログ | adapter-telemetry-tracing |
| napi / napi-derive / napi-build | MIT | バインディング | ルートのみ |

- すべて MIT を選択可能。Apache-2.0 単独のものは採用しない。
- TLS を入れないため `ring` / `rustls`（ISC/Apache）は依存に入らない。
- `deny.toml` の許可リストは `MIT` のみとし、必要になった場合のみ
  個別に理由付きで追加する。

---

## 17. 置き換えプレイブック

各継ぎ目は「trait を実装 → feature flag を差し替え → 適合性テスト」で交換する。

### 17.1 HTTP（hyper → 自作）

1. `transporter-abi::HttpEngine` を実装する `adapter-http-native` を作る。
2. `http-native` feature を追加し、`default` から `http-hyper` を外す。
3. ヘッダ/ボディのリミットとパース防御は abi の共通テストで検証。
4. 既存の `Request`/`Response` 変換はそのまま使える。

### 17.2 ランタイム（tokio → 自作）

- `Runtime` は `spawn` と `spawn_blocking` のみ。タイマーが必要な場合は
  `Runtime` に `sleep` を追加してから差し替える（v0.1 では tokio の
  `time` をアダプタ内に閉じ込める）。

### 17.3 キャッシュ（moka → 自作）

- `RouteCache` は 4 メソッドだけ。sharded LRU + TTL を 200 行程度で
  実装できる。Moka の型は公開していないため利用側の変更は不要。

### 17.4 チャネル（flume/crossbeam → 自作リング）

- `CompletionQueue` の送受信を自前の SPSC/MPSC リングに置換。
- `try_send` の満杯時挙動（破棄 + ログ）を契約として維持する。

### 17.5 JSON（serde_json → 自作 / simd-json）

- `JsonCodec` の 2 メソッドのみ。エラー型 `CodecError` を維持する。
- ストリーミング化する場合は `JsonCodec` を分割する（v0.3）。

### 17.6 バインディング（napi-rs → 生 N-API）

- ルートクレートの `#[napi]` を `napi-sys` の FFI に置換。公開 JS API は
  変えない。TSfn と Promise の挙動を Bun で再検証する。

---

## 18. マイルストーン

| # | 内容 | 完了条件 |
|---|---|---|
| M0 | ワークスペース、abi trait、Null アダプタ、napi の hello | Node 22 と Bun 1.4 の両方で `require` でき、`version` が返る |
| M1 | ルーター + 単体テスト + 適合性テスト雛形 + 名前の予約公開 | 優先順位・404/405・パラメータのテストが通る。`web-transporter@0.0.0` が npm と crates.io に存在する |
| M2 | hyper + tokio サーバー、flume 応答、停止処理、Win/Linux CI | 4040 で hello world が返り、`close()` 後にプロセスが終了し、Win/Linux の CI が緑 |
| M3 | JS API、ミドルウェア、パラメータ、JSON、エラー変換 | TS の例が Node/Bun で動き、`.d.ts` が生成される |
| M4 | tracing、Rayon、Moka、バックプレッシャ、タイムアウト | 負荷試験で基準を満たし、統計が取れる |
| M5 | 2 triple プリビルド、OIDC 公開、ライセンス審査、README | Win/Linux のビルドが通り、0.1.0 が provenance 付きで公開され、`cargo deny` が緑 |

各マイルストーンで `cargo clippy -D warnings` と `cargo fmt --check` を必須とする。

---

## 19. 決定事項と残課題

### 19.1 決定済み

- facade クレートは**計画のみ**とし、v0.1 では実装しない（4.3）。
- 開発ツールチェーンは Rust 1.98、edition 2024。MSRV は core/abi が 1.85、
  N-API バインディングが napi-rs の要件で 1.88。
- Node.js の最低サポートは 22。Bun は 1.4 以上。
- npm パッケージ名は `web-transporter`（未登録を確認済み）。
- プラットフォームパッケージは unscoped の `web-transporter-<triple>`。
- ハンドラタイムアウトは既定 60 秒（`0` で無効、ルート単位は v0.2）。
- Rust ネイティブミドルウェア API は非公開。ビルトインの設定フラグのみ。
- CI は M2 から Windows x64 + Linux x64。macOS / Linux arm64 は v0.1 対象外。
- npm 公開は Trusted Publishing（OIDC）。M1 の 0.0.0 のみ手動公開。
- npm と crates.io の名前は M1 で予約公開する。

### 19.2 残課題

1. GitHub の公開リポジトリ（owner/repo 名）を確定し、M1 までに remote を作る。
2. npm アカウントの 2FA と、初回公開用の granular token を準備する。
3. crates.io のアカウントと API トークンを準備する。
4. Trusted Publisher 設定から 2 日以内に publish するリリース手順を、
   M5 の runbook として固定する。

## 20. リスク

| リスク | 影響 | 対応 |
|---|---|---|
| Bun の N-API/TSfn 挙動差異 | 設計変更 | M0 で往復スモークテストを最優先 |
| FFI 往復のオーバーヘッド | 性能目標未達 | dispatch/respond の 2 回に固定。ベンチで監視 |
| JS メインスレッドの詰まり | レイテンシ悪化 | TSfn は NonBlocking のみ。重い処理は Rayon |
| Moka の用途が薄い | 依存の無駄 | v0.2 のレスポンスキャッシュへ拡張。無理なら自作 LRU に置換 |
| Windows のソケット挙動差 | 接続再利用の不具合 | `SO_EXCLUSIVEADDRUSE` を含む結合テスト |
| 依存数の増加 | 監査コスト | 予算 + `cargo-deny` + `cargo-machete` を CI で強制 |
| Trusted Publisher 設定の 2 日失効 | リリース遅延 | 設定と初回 publish を同一 runbook で実施 |
| macOS / Linux arm64 非対応 | 一部環境で利用不可 | v0.1 の README に明記。v0.2 でランナー状況を見て追加 |
| 0.0.0 予約版の誤用 | 利用者の混乱 | README に「予約のみ・実利用不可」と明記し、`latest` を 0.0.0 にしない |
