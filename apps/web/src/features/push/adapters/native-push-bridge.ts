import { z } from 'zod';

import { err, ok, type Result } from '@/shared/result';

import type { NativePushBridge, NativePushFailure, NativePushRegistration } from '../domain/push';
import { previewKeySchema } from './control-plane-push-client';

/** 令牌变了外壳在页面上（`window`）发这个事件，网页重新登记。 */
export const PUSH_CHANGED_EVENT = 'agentroom:push-changed';

type ScriptHandler = { postMessage(message: unknown): unknown };

/** 外壳注入的那几样（`apps/ios/AgentRoom/Resources/NativeBridge.js`）；别的页面上都没有。 */
export type NativePushScope = {
  readonly __agentRoomNative?: { readonly platform?: unknown; readonly capabilities?: unknown };
  readonly webkit?: { readonly messageHandlers?: { readonly agentRoom?: ScriptHandler } };
  addEventListener(type: string, listener: () => void): void;
  removeEventListener(type: string, listener: () => void): void;
};

// 外壳和网页各自更新，外壳多回一个字段不该让登记整个失败：这里不用 `.strict()`，多的字段丢掉。
// 认得的几项照样严格校验，传给控制面的只有设计里的那几项。
const replySchema = z.discriminatedUnion('status', [
  z.object({
    status: z.literal('ready'),
    installationId: z.uuid(),
    apnsToken: z.string().regex(/^[0-9A-Fa-f]{64,200}$/u),
    apnsEnvironment: z.enum(['production', 'sandbox']),
    appId: z
      .string()
      .max(155)
      .regex(/^[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$/u),
    previewKey: previewKeySchema,
    locale: z
      .string()
      .max(35)
      .regex(/^[A-Za-z]{2,8}(?:[-_][A-Za-z0-9]{1,8})*$/u),
    deviceName: z.string().min(1).max(255),
  }),
  z.object({ status: z.literal('denied') }),
  z.object({ status: z.literal('unavailable'), reason: z.string().max(500).optional() }),
]);

/**
 * 只在 iOS 应用里、外壳说认得 `push` 时有：`window.__agentRoomNative.platform` 是 `ios`、`capabilities`
 * 里有 `push`、有 `webkit.messageHandlers.agentRoom`。浏览器、桌面端、旧版外壳里都是 null，推送什么都不做。
 */
export function detectNativePushBridge(
  scope: NativePushScope | undefined,
): NativePushBridge | null {
  const shell = scope?.__agentRoomNative;
  const handler = scope?.webkit?.messageHandlers?.agentRoom;
  if (
    scope === undefined ||
    shell?.platform !== 'ios' ||
    !Array.isArray(shell.capabilities) ||
    !shell.capabilities.includes('push') ||
    typeof handler?.postMessage !== 'function'
  )
    return null;
  return new ShellPushBridge(scope, handler);
}

class ShellPushBridge implements NativePushBridge {
  readonly #scope: NativePushScope;
  readonly #handler: ScriptHandler;

  constructor(scope: NativePushScope, handler: ScriptHandler) {
    this.#scope = scope;
    this.#handler = handler;
  }

  async register(): Promise<Result<NativePushRegistration, NativePushFailure>> {
    let reply: unknown;
    try {
      // 外壳第一次会弹系统的“允许通知”，人答了才回。
      reply = await Promise.resolve(this.#handler.postMessage({ type: 'push.register' }));
    } catch {
      return err('bridge_failed');
    }
    const parsed = replySchema.safeParse(reply);
    if (!parsed.success) return err('invalid_reply');
    const value = parsed.data;
    switch (value.status) {
      case 'ready':
        return ok(value);
      case 'denied':
        return ok({ status: 'denied' });
      case 'unavailable':
        return ok(
          value.reason === undefined
            ? { status: 'unavailable' }
            : { status: 'unavailable', reason: value.reason },
        );
    }
  }

  onChanged(listener: () => void): () => void {
    const handle = () => {
      listener();
    };
    this.#scope.addEventListener(PUSH_CHANGED_EVENT, handle);
    return () => {
      this.#scope.removeEventListener(PUSH_CHANGED_EVENT, handle);
    };
  }
}
