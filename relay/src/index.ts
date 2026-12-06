import { DurableObject } from "cloudflare:workers";

export interface Env {
  RELAY_ROOM: DurableObjectNamespace<RelayRoom>;
  /**
   * Optional shared secret to restrict who can register desktop hosts on this
   * relay. Leave unset for an open/public relay, or set via:
   *   npx wrangler secret put RELAY_ACCESS_KEY
   */
  RELAY_ACCESS_KEY?: string;
}

const DEVICE_ID_RE = /^[A-Za-z0-9_-]{12,64}$/;
const MAX_CLIENTS_PER_ROOM = 4;
const MAX_FRAME_CHARS = 3_600_000;
const HTTP_PROXY_TIMEOUT_MS = 15_000;

type RelayToHostMsg =
  | { t: "open"; c: string }
  | { t: "close"; c: string }
  | { t: "txt"; c: string; d: string }
  | { t: "bin"; c: string; d: string }
  | {
      t: "http_req";
      id: string;
      method: string;
      path: string;
      cookie: string;
      auth?: string;
    };

type HostToRelayMsg =
  | { t: "txt"; c: string; d: string }
  | { t: "bin"; c: string; d: string }
  | { t: "close"; c: string; reason?: string }
  | {
      t: "http_resp";
      id: string;
      status: number;
      headers?: [string, string][];
      body?: string;
    }
  | { t: "ping" };

interface PendingHttp {
  resolve: (resp: Response) => void;
  timer: ReturnType<typeof setTimeout>;
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname;

    if (path === "/health" || path === "/") {
      return Response.json({ ok: true, service: "kumu-relay" });
    }

    // Desktop host uplink: GET /host/<deviceId>
    const hostMatch = path.match(/^\/host\/([A-Za-z0-9_-]+)$/);
    if (hostMatch) {
      const deviceId = hostMatch[1];
      if (!DEVICE_ID_RE.test(deviceId)) {
        return new Response("Invalid device id", { status: 400 });
      }
      if (env.RELAY_ACCESS_KEY && env.RELAY_ACCESS_KEY.length > 0) {
        const supplied = request.headers.get("X-Kumu-Relay-Key") ?? "";
        if (!timingSafeEqualStr(supplied, env.RELAY_ACCESS_KEY)) {
          return new Response("Forbidden: invalid relay access key", { status: 403 });
        }
      }
      const room = env.RELAY_ROOM.get(env.RELAY_ROOM.idFromName(deviceId));
      return room.fetch(request);
    }

    // Mobile client WebSocket or HTTP artifacts: /d/<deviceId>[/...]
    const clientMatch = path.match(/^\/d\/([A-Za-z0-9_-]+)(\/.*)?$/);
    if (clientMatch) {
      const deviceId = clientMatch[1];
      if (!DEVICE_ID_RE.test(deviceId)) {
        return new Response("Invalid device id", { status: 400 });
      }
      const room = env.RELAY_ROOM.get(env.RELAY_ROOM.idFromName(deviceId));
      return room.fetch(request);
    }

    return new Response("Not Found", { status: 404 });
  },
};

export class RelayRoom extends DurableObject<Env> {
  private pendingHttp = new Map<string, PendingHttp>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.ctx.storage.sql.exec(
      "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)"
    );
  }

  private getMeta(key: string): string | null {
    const rows = this.ctx.storage.sql
      .exec<{ value: string }>("SELECT value FROM meta WHERE key = ?", key)
      .toArray();
    return rows.length > 0 ? rows[0].value : null;
  }

  private setMeta(key: string, value: string): void {
    this.ctx.storage.sql.exec(
      "INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
      key,
      value
    );
  }

  private getHostSocket(): WebSocket | null {
    const sockets = this.ctx
      .getWebSockets("host")
      .filter((s) => s.readyState === WebSocket.OPEN);
    if (sockets.length === 0) return null;
    if (sockets.length === 1) return sockets[0];
    let best = sockets[0];
    let bestGen = (best.deserializeAttachment() as { gen?: number } | null)?.gen ?? 0;
    for (let i = 1; i < sockets.length; i++) {
      const gen = (sockets[i].deserializeAttachment() as { gen?: number } | null)?.gen ?? 0;
      if (gen >= bestGen) {
        best = sockets[i];
        bestGen = gen;
      }
    }
    return best;
  }

  private dropAllClientsAndPendingHttp(closeCode: number, reason: string): void {
    for (const client of this.getClientSockets()) {
      try {
        client.close(closeCode, reason);
      } catch {
        // ignore
      }
    }
    for (const [id, pending] of this.pendingHttp) {
      clearTimeout(pending.timer);
      pending.resolve(new Response(reason, { status: 503 }));
      this.pendingHttp.delete(id);
    }
  }

  private getClientSockets(): WebSocket[] {
    return this.ctx.getWebSockets("client");
  }

  private findClientSocket(clientId: string): WebSocket | null {
    const sockets = this.ctx.getWebSockets(`c:${clientId}`);
    return sockets.length > 0 ? sockets[0] : null;
  }

  private sendToHost(msg: RelayToHostMsg): boolean {
    const host = this.getHostSocket();
    if (!host) return false;
    try {
      host.send(JSON.stringify(msg));
      return true;
    } catch {
      return false;
    }
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname;
    const isUpgrade = request.headers.get("Upgrade")?.toLowerCase() === "websocket";

    if (path.startsWith("/host/")) {
      if (!isUpgrade) {
        return new Response("Expected WebSocket upgrade", { status: 426 });
      }
      return this.handleHostConnect(request);
    }

    // /d/<deviceId>[/<subpath>]
    const match = path.match(/^\/d\/([A-Za-z0-9_-]+)(\/.*)?$/);
    if (!match) {
      return new Response("Not Found", { status: 404 });
    }
    const subpath = match[2] ?? "/";

    if (isUpgrade && (subpath === "/" || subpath === "")) {
      return this.handleClientWebSocket(request);
    }

    if (subpath.startsWith("/artifacts/") || subpath === "/health") {
      const proxyPath = subpath.startsWith("/artifacts/")
        ? path + url.search
        : subpath + url.search;
      return this.handleHttpProxy(request, proxyPath);
    }

    return new Response("Not Found", { status: 404 });
  }

  private async handleHostConnect(request: Request): Promise<Response> {
    const hostSecret = request.headers.get("X-Kumu-Host-Secret")?.trim() ?? "";
    if (hostSecret.length < 16) {
      return new Response("Missing host secret", { status: 401 });
    }

    const secretHash = await sha256Hex(hostSecret);
    const storedHash = this.getMeta("host_secret_hash");
    if (storedHash && !timingSafeEqualStr(storedHash, secretHash)) {
      return new Response("Forbidden: device id owned by another host", { status: 403 });
    }
    if (!storedHash) {
      this.setMeta("host_secret_hash", secretHash);
    }

    const pubTokenHash = request.headers.get("X-Kumu-Public-Token-Hash")?.trim() ?? "";
    if (pubTokenHash.length === 64) {
      this.setMeta("public_token_hash", pubTokenHash.toLowerCase());
    }

    // Replace any stale host uplink cleanly and drop existing client sessions
    // so mobile clients reconnect and issue fresh `open` handshakes to the new host.
    const existingHosts = this.ctx.getWebSockets("host");
    let nextGen = 1;
    for (const oldHost of existingHosts) {
      const prevGen = (oldHost.deserializeAttachment() as { gen?: number } | null)?.gen ?? 0;
      if (prevGen >= nextGen) nextGen = prevGen + 1;
      try {
        oldHost.close(1000, "Replaced by new host connection");
      } catch {
        // ignore
      }
    }
    if (existingHosts.length > 0 || this.getClientSockets().length > 0 || this.pendingHttp.size > 0) {
      this.dropAllClientsAndPendingHttp(1012, "Desktop host reconnected");
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    this.ctx.acceptWebSocket(server, ["host"]);
    server.serializeAttachment({ role: "host", gen: nextGen });
    return new Response(null, { status: 101, webSocket: client });
  }

  private async handleClientWebSocket(request: Request): Promise<Response> {
    if (!this.getHostSocket()) {
      return new Response("Desktop Kumu is offline", { status: 503 });
    }

    const expectedHash = this.getMeta("public_token_hash");
    if (!expectedHash) {
      return new Response("Desktop pairing token not initialized", { status: 503 });
    }

    const authHeader = request.headers.get("Authorization") ?? "";
    const token = authHeader.startsWith("Bearer ") ? authHeader.slice(7).trim() : "";
    if (!token) {
      return new Response("Unauthorized", { status: 401 });
    }
    const tokenHash = await sha256Hex(token);
    if (!timingSafeEqualStr(tokenHash, expectedHash)) {
      return new Response("Unauthorized", { status: 401 });
    }

    if (this.getClientSockets().length >= MAX_CLIENTS_PER_ROOM) {
      return new Response("Too many active mobile clients", { status: 429 });
    }

    const clientId = crypto.randomUUID().slice(0, 12);
    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    this.ctx.acceptWebSocket(server, ["client", `c:${clientId}`]);
    server.serializeAttachment({ role: "client", clientId });

    if (!this.sendToHost({ t: "open", c: clientId })) {
      try {
        server.close(1011, "Desktop host disconnected");
      } catch {
        // ignore
      }
      return new Response("Desktop Kumu is offline", { status: 503 });
    }

    return new Response(null, { status: 101, webSocket: client });
  }

  private async handleHttpProxy(request: Request, targetPath: string): Promise<Response> {
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response("Method Not Allowed", { status: 405 });
    }
    if (!this.getHostSocket()) {
      return new Response("Desktop Kumu is offline", { status: 503 });
    }

    const reqId = crypto.randomUUID().slice(0, 12);
    const cookie = request.headers.get("Cookie") ?? "";
    const auth = request.headers.get("Authorization") ?? "";

    return new Promise<Response>((resolve) => {
      const timer = setTimeout(() => {
        this.pendingHttp.delete(reqId);
        resolve(new Response("Gateway Timeout", { status: 504 }));
      }, HTTP_PROXY_TIMEOUT_MS);

      this.pendingHttp.set(reqId, { resolve, timer });
      const sent = this.sendToHost({
        t: "http_req",
        id: reqId,
        method: request.method,
        path: targetPath,
        cookie,
        auth,
      });
      if (!sent) {
        clearTimeout(timer);
        this.pendingHttp.delete(reqId);
        resolve(new Response("Desktop Kumu is offline", { status: 503 }));
      }
    });
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const tags = this.ctx.getTags(ws);
    if (tags.includes("host")) {
      if (typeof message !== "string" || message.length > MAX_FRAME_CHARS) {
        return;
      }
      this.handleHostMessage(ws, message);
      return;
    }

    const attachment = ws.deserializeAttachment() as { clientId?: string } | null;
    const clientId = attachment?.clientId;
    if (!clientId) return;

    if (typeof message === "string") {
      if (message.length > MAX_FRAME_CHARS) return;
      this.sendToHost({ t: "txt", c: clientId, d: message });
    } else {
      const bytes = new Uint8Array(message);
      if (bytes.byteLength > 2_000_000) return;
      this.sendToHost({ t: "bin", c: clientId, d: uint8ToBase64(bytes) });
    }
  }

  private handleHostMessage(hostWs: WebSocket, raw: string): void {
    let msg: HostToRelayMsg;
    try {
      msg = JSON.parse(raw) as HostToRelayMsg;
    } catch {
      return;
    }

    switch (msg.t) {
      case "ping":
        try {
          hostWs.send('{"t":"pong"}');
        } catch {
          // ignore
        }
        return;

      case "txt": {
        const client = this.findClientSocket(msg.c);
        if (client) {
          try {
            client.send(msg.d);
          } catch {
            // ignore
          }
        }
        return;
      }

      case "bin": {
        const client = this.findClientSocket(msg.c);
        if (client) {
          try {
            client.send(base64ToUint8(msg.d));
          } catch {
            // ignore
          }
        }
        return;
      }

      case "close": {
        const client = this.findClientSocket(msg.c);
        if (client) {
          try {
            client.close(1000, msg.reason ?? "Closed by desktop");
          } catch {
            // ignore
          }
        }
        return;
      }

      case "http_resp": {
        const pending = this.pendingHttp.get(msg.id);
        if (!pending) return;
        clearTimeout(pending.timer);
        this.pendingHttp.delete(msg.id);

        try {
          const status =
            Number.isInteger(msg.status) && msg.status >= 200 && msg.status <= 599
              ? msg.status
              : 502;
          const headers = new Headers();
          if (Array.isArray(msg.headers)) {
            for (const [k, v] of msg.headers) {
              headers.append(k, v);
            }
          }
          const isNullBodyStatus = status === 204 || status === 205 || status === 304;
          const body = !isNullBodyStatus && msg.body ? base64ToUint8(msg.body) : null;
          pending.resolve(new Response(body, { status, headers }));
        } catch {
          pending.resolve(new Response("Bad Gateway", { status: 502 }));
        }
        return;
      }
    }
  }

  async webSocketClose(ws: WebSocket): Promise<void> {
    this.handleSocketGone(ws);
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    this.handleSocketGone(ws);
  }

  private handleSocketGone(ws: WebSocket): void {
    const tags = this.ctx.getTags(ws);
    if (tags.includes("host")) {
      // Only drop clients if no replacement host socket is active.
      const remainingHosts = this.ctx
        .getWebSockets("host")
        .filter((s) => s !== ws && s.readyState === WebSocket.OPEN);
      if (remainingHosts.length === 0) {
        this.dropAllClientsAndPendingHttp(1001, "Desktop Kumu disconnected");
      }
      return;
    }

    const attachment = ws.deserializeAttachment() as { clientId?: string } | null;
    if (attachment?.clientId) {
      this.sendToHost({ t: "close", c: attachment.clientId });
    }
  }
}

async function sha256Hex(input: string): Promise<string> {
  const data = new TextEncoder().encode(input);
  const hash = await crypto.subtle.digest("SHA-256", data);
  return Array.from(new Uint8Array(hash))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function timingSafeEqualStr(a: string, b: string): boolean {
  const enc = new TextEncoder();
  const ab = enc.encode(a);
  const bb = enc.encode(b);
  if (ab.length !== bb.length) return false;
  let diff = 0;
  for (let i = 0; i < ab.length; i++) {
    diff |= ab[i] ^ bb[i];
  }
  return diff === 0;
}

function uint8ToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToUint8(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
