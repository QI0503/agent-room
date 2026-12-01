import { describe, expect, it, vi } from 'vitest';

import { err, ok } from '@/shared/result';

import type { PublishedMessage, PushGateway, PushPreviewSealer } from '../domain/push';
import { PushHintSender } from './push-hints';

const hintId = '0196f7e2-5a1b-7c3d-8e4f-0123456789ac';
const phoneA = { deviceId: '0196f7e2-5a1b-7c3d-8e4f-00000000000a', previewKey: 'BkeyA' };
const phoneB = { deviceId: '0196f7e2-5a1b-7c3d-8e4f-00000000000b', previewKey: 'BkeyB' };

function message(overrides: Partial<PublishedMessage> = {}): PublishedMessage {
  return {
    roomId: '!room:agentroom.chat',
    eventId: '$event',
    sender: '@me:agentroom.chat',
    text: '@alice 看一下',
    mentions: ['@alice:agentroom.chat'],
    mentionsEveryone: false,
    replyTo: null,
    ...overrides,
  };
}

function setup(
  recipients = [phoneA, phoneB],
  seal: PushPreviewSealer['seal'] = (key, plaintext) =>
    Promise.resolve(`sealed(${key}):${plaintext}`),
) {
  const gateway = {
    postHint: vi.fn<PushGateway['postHint']>(() => Promise.resolve(ok({ hintId, recipients }))),
    postTexts: vi.fn<PushGateway['postTexts']>(() => Promise.resolve(ok(undefined))),
  };
  const debug = vi.fn();
  const sender = new PushHintSender({ gateway, sealer: { seal }, debug });
  return { debug, gateway, sender };
}

describe('发完消息报“找了谁”', () => {
  it('报提示，再给每台手机各封一份正文交上去', async () => {
    const { gateway, sender } = setup();

    await sender.report(message({ replyTo: '@alice:agentroom.chat' }));

    expect(gateway.postHint).toHaveBeenCalledWith({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: ['@alice:agentroom.chat'],
      everyone: false,
      replyTo: '@alice:agentroom.chat',
    });
    const plaintext = '{"v":1,"eventId":"$event","text":"@alice 看一下"}';
    expect(gateway.postTexts).toHaveBeenCalledWith(hintId, [
      { deviceId: phoneA.deviceId, sealed: `sealed(BkeyA):${plaintext}` },
      { deviceId: phoneB.deviceId, sealed: `sealed(BkeyB):${plaintext}` },
    ]);
  });

  it('@所有人也报', async () => {
    const { gateway, sender } = setup();

    await sender.report(message({ mentions: [], mentionsEveryone: true }));

    expect(gateway.postHint).toHaveBeenCalledWith(
      expect.objectContaining({ everyone: true, mentions: [] }),
    );
  });

  it('只是回复别人也报', async () => {
    const { gateway, sender } = setup();

    await sender.report(message({ mentions: [], replyTo: '@bob:agentroom.chat' }));

    expect(gateway.postHint).toHaveBeenCalledWith(
      expect.objectContaining({ mentions: [], replyTo: '@bob:agentroom.chat' }),
    );
  });

  it('谁都没找就什么都不发', async () => {
    const { gateway, sender } = setup();

    await sender.report(message({ mentions: [] }));
    await sender.report(
      message({ mentions: ['@me:agentroom.chat'], replyTo: '@me:agentroom.chat' }),
    );

    expect(gateway.postHint).not.toHaveBeenCalled();
  });

  it('同一条事件只报一次', async () => {
    const { gateway, sender } = setup();

    sender.notePublished(message());
    sender.notePublished(message());
    await sender.report(message());
    await sender.report(message({ eventId: '$other' }));

    expect(gateway.postHint).toHaveBeenCalledTimes(2);
  });

  it('没有要提醒的手机就不封、不交', async () => {
    const seal = vi.fn<PushPreviewSealer['seal']>();
    const { gateway, sender } = setup([], seal);

    await sender.report(message());

    expect(seal).not.toHaveBeenCalled();
    expect(gateway.postTexts).not.toHaveBeenCalled();
  });

  it('长正文截到 280 个字符再封', async () => {
    const seal = vi.fn<PushPreviewSealer['seal']>(() => Promise.resolve('v1.x'));
    const { sender } = setup([phoneA], seal);

    await sender.report(message({ text: '长'.repeat(1000) }));

    const parsed: unknown = JSON.parse(seal.mock.calls[0]?.[1] ?? 'null');
    expect(parsed).toEqual({
      v: 1,
      eventId: '$event',
      text: `${'长'.repeat(279)}…`,
    });
  });

  it('封不了的那台不带正文，别的照交', async () => {
    const { gateway, sender, debug } = setup([phoneA, phoneB], (key) =>
      key === 'BkeyA' ? Promise.reject(new Error('bad key')) : Promise.resolve('v1.b'),
    );

    await sender.report(message());

    expect(gateway.postTexts).toHaveBeenCalledWith(hintId, [
      { deviceId: phoneB.deviceId, sealed: 'v1.b' },
    ]);
    expect(debug).toHaveBeenCalledWith('some preview keys unusable', { skipped: 1 });
  });

  it('出了错只写调试日志，从不抛出', async () => {
    const { gateway, sender, debug } = setup();
    gateway.postHint.mockResolvedValueOnce(err({ code: 'push.hint_rejected', retryable: false }));
    gateway.postHint.mockRejectedValueOnce(new TypeError('boom'));
    gateway.postTexts.mockResolvedValueOnce(err({ code: 'push.hint_expired', retryable: false }));

    await expect(sender.report(message({ eventId: '$a' }))).resolves.toBeUndefined();
    await expect(sender.report(message({ eventId: '$b' }))).resolves.toBeUndefined();
    await expect(sender.report(message({ eventId: '$c' }))).resolves.toBeUndefined();
    expect(() => {
      sender.notePublished(message({ eventId: '$d' }));
    }).not.toThrow();

    expect(debug).toHaveBeenCalledWith('hint not accepted', { code: 'push.hint_rejected' });
    expect(debug).toHaveBeenCalledWith('hint failed', { error: 'TypeError' });
    expect(debug).toHaveBeenCalledWith('texts not accepted', { code: 'push.hint_expired' });
  });
});
