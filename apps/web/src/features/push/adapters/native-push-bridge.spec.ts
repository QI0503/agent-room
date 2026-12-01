import { describe, expect, it, vi } from 'vitest';

import {
  detectNativePushBridge,
  PUSH_CHANGED_EVENT,
  type NativePushScope,
} from './native-push-bridge';

const previewKey =
  'BGD-1LolWp0xyWHrdMY1bWjASbiSO2H6bOZpYi5g8p-2eQP-EAi4vJmkGunpVii8ZPLxsgwtfp9Rd6PClNRGIpk';
const ready = {
  status: 'ready',
  installationId: 'E621E1F8-C36C-495A-93FC-0C247A3E6E5F',
  apnsToken: 'AB'.repeat(32),
  apnsEnvironment: 'production',
  appId: 'dev.agent-room.ios',
  previewKey,
  locale: 'zh-CN',
  deviceName: 'iPhone',
};

function scope(
  native: { readonly platform?: unknown; readonly capabilities?: unknown } | undefined,
  postMessage: (message: unknown) => unknown = () => Promise.resolve(ready),
) {
  const events = new EventTarget();
  const handler = { postMessage: vi.fn(postMessage) };
  const value: NativePushScope = {
    ...(native === undefined ? {} : { __agentRoomNative: native }),
    webkit: { messageHandlers: { agentRoom: handler } },
    addEventListener: (type, listener) => {
      events.addEventListener(type, listener);
    },
    removeEventListener: (type, listener) => {
      events.removeEventListener(type, listener);
    },
  };
  return { events, handler, value };
}

describe('iOS 外壳的推送入口', () => {
  it('只在 iOS 应用里、外壳认得 push 时有', () => {
    expect(detectNativePushBridge(undefined)).toBeNull();
    expect(detectNativePushBridge(scope(undefined).value)).toBeNull();
    expect(detectNativePushBridge(scope({ platform: 'ios' }).value)).toBeNull();
    expect(
      detectNativePushBridge(scope({ platform: 'ios', capabilities: ['notifications'] }).value),
    ).toBeNull();
    expect(
      detectNativePushBridge(scope({ platform: 'android', capabilities: ['push'] }).value),
    ).toBeNull();
    expect(
      detectNativePushBridge({
        __agentRoomNative: { platform: 'ios', capabilities: ['push'] },
        addEventListener: () => undefined,
        removeEventListener: () => undefined,
      }),
    ).toBeNull();
    expect(
      detectNativePushBridge(
        scope({ platform: 'ios', capabilities: ['notifications', 'share', 'push'] }).value,
      ),
    ).not.toBeNull();
  });

  it('发 push.register，认外壳回的 ready、denied、unavailable', async () => {
    const replies: unknown[] = [
      { ...ready, extra: 'later field' },
      { status: 'denied' },
      { status: 'unavailable', reason: 'no-entitlement' },
      { status: 'unavailable' },
    ];
    const shell = scope({ platform: 'ios', capabilities: ['push'] }, () =>
      Promise.resolve(replies.shift()),
    );
    const bridge = detectNativePushBridge(shell.value);

    expect(await bridge?.register()).toEqual({ ok: true, value: ready });
    expect(shell.handler.postMessage).toHaveBeenCalledWith({ type: 'push.register' });
    expect(await bridge?.register()).toEqual({ ok: true, value: { status: 'denied' } });
    expect(await bridge?.register()).toEqual({
      ok: true,
      value: { status: 'unavailable', reason: 'no-entitlement' },
    });
    expect(await bridge?.register()).toEqual({ ok: true, value: { status: 'unavailable' } });
  });

  it('外壳回的不对、出了错都不当登记成功', async () => {
    const replies: unknown[] = [
      { ...ready, apnsToken: 'not hex' },
      { ...ready, previewKey: 'AAAA' },
      { ...ready, apnsEnvironment: 'staging' },
      { ...ready, installationId: 'install-1' },
      'granted',
    ];
    const bridge = detectNativePushBridge(
      scope({ platform: 'ios', capabilities: ['push'] }, () => Promise.resolve(replies.shift()))
        .value,
    );
    for (let index = 0; index < 5; index += 1)
      expect(await bridge?.register()).toEqual({ ok: false, error: 'invalid_reply' });

    const refusing = detectNativePushBridge(
      scope({ platform: 'ios', capabilities: ['push'] }, () => Promise.reject(new Error('refused')))
        .value,
    );
    expect(await refusing?.register()).toEqual({ ok: false, error: 'bridge_failed' });
    const throwing = detectNativePushBridge(
      scope({ platform: 'ios', capabilities: ['push'] }, () => {
        throw new Error('gone');
      }).value,
    );
    expect(await throwing?.register()).toEqual({ ok: false, error: 'bridge_failed' });
  });

  it('听 agentroom:push-changed，停了就不再听', () => {
    const shell = scope({ platform: 'ios', capabilities: ['push'] });
    const listener = vi.fn();
    const stop = detectNativePushBridge(shell.value)?.onChanged(listener);

    shell.events.dispatchEvent(new Event(PUSH_CHANGED_EVENT));
    expect(listener).toHaveBeenCalledTimes(1);
    stop?.();
    shell.events.dispatchEvent(new Event(PUSH_CHANGED_EVENT));
    expect(listener).toHaveBeenCalledTimes(1);
  });
});
