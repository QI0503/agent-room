import { z } from 'zod';

import { controlPlaneEndpoint } from '@/shared/http/control-plane-endpoint';
import { err, ok, type Result } from '@/shared/result';

import type {
  PushDevice,
  PushFailure,
  PushGateway,
  PushHint,
  PushHintRequest,
  SealedPushText,
} from '../domain/push';

/** base64url（不带 `=`）的 65 字节未压缩 P-256 点：87 个字符，第一个字节是 `04`，所以以 `B` 开头。 */
export const previewKeySchema = z.string().regex(/^B[A-Za-z0-9_-]{86}$/u);

const configSchema = z.object({ available: z.boolean() }).strict();
const deviceSchema = z.object({ deviceId: z.uuid() }).strict();
const hintSchema = z
  .object({
    hintId: z.uuid().nullable(),
    recipients: z
      .array(z.object({ deviceId: z.uuid(), previewKey: previewKeySchema }).strict())
      .max(50),
  })
  .strict();
const errorEnvelopeSchema = z.looseObject({ code: z.string().min(1) });

/** 控制面直接说出来、网页认得的几个错误码，别的按状态码归。 */
const knownCodes = ['push.unavailable', 'push.hint_rejected', 'push.hint_expired'] as const;

export type ControlPlanePushClientOptions = {
  readonly baseUrl: string;
  readonly fetch: typeof globalThis.fetch;
  readonly timeoutMs?: number;
};

/**
 * 推送的五个接口（specs/ios-app/push.md“接口”）。经组合根注入的控制面 fetch 带着登录发请求，回答按
 * `.strict()` 的 schema 校验，出错时给认得出的 `push.*` 错误码。
 */
export class ControlPlanePushClient implements PushGateway {
  readonly #baseUrl: string;
  readonly #fetch: typeof globalThis.fetch;
  readonly #timeoutMs: number;

  constructor({ baseUrl, fetch, timeoutMs = 8_000 }: ControlPlanePushClientOptions) {
    this.#baseUrl = baseUrl;
    this.#fetch = fetch;
    this.#timeoutMs = timeoutMs;
  }

  config(): Promise<Result<{ readonly available: boolean }, PushFailure>> {
    return this.#request('/push/config', { method: 'GET' }, configSchema);
  }

  putDevice(
    installationId: string,
    device: PushDevice,
  ): Promise<Result<{ readonly deviceId: string }, PushFailure>> {
    return this.#request(
      devicePath(installationId),
      {
        method: 'PUT',
        // 只有设计里的这几项：控制面多一个字段就回 400。
        body: JSON.stringify({
          platform: device.platform,
          appId: device.appId,
          apnsEnvironment: device.apnsEnvironment,
          apnsToken: device.apnsToken,
          previewKey: device.previewKey,
          locale: device.locale,
          deviceName: device.deviceName,
        }),
      },
      deviceSchema,
    );
  }

  removeDevice(installationId: string, signal?: AbortSignal): Promise<Result<void, PushFailure>> {
    return this.#exchange(
      devicePath(installationId),
      { method: 'DELETE' },
      () => Promise.resolve(ok(undefined)),
      signal,
    );
  }

  postHint(hint: PushHintRequest): Promise<Result<PushHint, PushFailure>> {
    return this.#request(
      '/push/hints',
      {
        method: 'POST',
        body: JSON.stringify({
          roomId: hint.roomId,
          eventId: hint.eventId,
          mentions: hint.mentions,
          everyone: hint.everyone,
          ...(hint.replyTo === undefined ? {} : { replyTo: hint.replyTo }),
        }),
      },
      hintSchema,
    );
  }

  postTexts(hintId: string, texts: readonly SealedPushText[]): Promise<Result<void, PushFailure>> {
    return this.#exchange(
      `/push/hints/${encodeURIComponent(hintId)}/texts`,
      {
        method: 'POST',
        body: JSON.stringify({
          texts: texts.map((text) => ({ deviceId: text.deviceId, sealed: text.sealed })),
        }),
      },
      () => Promise.resolve(ok(undefined)),
    );
  }

  #request<T>(
    path: string,
    init: RequestInit,
    schema: z.ZodType<T>,
  ): Promise<Result<T, PushFailure>> {
    return this.#exchange(path, init, async (response) => {
      const parsed = schema.safeParse(await response.json());
      return parsed.success
        ? ok(parsed.data)
        : err({ code: 'push.invalid_response', retryable: false });
    });
  }

  async #exchange<T>(
    path: string,
    init: RequestInit,
    read: (response: Response) => Promise<Result<T, PushFailure>>,
    signal?: AbortSignal,
  ): Promise<Result<T, PushFailure>> {
    const controller = new AbortController();
    const abort = () => {
      controller.abort();
    };
    const timeout = globalThis.setTimeout(abort, this.#timeoutMs);
    signal?.addEventListener('abort', abort, { once: true });
    if (signal?.aborted === true) abort();
    try {
      const headers = new Headers(init.headers);
      headers.set('Accept', 'application/json');
      if (init.body !== undefined) headers.set('Content-Type', 'application/json');
      const response = await this.#fetch(controlPlaneEndpoint(this.#baseUrl, path), {
        ...init,
        cache: 'no-store',
        credentials: 'include',
        headers,
        signal: controller.signal,
      });
      if (!response.ok) return err(await readFailure(response));
      return await read(response);
    } catch {
      return err({ code: 'push.unreachable', retryable: true });
    } finally {
      globalThis.clearTimeout(timeout);
      signal?.removeEventListener('abort', abort);
    }
  }
}

function devicePath(installationId: string): string {
  return `/push/devices/${encodeURIComponent(installationId)}`;
}

async function readFailure(response: Response): Promise<PushFailure> {
  const status = response.status;
  let code: string | undefined;
  try {
    const parsed = errorEnvelopeSchema.safeParse(await response.json());
    if (parsed.success) code = parsed.data.code;
  } catch {
    // 没有正文时按状态码归。
  }
  const known = knownCodes.find((candidate) => candidate === code);
  if (known !== undefined) return { code: known, retryable: false, status };
  if (status === 429) return { code: 'push.rate_limited', retryable: true, status };
  if (status === 401) return { code: 'push.session_required', retryable: false, status };
  return { code: 'push.rejected', retryable: status >= 500, status };
}
