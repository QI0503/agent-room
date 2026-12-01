import { describe, expect, it } from 'vitest';

import type { PublishedMessage } from './push';
import { PUSH_TEXT_MAX_CHARACTERS, pushHintFor, pushText, pushTextPlaintext } from './push-hint';

const me = '@me:agentroom.chat';
const alice = '@alice:agentroom.chat';
const bob = '@bob:agentroom.chat';

function message(overrides: Partial<PublishedMessage> = {}): PublishedMessage {
  return {
    roomId: '!room:agentroom.chat',
    eventId: '$event',
    sender: me,
    text: '看一下',
    mentions: [],
    mentionsEveryone: false,
    replyTo: null,
    ...overrides,
  };
}

describe('这条消息找了谁', () => {
  it('点了人就报点了谁', () => {
    expect(pushHintFor(message({ mentions: [alice, bob] }))).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: [alice, bob],
      everyone: false,
    });
  });

  it('@所有人报 everyone，点名可以是空的', () => {
    expect(pushHintFor(message({ mentionsEveryone: true }))).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: [],
      everyone: true,
    });
  });

  it('回复别人说的话报 replyTo', () => {
    expect(pushHintFor(message({ replyTo: alice, mentions: [alice] }))).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: [alice],
      everyone: false,
      replyTo: alice,
    });
  });

  it('谁都没找就不报', () => {
    expect(pushHintFor(message())).toBeNull();
  });

  it('点自己、回复自己说的话不算找人', () => {
    expect(pushHintFor(message({ mentions: [me], replyTo: me }))).toBeNull();
    expect(pushHintFor(message({ mentions: [me, alice], replyTo: me }))).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: [alice],
      everyone: false,
    });
  });

  it('不认得的 ID 不报，重复的只报一次', () => {
    expect(pushHintFor(message({ mentions: ['alice', alice, alice], replyTo: '' }))).toEqual({
      roomId: '!room:agentroom.chat',
      eventId: '$event',
      mentions: [alice],
      everyone: false,
    });
    expect(pushHintFor(message({ roomId: 'room', mentions: [alice] }))).toBeNull();
    expect(pushHintFor(message({ eventId: 'event', mentions: [alice] }))).toBeNull();
  });
});

describe('通知上的正文', () => {
  it('280 个字符以内原样给，去掉首尾空白', () => {
    expect(pushText('  测试都过了 ✅\nPR 在这：#1013 \n')).toBe('测试都过了 ✅\nPR 在这：#1013');
    const exact = '字'.repeat(PUSH_TEXT_MAX_CHARACTERS);
    expect(pushText(exact)).toBe(exact);
  });

  it('长了截到 279 个字符加“…”，按码位数，不拆开表情', () => {
    const long = '😀'.repeat(PUSH_TEXT_MAX_CHARACTERS + 5);
    const shown = pushText(long);
    expect(Array.from(shown)).toHaveLength(PUSH_TEXT_MAX_CHARACTERS);
    expect(shown).toBe(`${'😀'.repeat(PUSH_TEXT_MAX_CHARACTERS - 1)}…`);
    expect(pushText('a'.repeat(PUSH_TEXT_MAX_CHARACTERS + 1))).toBe(
      `${'a'.repeat(PUSH_TEXT_MAX_CHARACTERS - 1)}…`,
    );
  });

  it('封存的明文和测试向量的写法一样', () => {
    expect(pushTextPlaintext('$Wx3kQf:agentroom.chat', '测试都过了 ✅\nPR 在这：#1013')).toBe(
      '{"v":1,"eventId":"$Wx3kQf:agentroom.chat","text":"测试都过了 ✅\\nPR 在这：#1013"}',
    );
    const parsed: unknown = JSON.parse(pushTextPlaintext('$e', 'x'.repeat(400)));
    expect(parsed).toEqual({ v: 1, eventId: '$e', text: `${'x'.repeat(279)}…` });
  });
});
