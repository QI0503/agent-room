import type { Result } from '@/shared/result';

/**
 * iOS 推送的网页这一半（specs/ios-app/push.md 的 P5）：在 iOS 应用里登记这台手机，发完消息报“这条找了谁”，
 * 再给每台要提醒的手机封存一份正文。接口照设计的“接口”一节。
 */

/** 控制面推送接口出的错。`push.unavailable` 是部署没开推送（409）。 */
export type PushFailureCode =
  | 'push.unavailable'
  | 'push.hint_rejected'
  | 'push.hint_expired'
  | 'push.rate_limited'
  | 'push.session_required'
  | 'push.rejected'
  | 'push.invalid_response'
  | 'push.unreachable';

export type PushFailure = {
  readonly code: PushFailureCode;
  readonly retryable: boolean;
  /** 控制面回的 HTTP 状态，只写进调试日志。 */
  readonly status?: number;
};

/** 苹果的两个推送环境：Xcode 直接装的调试版用沙盒，TestFlight 和 App Store 的用正式环境。 */
export type ApnsEnvironment = 'production' | 'sandbox';

/** `PUT /push/devices/{installationId}` 的正文。 */
export type PushDevice = {
  readonly platform: 'ios';
  readonly appId: string;
  readonly apnsEnvironment: ApnsEnvironment;
  /** 十六进制，64 到 200 个字符。 */
  readonly apnsToken: string;
  /** base64url（不带 `=`）的 65 字节未压缩 P-256 公钥，私钥只在手机的钥匙串里。 */
  readonly previewKey: string;
  readonly locale: string;
  readonly deviceName: string;
};

/** `POST /push/hints` 的正文：这条消息点了谁、回复谁、是不是 @所有人。 */
export type PushHintRequest = {
  /** Matrix 房间 ID。 */
  readonly roomId: string;
  /** Matrix 事件 ID。 */
  readonly eventId: string;
  readonly mentions: readonly string[];
  readonly everyone: boolean;
  /** 回复的那句是谁说的；拿不到就不带这一项。 */
  readonly replyTo?: string;
};

export type PushHintRecipient = { readonly deviceId: string; readonly previewKey: string };

export type PushHint = {
  /** 没有要封存正文的手机时为空。 */
  readonly hintId: string | null;
  /** 要给它封存正文的手机，最多 50 台；空的就不用再做什么。 */
  readonly recipients: readonly PushHintRecipient[];
};

export type SealedPushText = { readonly deviceId: string; readonly sealed: string };

export type PushGateway = {
  config(): Promise<Result<{ readonly available: boolean }, PushFailure>>;
  putDevice(
    installationId: string,
    device: PushDevice,
  ): Promise<Result<{ readonly deviceId: string }, PushFailure>>;
  removeDevice(installationId: string, signal?: AbortSignal): Promise<Result<void, PushFailure>>;
  postHint(hint: PushHintRequest): Promise<Result<PushHint, PushFailure>>;
  postTexts(hintId: string, texts: readonly SealedPushText[]): Promise<Result<void, PushFailure>>;
};

/** 外壳对 `{ type: 'push.register' }` 的回答（`NativeBridge.js`）。 */
export type NativePushRegistration =
  | ({ readonly status: 'ready'; readonly installationId: string } & Omit<PushDevice, 'platform'>)
  | { readonly status: 'denied' }
  | { readonly status: 'unavailable'; readonly reason?: string };

export type NativePushFailure = 'bridge_failed' | 'invalid_reply';

/** iOS 外壳的推送入口；不在 iOS 应用里（或外壳不认 `push`）时没有。 */
export type NativePushBridge = {
  register(): Promise<Result<NativePushRegistration, NativePushFailure>>;
  /** 令牌变了外壳在页面上发 `agentroom:push-changed`。 */
  onChanged(listener: () => void): () => void;
};

/** 推送预览封存 v1：给一台手机的公钥封存一段明文。 */
export type PushPreviewSealer = {
  seal(previewKey: string, plaintext: string): Promise<string>;
};

/** 只写调试日志：推送的事出错不报给人，也不挡发消息、退出登录。 */
export type PushDebugLog = (message: string, details?: Readonly<Record<string, unknown>>) => void;

export const consolePushDebugLog: PushDebugLog = (message, details) => {
  console.debug(`[push] ${message}`, details ?? {});
};

/** 一条发出去的聊天，交给“找你”的提示（设计“找你的消息”第 1 步）。 */
export type PublishedMessage = {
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
  /** 回复的那句是谁说的（Matrix ID）；不是回复、拿不到是 null。 */
  readonly replyTo: string | null;
};

export type PushRegistrationControl = {
  /** 登录的账户变了；null 是没登录。 */
  setAccount(account: string | null): void;
  /** 听外壳的 `agentroom:push-changed`，令牌变了重新登记；返回停止听的函数。 */
  watchChanges(): () => void;
  /** 退出登录以前尽力删掉这台手机的登记，最多等一小会，不出错。 */
  beforeSignOut(): Promise<void>;
};

export type PushHintSink = {
  /** 发完一条消息以后调；不等、不出错，同一条事件只报一次。 */
  readonly notePublished: (message: PublishedMessage) => void;
};

export type PushServices = {
  readonly registration: PushRegistrationControl;
  readonly hints: PushHintSink;
};
