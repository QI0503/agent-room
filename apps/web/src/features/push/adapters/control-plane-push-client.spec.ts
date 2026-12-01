import { describe, expect, it, vi } from 'vitest';

import { ControlPlanePushClient } from './control-plane-push-client';

const baseUrl = 'https://agentroom.test/_agent-room/api';
const previewKey =
  'BGD-1LolWp0xyWHrdMY1bWjASbiSO2H6bOZpYi5g8p-2eQP-EAi4vJmkGunpVii8ZPLxsgwtfp9Rd6PClNRGIpk';
const deviceId = '0196f7e2-5a1b-7c3d-8e4f-0123456789ab';
const hintId = '0196f7e2-5a1b-7c3d-8e4f-0123456789ac';
const installationId = 'E621E1F8-C36C-495A-93FC-0C247A3E6E5F';

type Call = { readonly url: string; readonly init: RequestInit };

function client(...responses: readonly Response[]) {
  const calls: Call[] = [];
  const fetch = vi.fn<typeof globalThis.fetch>((input, init) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    calls.push({ url, init: init ?? {} });
    const response = responses[calls.length - 1];
    return response === undefined
      ? Promise.reject(new TypeError('network down'))
      : Promise.resolve(response);
  });
  return { calls, push: new ControlPlanePushClient({ baseUrl, fetch }) };
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function bodyOf(call: Call | undefined): unknown {
  return JSON.parse(typeof call?.init.body === 'string' ? call.init.body : 'null');
}

describe('推送的控制面接口', () => {
  it('GET /push/config 带着登录问开没开', async () => {
    const { calls, push } = client(json({ available: true }));

    expect(await push.config()).toEqual({ ok: true, value: { available: true } });
    expect(calls[0]?.url).toBe(`${baseUrl}/push/config`);
    expect(calls[0]?.init).toMatchObject({ method: 'GET', credentials: 'include' });
  });

  it('回答多一个字段、少一个字段都不认', async () => {
    expect(await client(json({ available: true, extra: 1 })).push.config()).toEqual({
      ok: false,
      error: { code: 'push.invalid_response', retryable: false },
    });
    expect(await client(json({})).push.config()).toMatchObject({
      ok: false,
      error: { code: 'push.invalid_response' },
    });
    expect(
      await client(json({ deviceId, extra: true })).push.putDevice(installationId, {
        platform: 'ios',
        appId: 'dev.agent-room.ios',
        apnsEnvironment: 'production',
        apnsToken: 'ab'.repeat(32),
        previewKey,
        locale: 'zh-CN',
        deviceName: 'iPhone',
      }),
    ).toMatchObject({ ok: false, error: { code: 'push.invalid_response' } });
  });

  it('PUT 只带设计里的那几项', async () => {
    const { calls, push } = client(json({ deviceId }));

    expect(
      await push.putDevice(installationId, {
        platform: 'ios',
        appId: 'dev.agent-room.ios',
        apnsEnvironment: 'sandbox',
        apnsToken: 'ab'.repeat(32),
        previewKey,
        locale: 'zh-CN',
        deviceName: 'iPhone',
      }),
    ).toEqual({ ok: true, value: { deviceId } });
    expect(calls[0]?.url).toBe(`${baseUrl}/push/devices/${installationId}`);
    expect(calls[0]?.init.method).toBe('PUT');
    expect(bodyOf(calls[0])).toEqual({
      platform: 'ios',
      appId: 'dev.agent-room.ios',
      apnsEnvironment: 'sandbox',
      apnsToken: 'ab'.repeat(32),
      previewKey,
      locale: 'zh-CN',
      deviceName: 'iPhone',
    });
  });

  it('没开推送时 PUT 回 409 push.unavailable', async () => {
    const { push } = client(json({ code: 'push.unavailable' }, 409));

    expect(
      await push.putDevice(installationId, {
        platform: 'ios',
        appId: 'dev.agent-room.ios',
        apnsEnvironment: 'production',
        apnsToken: 'ab'.repeat(32),
        previewKey,
        locale: 'en',
        deviceName: 'iPhone',
      }),
    ).toEqual({ ok: false, error: { code: 'push.unavailable', retryable: false, status: 409 } });
  });

  it('DELETE 回 204 就算删了', async () => {
    const { calls, push } = client(new Response(null, { status: 204 }));

    expect(await push.removeDevice(installationId)).toEqual({ ok: true, value: undefined });
    expect(calls[0]?.url).toBe(`${baseUrl}/push/devices/${installationId}`);
    expect(calls[0]?.init.method).toBe('DELETE');
  });

  it('DELETE 跟着调用方的信号停下（退出登录只等一小会）', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(
      (_input, init) =>
        new Promise((_resolve, reject) => {
          const abort = () => {
            reject(new DOMException('aborted', 'AbortError'));
          };
          if (init?.signal?.aborted === true) abort();
          init?.signal?.addEventListener('abort', abort);
        }),
    );
    const push = new ControlPlanePushClient({ baseUrl, fetch });
    const controller = new AbortController();

    const removing = push.removeDevice(installationId, controller.signal);
    controller.abort();

    expect(await removing).toEqual({
      ok: false,
      error: { code: 'push.unreachable', retryable: true },
    });
    const aborted = new AbortController();
    aborted.abort();
    expect(await push.removeDevice(installationId, aborted.signal)).toMatchObject({
      ok: false,
      error: { code: 'push.unreachable' },
    });
  });

  it('POST /push/hints 不回复时不带 replyTo，回答严格校验', async () => {
    const { calls, push } = client(
      json({ hintId, recipients: [{ deviceId, previewKey }] }),
      json({ hintId: null, recipients: [] }),
    );

    expect(
      await push.postHint({
        roomId: '!room:agentroom.chat',
        eventId: '$event',
        mentions: ['@alice:agentroom.chat'],
        everyone: false,
      }),
    ).toEqual({ ok: true, value: { hintId, recipients: [{ deviceId, previewKey }] } });
    expect(bodyOf(calls[0])).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: ['@alice:agentroom.chat'],
      everyone: false,
    });

    await push.postHint({
      roomId: '!room:agentroom.chat',
      eventId: '$event2',
      mentions: [],
      everyone: true,
      replyTo: '@bob:agentroom.chat',
    });
    expect(bodyOf(calls[1])).toMatchObject({ everyone: true, replyTo: '@bob:agentroom.chat' });
  });

  it('没有要封存正文的手机时 hintId 是 null', async () => {
    const { push } = client(json({ hintId: null, recipients: [] }));
    expect(
      await push.postHint({
        roomId: '!room:agentroom.chat',
        eventId: '$event',
        mentions: ['@alice:agentroom.chat'],
        everyone: false,
      }),
    ).toEqual({ ok: true, value: { hintId: null, recipients: [] } });
  });

  it('手机的公钥不像 65 字节的点、超过 50 台都不认', async () => {
    const hint = {
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: ['@alice:agentroom.chat'],
      everyone: false,
    };
    expect(
      await client(json({ hintId, recipients: [{ deviceId, previewKey: 'AAAA' }] })).push.postHint(
        hint,
      ),
    ).toMatchObject({ ok: false, error: { code: 'push.invalid_response' } });
    const many = Array.from({ length: 51 }, () => ({ deviceId, previewKey }));
    expect(await client(json({ hintId, recipients: many })).push.postHint(hint)).toMatchObject({
      ok: false,
      error: { code: 'push.invalid_response' },
    });
  });

  it('提示的几种错：对不上、太频繁、过期', async () => {
    const hint = {
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: ['@alice:agentroom.chat'],
      everyone: false,
    };
    expect(await client(json({ code: 'push.hint_rejected' }, 404)).push.postHint(hint)).toEqual({
      ok: false,
      error: { code: 'push.hint_rejected', retryable: false, status: 404 },
    });
    expect(await client(new Response('slow down', { status: 429 })).push.postHint(hint)).toEqual({
      ok: false,
      error: { code: 'push.rate_limited', retryable: true, status: 429 },
    });
    expect(
      await client(json({ code: 'push.hint_expired' }, 404)).push.postTexts(hintId, []),
    ).toEqual({ ok: false, error: { code: 'push.hint_expired', retryable: false, status: 404 } });
  });

  it('POST /push/hints/{hintId}/texts 回 202 就交上了', async () => {
    const { calls, push } = client(new Response(null, { status: 202 }));

    expect(await push.postTexts(hintId, [{ deviceId, sealed: 'v1.abc' }])).toEqual({
      ok: true,
      value: undefined,
    });
    expect(calls[0]?.url).toBe(`${baseUrl}/push/hints/${hintId}/texts`);
    expect(bodyOf(calls[0])).toEqual({ texts: [{ deviceId, sealed: 'v1.abc' }] });
  });

  it('连不上、别的错按状态码归', async () => {
    expect(await client().push.config()).toEqual({
      ok: false,
      error: { code: 'push.unreachable', retryable: true },
    });
    expect(await client(json({ code: 'other' }, 503)).push.config()).toEqual({
      ok: false,
      error: { code: 'push.rejected', retryable: true, status: 503 },
    });
    expect(await client(json({}, 401)).push.config()).toEqual({
      ok: false,
      error: { code: 'push.session_required', retryable: false, status: 401 },
    });
  });
});
