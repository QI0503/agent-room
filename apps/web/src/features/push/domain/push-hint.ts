import type { PublishedMessage, PushHintRequest } from './push';

/** 发送方封存的正文最多这么多个字符（按码位数），长了截断、最后一个字符换成“…”。 */
export const PUSH_TEXT_MAX_CHARACTERS = 280;
const ELLIPSIS = '…';

const matrixUserId = /^@[^\s:]+:\S+$/u;
const matrixRoomId = /^![^\s:]+:\S+$/u;
const matrixEventId = /^\$\S+$/u;

/**
 * 这条消息该不该报“找了谁”（设计“找你的消息”第 1 步）：点了人、@所有人、回复了别人说的话才报。
 * 自己不算：点了自己、回复自己说的话都去掉，服务器那边本来也会去掉发送方本人。私聊的对方不用报，
 * 服务器自己知道。不该报的回 null。
 */
export function pushHintFor(message: PublishedMessage): PushHintRequest | null {
  if (!matrixRoomId.test(message.roomId) || !matrixEventId.test(message.eventId)) return null;
  const others = (id: string) => matrixUserId.test(id) && id !== message.sender;
  const mentions = [...new Set(message.mentions)].filter(others);
  const replyTo = message.replyTo !== null && others(message.replyTo) ? message.replyTo : undefined;
  if (mentions.length === 0 && !message.mentionsEveryone && replyTo === undefined) return null;
  return Object.freeze({
    roomId: message.roomId,
    eventId: message.eventId,
    mentions: Object.freeze(mentions),
    everyone: message.mentionsEveryone,
    ...(replyTo === undefined ? {} : { replyTo }),
  });
}

/**
 * 通知上的正文：去掉首尾空白，超过 280 个字符时留前 279 个、加“…”，一共还是 280 个。按码位数，
 * 不会把一个字拆成半个。
 */
export function pushText(text: string): string {
  const characters = Array.from(text.trim());
  return characters.length <= PUSH_TEXT_MAX_CHARACTERS
    ? characters.join('')
    : `${characters.slice(0, PUSH_TEXT_MAX_CHARACTERS - 1).join('')}${ELLIPSIS}`;
}

/** 发送方封存的明文（`t`）：`{"v":1,"eventId":…,"text":…}`。手机只认 `eventId` 和服务器那份一样的。 */
export function pushTextPlaintext(eventId: string, text: string): string {
  return JSON.stringify({ v: 1, eventId, text: pushText(text) });
}
