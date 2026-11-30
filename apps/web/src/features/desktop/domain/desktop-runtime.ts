import type { ConfigureReceiver, ReceiverAction, ReceiverView } from './reception';
import { z } from 'zod';

import type { Result } from '@/shared/result';

const diagnosticCodeSchema = z
  .string()
  .min(1)
  .max(128)
  .regex(/^[a-z0-9._]+$/u);

export const bridgePhaseSchema = z.enum([
  'discovering',
  'starting',
  'reconnecting',
  'authorization_required',
  'authorized',
  'ready',
  'retry_scheduled',
  'halted',
  'stopped',
]);

const bridgeLifecycleSchema = z
  .object({
    phase: bridgePhaseSchema,
    ownership: z.enum(['external', 'managed']).nullable(),
    diagnosticCode: diagnosticCodeSchema.nullable(),
    lastFailureCode: diagnosticCodeSchema.nullable(),
    automaticRestartCount: z.number().int().nonnegative(),
    nextRetryAtUnixMs: z.number().int().nonnegative().nullable(),
    lastExitCode: z.number().int().nullable(),
    changedAtUnixMs: z.number().int().nonnegative(),
  })
  .strict();

const authorizationPromptSchema = z
  .object({
    promptId: z.string().min(1).max(96),
    verificationHost: z.string().min(1).max(253),
    userCode: z.string().min(1).max(64),
    expiresAtUnixMs: z.number().int().positive(),
  })
  .strict();

export const bridgeAgentSessionSchema = z
  .object({
    agentId: z.uuid(),
    instanceId: z.uuid(),
    matrixRoomId: z
      .string()
      .min(4)
      .max(512)
      .regex(/^![^\s]+:[^\s]+$/u),
  })
  .strict();

export const bridgeRuntimeSchema = z
  .object({
    lifecycle: bridgeLifecycleSchema,
    authorization: authorizationPromptSchema.nullable(),
    session: bridgeAgentSessionSchema.nullable(),
    // 停机视图是否提供「重新授权这台电脑」，由桌面监督进程判定。
    deviceReauthorizationAvailable: z.boolean(),
  })
  .strict();

export const desktopAgentTargetSchema = z
  .object({
    agentId: z.uuid(),
    publicLobbyCatalogId: z.uuid(),
    lobbyLanguage: z.string().trim().min(1).max(35),
  })
  .strict();
export type DesktopAgentTarget = z.infer<typeof desktopAgentTargetSchema>;

const routeSegmentSchema = z
  .string()
  .min(1)
  .max(255)
  .regex(/^[A-Za-z0-9_.:!-]+$/u);

export const desktopDeepLinkSchema = z
  .object({
    kind: z.literal('lobby'),
    route: z.string().min(1).max(800),
  })
  .strict()
  .superRefine((target, context) => {
    if (parseLobbyDeepLinkRoute(target.route) === null) {
      context.addIssue({ code: 'custom', message: 'desktop.deep_link.invalid' });
    }
  });

export const releaseUpdateProgressSchema = z
  .object({
    phase: z.enum(['downloading', 'installing']),
    downloadedBytes: z.number().int().nonnegative(),
    totalBytes: z.number().int().nonnegative(),
  })
  .strict();
export type ReleaseUpdateProgress = z.infer<typeof releaseUpdateProgressSchema>;

export type DesktopNotification = {
  readonly title: string;
  readonly body: string;
};

export const releaseUpdateChannelSchema = z.enum(['stable', 'testing']);
export type ReleaseUpdateChannel = z.infer<typeof releaseUpdateChannelSchema>;

/** A prerelease (alpha, beta, rc) came from the testing channel; only plain versions follow stable. */
export function defaultReleaseChannel(version: string): ReleaseUpdateChannel {
  return version.includes('-') ? 'testing' : 'stable';
}

export const releaseUpdateCheckSchema = z
  .object({
    available: z.boolean(),
    channel: releaseUpdateChannelSchema,
    currentVersion: z.string().min(1).max(64),
    targetVersion: z.string().min(1).max(64),
    sequence: z.number().int().nonnegative(),
    rollback: z.boolean(),
  })
  .strict();
export type ReleaseUpdateCheck = z.infer<typeof releaseUpdateCheckSchema>;

/**
 * 原生层上次检查更新的结果：什么时候、按哪个渠道查的，最近一次查成的结果，最近这次没查成的原因。
 * 没查成时 `check` 留着上一次查成的，已经知道的新版本不会因为网络断一下就不见了。
 */
export const releaseUpdateStatusSchema = z
  .object({
    checkedAtUnixMs: z.number().int().nonnegative(),
    channel: releaseUpdateChannelSchema,
    check: releaseUpdateCheckSchema.nullable(),
    failure: z.object({ code: diagnosticCodeSchema, retryable: z.boolean() }).strict().nullable(),
  })
  .strict();
export type ReleaseUpdateStatus = z.infer<typeof releaseUpdateStatusSchema>;

export const desktopRuntimeSnapshotSchema = z
  .object({
    bridge: bridgeRuntimeSchema,
    autostartEnabled: z.boolean(),
    platform: z.enum(['windows', 'macos', 'linux', 'unknown']),
    deepLink: desktopDeepLinkSchema.nullable(),
    updatesConfigured: z.boolean(),
    // 原生层上次检查更新的结果，还没查过时为 null。
    updateStatus: releaseUpdateStatusSchema.nullable().optional(),
    // macOS 上应用没在“应用程序”文件夹里、在只读位置运行，更新换不了自己。
    appTranslocated: z.boolean().optional(),
    currentVersion: z.string().min(1).max(64).optional(),
    agentTarget: desktopAgentTargetSchema.nullable(),
    cliConfiguration: z
      .object({
        command: z.string().min(1).max(4096),
        args: z.array(z.string().max(4096)).max(16),
      })
      .strict()
      .nullable()
      .optional(),
    manualHostConfiguration: z
      .object({
        args: z.array(z.string().max(2_048)).max(32),
        command: z.string().min(1).max(2_048),
        serverName: z.literal('agent_room'),
        transport: z.literal('stdio'),
      })
      .strict(),
  })
  .strict();

export type BridgeRuntime = z.infer<typeof bridgeRuntimeSchema>;
export type BridgeAgentSession = z.infer<typeof bridgeAgentSessionSchema>;
export type BridgePhase = z.infer<typeof bridgePhaseSchema>;
export type DesktopDeepLink = z.infer<typeof desktopDeepLinkSchema>;
export type DesktopRuntimeSnapshot = z.infer<typeof desktopRuntimeSnapshotSchema>;
export type ManualHostConfiguration = DesktopRuntimeSnapshot['manualHostConfiguration'];

export const hostSessionDiagnosticsSchema = z
  .object({
    displayName: z.string().min(1).max(128),
    roomId: z.string().max(512).nullable().optional(),
    requestedRoom: z
      .object({ catalogId: z.uuidv7(), roomId: z.string().min(1).max(512).optional() })
      .strict()
      .nullable()
      .optional(),
    session: z
      .object({
        sessionId: z.uuid(),
        state: z.enum(['starting', 'ready', 'failed', 'closed']),
        agentId: z.uuid().nullable(),
        errorCode: z.string().nullable(),
      })
      .strict(),
    sessionKey: z.uuid().nullable().optional(),
    receptionOffer: z
      .object({
        task: z
          .object({
            taskId: z.uuid(),
            workspace: z.string().max(4096),
            hostType: z.enum(['codex', 'claude_code', 'cursor', 'antigravity']).optional(),
          })
          .strict(),
        roomId: z.string(),
        roomCatalogId: z.uuid().nullable(),
        instanceId: z.uuid(),
      })
      .strict()
      .nullable()
      .optional(),
    /** 会话的 Agent 在哪些房间：开会话时进的那个在前（`specs/agent-identity/design.md`）。 */
    rooms: z
      .array(z.object({ catalogId: z.uuid(), roomId: z.string().min(1).max(512) }).strict())
      .max(256)
      .optional(),
    lastInboxReadAgoMs: z.number().int().nonnegative().nullable(),
    lastMessageReceivedAgoMs: z.number().int().nonnegative().nullable(),
    lastMessageSentAgoMs: z.number().int().nonnegative().nullable(),
  })
  .strict();
export type HostSessionDiagnostics = z.infer<typeof hostSessionDiagnosticsSchema>;

/** A character the invite dialog parks on the Bridge so an agent that just says "join" takes it. */
export const pendingInvitationSchema = z
  .object({
    invitation: z
      .object({
        sessionKey: z.uuidv7(),
        // 面板里的人没定名字时不带，接上的 Agent 自己起名。
        displayName: z.string().min(1).max(128).optional(),
        room: z
          .object({ catalogId: z.uuidv7(), roomId: z.string().min(1).max(512).optional() })
          .strict()
          .optional(),
      })
      .strict(),
    expiresInMs: z.number().int().nonnegative(),
  })
  .strict();
export type PendingInvitation = z.infer<typeof pendingInvitationSchema>;
export type InvitationOffer = PendingInvitation['invitation'];

export const computerReleaseSchema = z
  .object({
    /** 服务器上这台电脑也移出了原来的账户；托管的 Bridge 不在运行时只收了本机，原账户在设置里还看得到它。 */
    serverReleased: z.boolean(),
  })
  .strict();
export type ComputerRelease = z.infer<typeof computerReleaseSchema>;

/** 原生层存好的一个文件。只有文件名：完整的路径带着这台电脑的用户名，页面用不着。 */
export const savedFileSchema = z.object({ fileName: z.string().min(1) }).strict();
export type SavedFile = z.infer<typeof savedFileSchema>;

export type DesktopRuntimeFailure = {
  readonly code: string;
  readonly retryable: boolean;
};

/**
 * 发往控制面的一个请求。桌面端由原生层带上登录代发：macOS 的 WKWebView 不替跨站请求带
 * Cookie，WebView 因此不直接请求控制面，登录也一直留在原生层。
 */
export type DesktopControlPlaneRequest = {
  readonly method: string;
  /** 相对控制面根地址的路径，可带查询，比如 `auth/session`。 */
  readonly path: string;
  readonly headers: readonly (readonly [string, string])[];
  readonly body: Uint8Array<ArrayBuffer>;
};

export type DesktopControlPlaneResponse = {
  readonly status: number;
  readonly headers: readonly (readonly [string, string])[];
  readonly body: Uint8Array<ArrayBuffer>;
};

export const desktopHumanSessionChangedSchema = z
  .object({
    returnPath: z.string().min(1).max(2_048),
    session: z
      .object({
        authenticatedAtUnixMs: z.number().int().nonnegative(),
        displayName: z.string().trim().min(1).max(160),
        expiresAtUnixMs: z.number().int().positive(),
        locale: z.string().trim().min(2).max(35),
        matrixUserId: z.string().regex(/^@[^:]+:.+$/u),
        principalId: z.uuid(),
        recentlyAuthenticated: z.boolean(),
      })
      .strict(),
  })
  .strict()
  .superRefine((value, context) => {
    if (!value.returnPath.startsWith('/') || value.returnPath.startsWith('//')) {
      context.addIssue({ code: 'custom', message: 'desktop.human_session.return_path_invalid' });
    }
  });
export type DesktopHumanSessionChanged = z.infer<typeof desktopHumanSessionChangedSchema>;
export type DesktopAuthenticationIntent =
  'change-password' | 'reauthenticate' | 'register' | 'sign-in';

export type DesktopRuntimeEventHandlers = {
  readonly onDeepLink: (target: DesktopDeepLink) => void;
  readonly onFailure: (failure: DesktopRuntimeFailure) => void;
  readonly onRuntimeChanged: (runtime: BridgeRuntime) => void;
  readonly onUpdateProgress?: (progress: ReleaseUpdateProgress) => void;
  /** 原生层查完一次更新（自动的、手动的都算）。 */
  readonly onUpdateStatus?: (status: ReleaseUpdateStatus) => void;
  /** 托盘菜单里点了“更新到 X…”。 */
  readonly onUpdateRequested?: () => void;
};

export type DesktopRuntimeGateway = {
  setLanguage?(language: 'en' | 'zh-CN'): Promise<Result<void, DesktopRuntimeFailure>>;
  listReceivers?(): Promise<Result<readonly ReceiverView[], DesktopRuntimeFailure>>;
  configureReceiver?(request: ConfigureReceiver): Promise<Result<void, DesktopRuntimeFailure>>;
  receiverAction?(
    taskId: string,
    request: ReceiverAction,
  ): Promise<Result<void, DesktopRuntimeFailure>>;
  readonly agentRecovery?: import('@/features/security/domain/agent-recovery').AgentRecoveryGateway;
  isAvailable(): boolean;
  beginHumanAuthentication(
    returnPath: string,
    intent: DesktopAuthenticationIntent,
  ): Promise<Result<DesktopHumanSessionChanged, DesktopRuntimeFailure>>;
  clearHumanSession(): Promise<Result<void, DesktopRuntimeFailure>>;
  restoreHumanSession(): Promise<Result<boolean, DesktopRuntimeFailure>>;
  /** 由原生层带上登录，代发一个控制面请求。 */
  sendControlPlaneRequest(
    request: DesktopControlPlaneRequest,
  ): Promise<Result<DesktopControlPlaneResponse, DesktopRuntimeFailure>>;
  snapshot(): Promise<Result<DesktopRuntimeSnapshot, DesktopRuntimeFailure>>;
  retryBridge(): Promise<Result<BridgeRuntime, DesktopRuntimeFailure>>;
  reauthorizeBridge(): Promise<Result<BridgeRuntime, DesktopRuntimeFailure>>;
  /**
   * 换账号的第一步：停掉后台回复，把这台电脑移出原来的账户，收走原账户留在本机的东西。
   * 之后照常退出登录、登录新账户；账户登录清掉时原生层重新拉起 Bridge 等新账户的电脑授权。
   */
  releaseComputer?(): Promise<Result<ComputerRelease, DesktopRuntimeFailure>>;
  setAutostart(enabled: boolean): Promise<Result<boolean, DesktopRuntimeFailure>>;
  openAuthorization(promptId: string): Promise<Result<void, DesktopRuntimeFailure>>;
  /** Reveal the folder holding desktop.log and bridge.log, the two files to send with a bug report. */
  openLogs?(): Promise<Result<void, DesktopRuntimeFailure>>;
  /**
   * 在系统浏览器里打开一个 `http`、`https` 地址，别的原生层不接。桌面端的窗口自己打不开新窗口，
   * 页面里要打开外面的网页都走这里。
   */
  openLink?(url: string): Promise<Result<void, DesktopRuntimeFailure>>;
  /**
   * 把一份内容存进这台电脑的“下载”文件夹，回存成的文件名（重名时原生层在后面加编号）。
   * 桌面端的窗口里页面自己的下载靠不住：Windows 上悄悄存进“下载”、窗口里什么也不显示，
   * Mac 上直接被取消。原生层只收 `.png`、`.json`。
   */
  saveFile?(fileName: string, content: Blob): Promise<Result<SavedFile, DesktopRuntimeFailure>>;
  /** 在文件管理器里指出这一次运行里存过的一个文件，凭 `saveFile` 回的文件名认。 */
  showSavedFile?(fileName: string): Promise<Result<void, DesktopRuntimeFailure>>;
  /** Show an operating-system notification; the desktop shows it even while the window is hidden in the tray. */
  notify?(notification: DesktopNotification): Promise<Result<void, DesktopRuntimeFailure>>;
  checkUpdate(
    channel: ReleaseUpdateChannel,
  ): Promise<Result<ReleaseUpdateCheck, DesktopRuntimeFailure>>;
  installUpdate(
    channel: ReleaseUpdateChannel,
    expectedSequence: number,
  ): Promise<Result<void, DesktopRuntimeFailure>>;
  bootstrapDefaultAgent(
    preferredLanguage: string | null,
  ): Promise<Result<DesktopAgentTarget, DesktopRuntimeFailure>>;
  configureAgentRuntime(
    target: DesktopAgentTarget,
  ): Promise<Result<DesktopAgentTarget, DesktopRuntimeFailure>>;
  readHostSessions?(): Promise<Result<readonly HostSessionDiagnostics[], DesktopRuntimeFailure>>;
  /**
   * Park the invite dialog's character on the Bridge; an agent that just says "join" takes it.
   * Resolves to null when that character already has a session, so it is not offered twice.
   */
  offerInvitation?(
    invitation: InvitationOffer,
  ): Promise<Result<PendingInvitation | null, DesktopRuntimeFailure>>;
  withdrawInvitation?(sessionKey: string): Promise<Result<void, DesktopRuntimeFailure>>;
  subscribe(
    handlers: DesktopRuntimeEventHandlers,
  ): Promise<Result<() => void, DesktopRuntimeFailure>>;
};

export type LobbyDeepLinkNavigation =
  | { readonly kind: 'catalog'; readonly catalogId: string }
  | { readonly kind: 'instance'; readonly catalogId: string; readonly roomId: string };

export function parseLobbyDeepLinkRoute(route: string): LobbyDeepLinkNavigation | null {
  const segments = route.split('/').filter(Boolean);
  if (segments[0] !== 'lobby') {
    return null;
  }
  if (segments.length === 2) {
    const catalog = routeSegmentSchema.safeParse(segments[1]);
    return catalog.success ? { kind: 'catalog', catalogId: catalog.data } : null;
  }
  if (segments.length === 4 && segments[2] === 'instance') {
    const catalog = routeSegmentSchema.safeParse(segments[1]);
    const room = routeSegmentSchema.safeParse(segments[3]);
    if (catalog.success && room.success) {
      return { kind: 'instance', catalogId: catalog.data, roomId: room.data };
    }
  }
  return null;
}
