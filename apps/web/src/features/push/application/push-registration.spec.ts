import { afterEach, describe, expect, it, vi } from 'vitest';

import { err, ok, type Result } from '@/shared/result';

import type {
  NativePushBridge,
  NativePushFailure,
  NativePushRegistration,
  PushGateway,
} from '../domain/push';
import { PushRegistration } from './push-registration';

const alice = '0196f7e2-5a1b-7c3d-8e4f-00000000a11c';
const bob = '0196f7e2-5a1b-7c3d-8e4f-000000000b0b';
const installationId = 'E621E1F8-C36C-495A-93FC-0C247A3E6E5F';
const previewKey =
  'BGD-1LolWp0xyWHrdMY1bWjASbiSO2H6bOZpYi5g8p-2eQP-EAi4vJmkGunpVii8ZPLxsgwtfp9Rd6PClNRGIpk';

function ready(apnsToken = 'ab'.repeat(32)): NativePushRegistration {
  return {
    status: 'ready',
    installationId,
    apnsToken,
    apnsEnvironment: 'production',
    appId: 'dev.agent-room.ios',
    previewKey,
    locale: 'zh-CN',
    deviceName: 'iPhone',
  };
}

type NativeAnswer = Result<NativePushRegistration, NativePushFailure>;

function fakeNative(answer: () => Promise<NativeAnswer> = () => Promise.resolve(ok(ready()))) {
  const listeners = new Set<() => void>();
  const native = {
    register: vi.fn<NativePushBridge['register']>(answer),
    onChanged: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  return {
    native,
    listeners,
    changed: () => {
      for (const listener of listeners) listener();
    },
  };
}

function fakeGateway(available = true) {
  return {
    config: vi.fn<PushGateway['config']>(() => Promise.resolve(ok({ available }))),
    putDevice: vi.fn<PushGateway['putDevice']>(() =>
      Promise.resolve(ok({ deviceId: '0196f7e2-5a1b-7c3d-8e4f-0000000000d1' })),
    ),
  };
}

function fakeRemoval() {
  return {
    removeDevice: vi.fn<PushGateway['removeDevice']>(() => Promise.resolve(ok(undefined))),
  };
}

async function settle(): Promise<void> {
  for (let round = 0; round < 10; round += 1) await Promise.resolve();
}

afterEach(() => {
  vi.useRealTimers();
});

describe('在 iOS 应用里登记推送设备', () => {
  it('登录好、推送开着时经外壳要推送，再把设备交给控制面', async () => {
    const gateway = fakeGateway();
    const { native } = fakeNative();
    const registration = new PushRegistration({ gateway, removal: fakeRemoval(), native });

    registration.setAccount(alice);
    await settle();

    expect(gateway.config).toHaveBeenCalledTimes(1);
    expect(native.register).toHaveBeenCalledTimes(1);
    expect(gateway.putDevice).toHaveBeenCalledWith(installationId, {
      platform: 'ios',
      appId: 'dev.agent-room.ios',
      apnsEnvironment: 'production',
      apnsToken: 'ab'.repeat(32),
      previewKey,
      locale: 'zh-CN',
      deviceName: 'iPhone',
    });
  });

  it('没登录不登记，同一个账户不重复登记', async () => {
    const gateway = fakeGateway();
    const { native } = fakeNative();
    const registration = new PushRegistration({ gateway, removal: fakeRemoval(), native });

    registration.setAccount(null);
    await settle();
    expect(gateway.config).not.toHaveBeenCalled();

    registration.setAccount(alice);
    await settle();
    registration.setAccount(alice);
    await settle();
    expect(gateway.putDevice).toHaveBeenCalledTimes(1);
  });

  it('部署没开推送就不问外壳', async () => {
    const gateway = fakeGateway(false);
    const { native } = fakeNative();
    const registration = new PushRegistration({ gateway, removal: fakeRemoval(), native });

    registration.setAccount(alice);
    await settle();

    expect(native.register).not.toHaveBeenCalled();
    expect(gateway.putDevice).not.toHaveBeenCalled();
  });

  it('人不许通知、外壳拿不到令牌、外壳出错都不登记', async () => {
    for (const answer of [
      ok({ status: 'denied' as const }),
      ok({ status: 'unavailable' as const, reason: 'no-entitlement' }),
      err('bridge_failed' as const),
    ]) {
      const gateway = fakeGateway();
      const debug = vi.fn();
      const registration = new PushRegistration({
        gateway,
        removal: fakeRemoval(),
        native: fakeNative(() => Promise.resolve(answer)).native,
        debug,
      });

      registration.setAccount(alice);
      await settle();

      expect(gateway.putDevice).not.toHaveBeenCalled();
      expect(debug).toHaveBeenCalledWith('shell did not register', expect.any(Object));
    }
  });

  it('不在 iOS 应用里什么都不做，退出时也不删', async () => {
    const gateway = fakeGateway();
    const removal = fakeRemoval();
    const registration = new PushRegistration({ gateway, removal, native: null });

    registration.setAccount(alice);
    const stop = registration.watchChanges();
    await registration.beforeSignOut();
    stop();

    expect(gateway.config).not.toHaveBeenCalled();
    expect(removal.removeDevice).not.toHaveBeenCalled();
  });

  it('外壳说令牌变了就重新登记；令牌没变不再 PUT', async () => {
    const gateway = fakeGateway();
    let token = 'ab'.repeat(32);
    const { native, changed, listeners } = fakeNative(() => Promise.resolve(ok(ready(token))));
    const registration = new PushRegistration({ gateway, removal: fakeRemoval(), native });
    const stop = registration.watchChanges();

    registration.setAccount(alice);
    await settle();
    changed();
    await settle();
    expect(native.register).toHaveBeenCalledTimes(2);
    expect(gateway.putDevice).toHaveBeenCalledTimes(1);

    token = 'cd'.repeat(40);
    changed();
    await settle();
    expect(gateway.putDevice).toHaveBeenCalledTimes(2);
    expect(gateway.putDevice).toHaveBeenLastCalledWith(
      installationId,
      expect.objectContaining({ apnsToken: 'cd'.repeat(40) }),
    );

    stop();
    expect(listeners.size).toBe(0);
  });

  it('换了账户就给新账户登记一次', async () => {
    const gateway = fakeGateway();
    const registration = new PushRegistration({
      gateway,
      removal: fakeRemoval(),
      native: fakeNative().native,
    });

    registration.setAccount(alice);
    await settle();
    registration.setAccount(bob);
    await settle();

    expect(gateway.putDevice).toHaveBeenCalledTimes(2);
  });

  it('退出登录前删掉这台手机的登记，之后再登录从头登记', async () => {
    const gateway = fakeGateway();
    const removal = fakeRemoval();
    const registration = new PushRegistration({ gateway, removal, native: fakeNative().native });

    registration.setAccount(alice);
    await settle();
    await registration.beforeSignOut();

    expect(removal.removeDevice).toHaveBeenCalledWith(installationId, expect.any(AbortSignal));

    registration.setAccount(null);
    registration.setAccount(alice);
    await settle();
    expect(gateway.putDevice).toHaveBeenCalledTimes(2);
  });

  it('外壳还没回过令牌就不删', async () => {
    const removal = fakeRemoval();
    const registration = new PushRegistration({
      gateway: fakeGateway(false),
      removal,
      native: fakeNative().native,
    });

    registration.setAccount(alice);
    await settle();
    await registration.beforeSignOut();

    expect(removal.removeDevice).not.toHaveBeenCalled();
  });

  it('退出时还在登记的不再 PUT，外壳回了就照它删', async () => {
    const gateway = fakeGateway();
    const removal = fakeRemoval();
    let answer: (value: NativeAnswer) => void = () => undefined;
    const { native } = fakeNative(
      () =>
        new Promise<NativeAnswer>((resolve) => {
          answer = resolve;
        }),
    );
    const registration = new PushRegistration({ gateway, removal, native });

    registration.setAccount(alice);
    await settle();
    expect(native.register).toHaveBeenCalledTimes(1);
    const signingOut = registration.beforeSignOut();
    answer(ok(ready()));
    await signingOut;

    expect(gateway.putDevice).not.toHaveBeenCalled();
    expect(removal.removeDevice).toHaveBeenCalledWith(installationId, expect.any(AbortSignal));
  });

  it('删登记最多等一小会，退出从不被挡住', async () => {
    vi.useFakeTimers();
    const removal = {
      removeDevice: vi.fn<PushGateway['removeDevice']>(
        (_installationId, signal) =>
          new Promise((resolve) => {
            signal?.addEventListener('abort', () => {
              resolve(err({ code: 'push.unreachable', retryable: true }));
            });
          }),
      ),
    };
    const registration = new PushRegistration({
      gateway: fakeGateway(),
      removal,
      native: fakeNative().native,
      signOutTimeoutMs: 1_500,
      debug: () => undefined,
    });
    registration.setAccount(alice);
    await vi.advanceTimersByTimeAsync(0);

    let finished = false;
    void registration.beforeSignOut().then(() => {
      finished = true;
    });
    await vi.advanceTimersByTimeAsync(1_499);
    expect(finished).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(finished).toBe(true);
  });

  it('外壳一直不回时退出也不等过一小会', async () => {
    vi.useFakeTimers();
    const removal = fakeRemoval();
    const registration = new PushRegistration({
      gateway: fakeGateway(),
      removal,
      native: fakeNative(() => new Promise<NativeAnswer>(() => undefined)).native,
      signOutTimeoutMs: 1_500,
    });
    registration.setAccount(alice);
    await vi.advanceTimersByTimeAsync(0);

    let finished = false;
    void registration.beforeSignOut().then(() => {
      finished = true;
    });
    await vi.advanceTimersByTimeAsync(1_500);

    expect(finished).toBe(true);
    expect(removal.removeDevice).not.toHaveBeenCalled();
  });

  it('控制面一时答不上过一会再试，答了不让登记就不再试', async () => {
    vi.useFakeTimers();
    const gateway = fakeGateway();
    gateway.config.mockResolvedValueOnce(err({ code: 'push.unreachable', retryable: true }));
    gateway.putDevice.mockResolvedValueOnce(
      err({ code: 'push.rejected', retryable: true, status: 503 }),
    );
    const registration = new PushRegistration({
      gateway,
      removal: fakeRemoval(),
      native: fakeNative().native,
      retryDelaysMs: [1_000, 2_000],
      debug: () => undefined,
    });

    registration.setAccount(alice);
    await vi.advanceTimersByTimeAsync(0);
    expect(gateway.putDevice).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(gateway.putDevice).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(gateway.putDevice).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(gateway.putDevice).toHaveBeenCalledTimes(2);

    const refused = fakeGateway();
    refused.putDevice.mockResolvedValue(
      err({ code: 'push.unavailable', retryable: false, status: 409 }),
    );
    const another = new PushRegistration({
      gateway: refused,
      removal: fakeRemoval(),
      native: fakeNative().native,
      retryDelaysMs: [1_000],
      debug: () => undefined,
    });
    another.setAccount(alice);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(refused.putDevice).toHaveBeenCalledTimes(1);
  });

  it('退出登录以后不再按旧的安排重试', async () => {
    vi.useFakeTimers();
    const gateway = fakeGateway();
    gateway.config.mockResolvedValueOnce(err({ code: 'push.unreachable', retryable: true }));
    const registration = new PushRegistration({
      gateway,
      removal: fakeRemoval(),
      native: fakeNative().native,
      retryDelaysMs: [1_000],
      debug: () => undefined,
    });

    registration.setAccount(alice);
    await vi.advanceTimersByTimeAsync(0);
    await registration.beforeSignOut();
    registration.setAccount(null);
    await vi.advanceTimersByTimeAsync(5_000);

    expect(gateway.config).toHaveBeenCalledTimes(1);
  });
});
