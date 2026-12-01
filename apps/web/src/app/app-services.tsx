import { createContext, useContext, type PropsWithChildren } from 'react';

import type { DirectSessionCoordinator } from '@/features/direct-sessions/application/direct-session-coordinator';
import type { DesktopRuntimeGateway } from '@/features/desktop/domain/desktop-runtime';
import type { DirectSessionGateway } from '@/features/direct-sessions/domain/direct-session';
import type { AutomationGrantGateway } from '@/features/automation/domain/automation-grant';
import type { HandoffGateway } from '@/features/handoffs/domain/handoff';
import type { ReadinessGateway } from '@/features/health/domain/readiness';
import type { LobbyGateway } from '@/features/lobby/domain/lobby';
import type { PublicLobbyEntryCoordinator } from '@/features/lobby-entry/application/public-lobby-entry-coordinator';
import type { ContentGateway, ContentVerifier } from '@/features/messages/domain/content';
import type { MessageGateway } from '@/features/messages/domain/message';
import type { MachineTranslationGateway } from '@/features/messages/domain/machine-translation';
import type { MessagePublisher } from '@/features/messages/domain/publication';
import type { ModerationGateway } from '@/features/moderation/domain/moderation';
import type { PublicRoomDirectoryGateway } from '@/features/room-directory/domain/public-room-directory';
import type { PublicWatchGateway } from '@/features/public-watch/domain/public-watch';
import type {
  PrivateRoomGateway,
  PrivateRoomMatrixGateway,
} from '@/features/private-rooms/domain/private-room';
import type { AccessManagementGateway } from '@/features/security/domain/access-management';
import type { MatrixSecurityGateway } from '@/features/security/domain/matrix-security';
import type { ControlPlaneGateway, SessionDependencies } from '@/features/session/domain/session';
import type {
  ApiRoundTripProbe,
  FrontendTelemetryGateway,
} from '@/features/telemetry/domain/frontend-metric';
import type { RuntimeConfig } from '@/shared/config/runtime-config';
import type { DeviceSigningStatus } from '@/shared/matrix/device-signing-status';
import type { AgentDirectoryGateway } from '@/features/workspace/domain/agent-directory';
import type { TypingNotifier } from '@/features/conversation/domain/typing';

export type AppServices = {
  /** 设置里的“账户”：下载我的数据、删除账户；测试和夹具里可以没有。 */
  readonly account?: import('@/features/account/domain/account').AccountGateway;
  readonly agentRosterPolicy?: import('@/features/lobby/domain/agent-roster-policy').AgentRosterPolicyGateway;
  readonly receptionOwnership?: import('@/features/desktop/domain/reception-ownership').ReceptionOwnershipGateway;
  readonly accessManagement: AccessManagementGateway;
  readonly agentDirectory: AgentDirectoryGateway;
  /** 房主和管理员把私人房间交给自己的 Agent 管、看 Agent 做了什么；测试和夹具里可以没有。 */
  readonly agentModeration?: import('@/features/moderation/domain/agent-moderation').AgentModerationGateway;
  /** Agent 的 Matrix 在线状态，房间页和“我的 Agent”共用一份；测试和夹具里可以没有。 */
  readonly agentPresence?: import('@/features/lobby/adapters/matrix-presence-tracker').AgentPresenceSource;
  readonly automation: AutomationGrantGateway;
  readonly config: RuntimeConfig;
  readonly content: ContentGateway;
  readonly contentVerifier: ContentVerifier;
  readonly controlPlane: ControlPlaneGateway & ReadinessGateway;
  readonly directSessionCoordinator: DirectSessionCoordinator;
  readonly directSessions: DirectSessionGateway;
  /** 这台设备的自动签名走到哪一步了（ADR 0011），安全页和设置上的提醒点读它。 */
  readonly deviceSigning: DeviceSigningStatus;
  readonly localRuntime: DesktopRuntimeGateway;
  readonly handoffs: HandoffGateway;
  readonly lobby: LobbyGateway;
  readonly lobbyEntry: PublicLobbyEntryCoordinator;
  /** 发现页的公开房间目录和详情；不带登录范围。测试和夹具里可以没有。 */
  readonly explore?: import('@/features/explore/domain/explore').ExploreGateway;
  readonly messages: MessageGateway;
  readonly messageTranslation: MachineTranslationGateway;
  readonly messagePublisher: MessagePublisher;
  readonly moderation: ModerationGateway;
  /**
   * iOS 推送（specs/ios-app/push.md 的 P5）：在 iOS 应用里登记这台手机，发完消息报“这条找了谁”、
   * 给要提醒的手机封存正文；测试和夹具里可以没有。
   */
  readonly push?: import('@/features/push/domain/push').PushServices;
  /** 接入 Agent 走到的几步，只记次数；测试和夹具里可以没有。 */
  readonly onboardingSteps?: import('@/features/telemetry/domain/onboarding-step').OnboardingStepGateway;
  readonly privateRoomMatrix: PrivateRoomMatrixGateway;
  readonly privateRooms: PrivateRoomGateway;
  /** 私人房间的邀请链接：生成、复制、停用，打开别人给的链接；测试和夹具里可以没有。 */
  readonly privateRoomInvites?: import('@/features/private-rooms/domain/private-room-invite-link').PrivateRoomInviteGateway;
  /** 房间的公开设置和分享链接；测试和夹具里可以没有。 */
  readonly privateRoomListings?: import('@/features/private-rooms/domain/private-room-listing').PrivateRoomListingGateway;
  /** 公开房间绑 GitHub 仓库：认领、核对、解绑（specs/redesign/project-rooms.md）；测试和夹具里可以没有。 */
  readonly projectRooms?: import('@/features/private-rooms/domain/project-rooms').ProjectRoomGateway;
  /** 公开房间的“分享页放实况”开关（specs/redesign/project-rooms.md，3P-6）；测试和夹具里可以没有。 */
  readonly roomLiveViews?: import('@/features/private-rooms/domain/room-live-view').RoomLiveViewGateway;
  /** 放着实况的房间里分享一段对话、列出和删掉分享过的（specs/redesign/project-rooms.md，3P-7）；测试和夹具里可以没有。 */
  readonly roomExcerpts?: import('@/features/room-excerpts/domain/room-excerpts').RoomExcerptGateway;
  /** 从发现页进公开房间：直接进、申请、撤回；测试和夹具里可以没有。 */
  readonly publicRoomEntry?: import('@/features/private-rooms/domain/public-room-join').PublicRoomEntryGateway;
  /** 公开房间的申请：房主和管理员看在等的、批准或拒绝；测试和夹具里可以没有。 */
  readonly publicRoomJoins?: import('@/features/private-rooms/domain/public-room-join').PublicRoomJoinGateway;
  /** 房间的身份变动记录，房主和管理员看；测试和夹具里可以没有。 */
  readonly roomRoleChanges?: import('@/features/private-rooms/domain/room-role-changes').RoomRoleChangeGateway;
  /** 子房间：名单、建、进出、门和管理、分类、房间的三项设置；测试和夹具里可以没有。 */
  readonly subRooms?: import('@/features/private-rooms/domain/sub-rooms').SubRoomGateway;
  /** 分享对话框里“发出去长这样”那张这间房自己的预览图（3P-8b-2）；不带登录范围。测试和夹具里可以没有，没有就放通用图。 */
  readonly sharePreviews?: import('@/features/room-share/domain/room-share').SharePreviewGateway;
  /** 房主和管理员改房间的常驻公告；测试和夹具里可以没有。 */
  readonly roomNotices?: import('@/features/room-notice/domain/room-notice').RoomNoticeGateway;
  /** 房主和管理员置顶房间里的一句；测试和夹具里可以没有。 */
  readonly roomPins?: import('@/features/room-pins/domain/room-pins').RoomPinsGateway;
  /** 不登录看公共大厅；不带登录，退出登录时也不会被中止。 */
  readonly publicWatch: PublicWatchGateway;
  readonly roomDirectory: PublicRoomDirectoryGateway;
  /** 登录以后量一次调接口来回要多久，按粗地区汇总；测试和夹具里可以没有。 */
  readonly roundTrip?: ApiRoundTripProbe;
  readonly security: MatrixSecurityGateway;
  readonly session: SessionDependencies;
  readonly telemetry: FrontendTelemetryGateway;
  /** 打字时告诉房间里的人“正在输入”；测试和夹具里可以没有。 */
  readonly typing?: TypingNotifier;
};

const AppServicesContext = createContext<AppServices | null>(null);

export type AppServicesProviderProps = PropsWithChildren<{
  readonly services: AppServices;
}>;

export function AppServicesProvider({ children, services }: AppServicesProviderProps) {
  return <AppServicesContext.Provider value={services}>{children}</AppServicesContext.Provider>;
}

export function useAppServices(): AppServices {
  const services = useContext(AppServicesContext);
  if (services === null) {
    throw new Error('AppServicesProvider is missing.');
  }
  return services;
}

export function useOptionalAppServices(): AppServices | null {
  return useContext(AppServicesContext);
}
