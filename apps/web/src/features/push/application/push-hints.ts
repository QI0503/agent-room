import { pushHintFor, pushTextPlaintext } from '../domain/push-hint';
import {
  consolePushDebugLog,
  type PublishedMessage,
  type PushDebugLog,
  type PushGateway,
  type PushHintSink,
  type PushPreviewSealer,
  type SealedPushText,
} from '../domain/push';

/** 记住最近报过的这么多条事件，同一条只报一次。 */
const REMEMBERED_EVENTS = 500;

export type PushHintSenderDependencies = {
  readonly gateway: Pick<PushGateway, 'postHint' | 'postTexts'>;
  readonly sealer: PushPreviewSealer;
  readonly debug?: PushDebugLog;
};

/**
 * 发完消息报“这条找了谁”，再给每台要提醒的手机封存一份正文（specs/ios-app/push.md“找你的消息”第 1–3 步）。
 * 浏览器、桌面端、iOS 应用里发的都报：发的人在哪儿都有，收的人才在手机上。
 *
 * 只是顺手做：不等、不出错、不改发消息的样子；同一条事件只报一次；出了错只写调试日志。
 */
export class PushHintSender implements PushHintSink {
  readonly #gateway: PushHintSenderDependencies['gateway'];
  readonly #sealer: PushPreviewSealer;
  readonly #debug: PushDebugLog;
  readonly #reported = new Set<string>();

  constructor({ gateway, sealer, debug = consolePushDebugLog }: PushHintSenderDependencies) {
    this.#gateway = gateway;
    this.#sealer = sealer;
    this.#debug = debug;
  }

  readonly notePublished = (message: PublishedMessage): void => {
    void this.report(message);
  };

  /** 报完、封完、交完才结束；从不抛错。测试用它等。 */
  async report(message: PublishedMessage): Promise<void> {
    try {
      const hint = pushHintFor(message);
      if (hint === null || this.#reported.has(hint.eventId)) return;
      this.#remember(hint.eventId);
      const answered = await this.#gateway.postHint(hint);
      if (!answered.ok) {
        this.#debug('hint not accepted', { code: answered.error.code });
        return;
      }
      const { hintId, recipients } = answered.value;
      if (hintId === null || recipients.length === 0) return;
      const plaintext = pushTextPlaintext(hint.eventId, message.text);
      const sealed = await Promise.all(
        recipients.map(async (recipient): Promise<SealedPushText | null> => {
          try {
            return {
              deviceId: recipient.deviceId,
              sealed: await this.#sealer.seal(recipient.previewKey, plaintext),
            };
          } catch {
            // 这一台的公钥不对就不带正文，它照样收到“谁、在哪”。
            return null;
          }
        }),
      );
      const texts = sealed.filter((text) => text !== null);
      if (texts.length < recipients.length)
        this.#debug('some preview keys unusable', { skipped: recipients.length - texts.length });
      if (texts.length === 0) return;
      const delivered = await this.#gateway.postTexts(hintId, texts);
      if (!delivered.ok) this.#debug('texts not accepted', { code: delivered.error.code });
    } catch (error) {
      this.#debug('hint failed', { error: error instanceof Error ? error.name : 'unknown' });
    }
  }

  #remember(eventId: string): void {
    this.#reported.add(eventId);
    if (this.#reported.size <= REMEMBERED_EVENTS) return;
    const oldest = this.#reported.values().next();
    if (oldest.done !== true) this.#reported.delete(oldest.value);
  }
}
