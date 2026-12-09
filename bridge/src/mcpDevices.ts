// The device toolkit still runs here until 18j. Its service calls the same
// native inventory, claims, and launchers as tern-server's device routes.
import {
  DeviceError,
  DeviceOperationError,
  LOCAL_DEVICE_HOST_ID,
  type DeviceHostId,
  type DeviceId,
  type DeviceServiceState,
  type ThreadId,
} from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";
import { DeviceHostAmbiguousError, DeviceOnOtherHostError } from "#upstream/apps/server/src/device/DeviceService.ts";

import type { AskServer } from "./host.ts";
import { RpcError } from "./protocol.ts";

type Lookup = { readonly hostId?: DeviceHostId | undefined; readonly deviceId: DeviceId };
type Claim = Lookup & { readonly threadId: ThreadId };

const locate = <T extends { readonly hostId: DeviceHostId }>(
  state: DeviceServiceState,
  input: Lookup,
  matches: ReadonlyArray<T>,
): Effect.Effect<Option.Option<T>, DeviceHostAmbiguousError | DeviceOnOtherHostError> => {
  const named = (id: DeviceHostId) => ({ id, label: state.hosts.find((host) => host.id === id)?.label });
  const onHost = matches.filter((match) => input.hostId === undefined || match.hostId === input.hostId);
  const ids = [...new Set(onHost.map((match) => match.hostId))];
  if (ids.length === 1) return Effect.succeed(Option.fromNullishOr(onHost.at(-1)));
  if (ids.length > 1) {
    return Effect.fail(new DeviceHostAmbiguousError({ deviceId: input.deviceId, hosts: ids.map(named) }));
  }
  const elsewhere = [...new Set(matches.map((match) => match.hostId))];
  if (input.hostId !== undefined && elsewhere.length > 0) {
    return Effect.fail(new DeviceOnOtherHostError({
      deviceId: input.deviceId,
      host: named(input.hostId),
      hosts: elsewhere.map(named),
    }));
  }
  return Effect.succeed(Option.none<T>());
};

export const deviceToolkitService = (ask: AskServer) => {
  const call = <A>(operation: string, input: object = {}) =>
    Effect.tryPromise({
      try: async () => (await ask("devices.agent", { operation, input })) as A,
      catch: (cause) => {
        if (cause instanceof RpcError) {
          const decoded = Schema.decodeUnknownOption(DeviceError)(cause.data);
          if (Option.isSome(decoded)) return decoded.value;
        }
        return new DeviceOperationError({ operation, reason: "request_failed", cause: null });
      },
    });
  const state = call<DeviceServiceState>("state");
  return {
    state,
    list: call<DeviceServiceState>("device.list"),
    sessionsForThread: (threadId: ThreadId) =>
      state.pipe(Effect.map((value) => value.sessions.filter((session) => session.threadId === threadId))),
    locateDevice: (input: Lookup) =>
      state.pipe(Effect.flatMap((value) =>
        locate(value, input, value.devices.filter((device) => device.id === input.deviceId)),
      )),
    locateSession: (input: Claim) =>
      state.pipe(Effect.flatMap((value) =>
        locate(value, input, value.sessions.filter((session) =>
          session.threadId === input.threadId && session.deviceId === input.deviceId
        )),
      )),
    agentReadinessIfSupported: (hostId = LOCAL_DEVICE_HOST_ID) =>
      call<boolean>("ready", { hostId }).pipe(Effect.map((ready) => ready ? { hostId } : null)),
    open: (input: object) => call("device.open", input),
    close: (input: object) => call("device.close", input).pipe(Effect.asVoid),
    agentTarget: (input: Claim) => call("target", input),
    agentLauncher: ({ threadId, hostId, deviceId }: Claim) =>
      call<string | null>("launcher", { threadId, hostId, deviceId }).pipe(Effect.map(Option.fromNullishOr)),
    screenshot: (input: Claim) =>
      call<{ device: unknown; png: string }>("screenshot", input).pipe(
        Effect.map(({ device, png }) => ({ device, png: Buffer.from(png, "base64url") })),
      ),
  };
};
