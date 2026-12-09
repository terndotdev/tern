// An HTTP server on a loopback port that only Rust reaches: started the first
// time Rust asks for its address with the secret it will send along, and
// stopped with the bridge. The MCP tool server runs here (`mcp.ts`).

import * as NodeHttp from "node:http";

import * as NodeHttpServer from "@effect/platform-node/NodeHttpServer";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import { HttpServer } from "effect/http";
import * as NetAddress from "effect/net/NetAddress";

import { ErrorCode, RpcError } from "./protocol.ts";

/**
 * What `serve` needs: the server's layer for a secret, without the Node server under it. A
 * layer's services are contravariant, so `never` takes a layer that provides any.
 */
export type ServeLayer = (secret: string) => Layer.Layer<never, any, any>;

export const makeLoopbackServer = (name: string, serve: ServeLayer) => {
  let started: { readonly secret: string; readonly runtime: ManagedRuntime.ManagedRuntime<any, any> } | undefined;
  const address = async (secret: unknown): Promise<{ port: number }> => {
    if (typeof secret !== "string" || secret.length < 32) {
      throw new RpcError(ErrorCode.invalidParams, `${name}.address: a secret of 32 characters or more`);
    }
    if (started !== undefined && started.secret !== secret) {
      throw new RpcError(ErrorCode.failed, `the ${name} server runs with another secret`);
    }
    if (started === undefined) {
      const layer = serve(secret).pipe(
        Layer.provideMerge(NodeHttpServer.layer(() => NodeHttp.createServer(), { host: "127.0.0.1", port: 0 })),
      );
      started = { secret, runtime: ManagedRuntime.make(layer as Layer.Layer<any, any, never>) };
    }
    const runtime = started.runtime;
    const server = await runtime.runPromise(HttpServer.HttpServer as never).catch(async (error) => {
      // A server that failed to start is tried again on the next request.
      if (started?.runtime === runtime) started = undefined;
      await runtime.dispose().catch(() => undefined);
      throw error;
    });
    const bound = (server as HttpServer.HttpServer["Service"]).address;
    if (!NetAddress.isInetAddress(bound)) throw new RpcError(ErrorCode.internal, `the ${name} server has no port`);
    return { port: bound.port };
  };
  return {
    address,
    dispose: () => started?.runtime.dispose() ?? Promise.resolve(),
  };
};
