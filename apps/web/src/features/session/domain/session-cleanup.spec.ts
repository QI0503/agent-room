import { afterEach, describe, expect, it, vi } from 'vitest';

import { ok } from '@/shared/result';

import type { SessionDependencies } from './session';
import { cleanupSession, SIGN_OUT_PREPARATION_LIMIT_MS } from './session-cleanup';

afterEach(() => {
  vi.useRealTimers();
});

function dependencies(beforeSignOut?: () => Promise<void>) {
  const order: string[] = [];
  const value: SessionDependencies = {
    ...(beforeSignOut === undefined ? {} : { beforeSignOut }),
    browser: { currentPath: () => '/rooms', isOnline: () => true, replacePath: () => undefined },
    controlPlane: {
      beginAuthentication: () => Promise.resolve(ok({ kind: 'browser-navigation' as const })),
      logout: () => {
        order.push('control-plane');
        return Promise.resolve(ok(undefined));
      },
      readSession: () => Promise.reject(new Error('not used')),
    },
    matrix: {
      disconnect: () => undefined,
      beginAuthentication: () => Promise.resolve(ok({ kind: 'browser-navigation' as const })),
      logout: () => {
        order.push('matrix');
        return Promise.resolve(ok(undefined));
      },
      restore: () => Promise.reject(new Error('not used')),
    },
    privateState: { clear: () => undefined },
  };
  return { order, value };
}

describe('退出登录的收尾', () => {
  it('带着登录的收尾（删推送登记）在退出以前做完', async () => {
    const { order, value } = dependencies(() => {
      order.push('before');
      return Promise.resolve();
    });

    expect(await cleanupSession(value)).toEqual({ ok: true, value: undefined });
    expect(order).toEqual(['before', 'matrix', 'control-plane']);
  });

  it('收尾出错、抛错都照样退出', async () => {
    const rejected = dependencies(() => Promise.reject(new Error('push down')));
    expect(await cleanupSession(rejected.value)).toEqual({ ok: true, value: undefined });
    expect(rejected.order).toEqual(['matrix', 'control-plane']);

    const thrown = dependencies(() => {
      throw new Error('push down');
    });
    expect(await cleanupSession(thrown.value)).toEqual({ ok: true, value: undefined });
  });

  it('收尾一直不完也最多等一小会', async () => {
    vi.useFakeTimers();
    const { order, value } = dependencies(() => new Promise<void>(() => undefined));

    const cleaning = cleanupSession(value);
    await vi.advanceTimersByTimeAsync(SIGN_OUT_PREPARATION_LIMIT_MS - 1);
    expect(order).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);

    expect(await cleaning).toEqual({ ok: true, value: undefined });
    expect(order).toEqual(['matrix', 'control-plane']);
  });
});
