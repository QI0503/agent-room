/**
 * 一条聊天发出去了（拿到了 Matrix 事件 ID）。发完以后交给观察者，比如推送的“找你”提示
 * （specs/ios-app/push.md“找你的消息”）。同一条只交一次。
 */
export type PublishedConversation = {
  /** Matrix 房间 ID。 */
  readonly roomId: string;
  /** Matrix 事件 ID。 */
  readonly eventId: string;
  /** 发的人的 Matrix ID；拿不到是 null。 */
  readonly sender: string | null;
  /** 聊天的正文；只有附件时是附件名。 */
  readonly text: string;
  readonly mentions: readonly string[];
  readonly mentionsEveryone: boolean;
  /** 回复的那句是谁说的（Matrix ID）；不是回复是 null。 */
  readonly replyTo: string | null;
};

/** 观察者不该出错、也不该让发消息等它；出了错发消息那边当没发生。 */
export type PublicationObserver = (published: PublishedConversation) => void;
