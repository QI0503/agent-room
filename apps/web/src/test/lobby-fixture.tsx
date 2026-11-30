import { createRoot, type Root } from 'react-dom/client';
import { useState, type ReactNode } from 'react';
import { I18nextProvider } from 'react-i18next';
import { ToastStack } from '@agent-room/ui-system';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
  useRouterState,
} from '@tanstack/react-router';
import { PersonalWorkspaceStore } from '@/features/personal-workspace/application/personal-workspace-store';
import { BrowserWorkspaceCache } from '@/features/personal-workspace/adapters/browser-workspace-cache';
import {
  changeWorkspace,
  emptyWorkspace,
  type WorkspaceDocument,
} from '@/features/personal-workspace/domain/workspace-document';
import { PersonalWorkspaceProvider } from '@/features/personal-workspace/ui/personal-workspace-provider';
import { InboxStore } from '@/features/inbox/application/inbox-store';
import { InboxProvider } from '@/features/inbox/ui/inbox-provider';
import { InboxPage } from '@/features/inbox/ui/inbox-page';
import { conversationFixture } from '@/features/conversation/testing/conversation-fixture';

import '@agent-room/ui-system/styles.css';
import '@/app/styles.css';

import { AppServicesProvider, type AppServices } from '@/app/app-services';
import type {
  AutomationGrant,
  AutomationGrantGateway,
} from '@/features/automation/domain/automation-grant';
import { ControlPlaneClient } from '@/features/session/adapters/control-plane-client';
import { ControlPlaneSharePreviewClient } from '@/features/room-share/adapters/control-plane-share-preview-client';
import { DirectSessionCoordinator } from '@/features/direct-sessions/application/direct-session-coordinator';
import { DesktopRuntimeProvider } from '@/features/desktop/ui/desktop-runtime-provider';
import { TauriDesktopRuntimeGateway } from '@/features/desktop/adapters/tauri-desktop-runtime-gateway';
import type {
  DirectAgent,
  DirectSession,
  DirectSessionGateway,
  DirectSessionMatrixGateway,
} from '@/features/direct-sessions/domain/direct-session';
import type {
  HandoffApprovalRequest,
  HandoffGateway,
  HandoffSnapshot,
  HandoffTarget,
} from '@/features/handoffs/domain/handoff';
import {
  acceptedHandoffFixture,
  handoffSnapshotFixture,
  handoffTargetFixture,
} from '@/features/handoffs/testing/handoff-fixtures';
import type {
  LobbyAgent,
  LobbyAgentStatus,
  LobbyGateway,
  LobbyRoom,
} from '@/features/lobby/domain/lobby';
import type { LobbyFixtureControls } from './lobby-fixture-controls';
import { AgentOwnerStore } from '@/features/lobby/application/agent-owner-store';
import { NetworkAgentLabelStore } from '@/features/lobby/application/network-agent-label-store';
import type { ReceptionRecord } from '@/features/desktop/domain/reception-ownership';
import type { AgentOwnerRecord } from '@/features/lobby/domain/agent-owners';
import { roomHumans } from '@/features/lobby/domain/room-participants';
import { projectLobbyScene } from '@/features/lobby/domain/scene-projection';
import {
  isRoomPageLayout,
  type RoomPageLayout,
  isRoomPanelView,
  type RoomPageView,
} from '@/features/lobby/domain/workspace-view';
import {
  rememberRoomPageLayout,
  rememberedRoomPageLayout,
  resolveRoomPageLayout,
} from '@/features/lobby/application/room-page-layout';
import { AgentOwnersProvider } from '@/features/lobby/ui/agent-owners';
import { NetworkAgentLabelsProvider } from '@/features/lobby/ui/network-agent-labels';
import { LobbyPage } from '@/features/lobby/ui/lobby-page';
import { PublicLobbyEntryCoordinator } from '@/features/lobby-entry/application/public-lobby-entry-coordinator';
import type { ContentGateway, ContentVerifier } from '@/features/messages/domain/content';
import type {
  MessageGateway,
  RoomMessageSignal,
  RoomStateLine,
} from '@/features/messages/domain/message';
import type {
  MessagePublicationRequest,
  MessagePublisher,
  PublicationProgressStage,
} from '@/features/messages/domain/publication';
import type {
  AgentModerationGateway,
  AgentModerationLedger,
  RoomModerationGrant,
} from '@/features/moderation/domain/agent-moderation';
import type {
  ModerationAction,
  ModerationCase,
  ModerationGateway,
} from '@/features/moderation/domain/moderation';
import {
  permissions,
  privateRoomCapabilities,
  type JoinCode,
  type PrivateRoom,
  type PrivateRoomAgentKnock,
  type PrivateRoomAgentMember,
  type PrivateRoomFailure,
  type PrivateRoomGateway,
  type PrivateRoomMatrixGateway,
  type PrivateRoomMember,
  type PrivateRoomOrigin,
  type PrivateRoomPerson,
} from '@/features/private-rooms/domain/private-room';
import { PrivateRoomAgentKnockToasts } from '@/features/private-rooms/ui/private-room-agent-knocks';
import {
  DEFAULT_INVITE_PERMISSIONS,
  type PrivateRoomInviteGateway,
  type PrivateRoomInviteLink,
} from '@/features/private-rooms/domain/private-room-invite-link';
import type {
  PrivateRoomListing,
  PrivateRoomListingGateway,
} from '@/features/private-rooms/domain/private-room-listing';
import type {
  ProjectRoomGateway,
  RepositoryClaim,
  RoomRepositoryBinding,
} from '@/features/private-rooms/domain/project-rooms';
import type {
  LiveViewCondition,
  RoomLiveView,
  RoomLiveViewGateway,
} from '@/features/private-rooms/domain/room-live-view';
import {
  EXCERPT_MAX_MESSAGES,
  type RoomExcerpt,
  type RoomExcerptGateway,
} from '@/features/room-excerpts/domain/room-excerpts';
import { conversationMessages } from '@/features/conversation/domain/conversation';
import type { RoomNoticeGateway } from '@/features/room-notice/domain/room-notice';
import { ROOM_PINS_MAX, type RoomPinsGateway } from '@/features/room-pins/domain/room-pins';
import type {
  PendingJoinRequest,
  PublicRoomJoinGateway,
} from '@/features/private-rooms/domain/public-room-join';
import type {
  RoomRoleChange,
  RoomRoleChangeGateway,
  RoomStanding,
} from '@/features/private-rooms/domain/room-role-changes';
import type {
  CreateSubRoomInput,
  ReviseSubRoomInput,
  SubRoom,
  SubRoomCategory,
  SubRoomGateway,
  SubRoomList,
  SubRoomPolicy,
} from '@/features/private-rooms/domain/sub-rooms';
import { AccountPreferencesStore } from '@/features/preferences/application/account-preferences-store';
import type { AccountPreferencesGateway } from '@/features/preferences/domain/account-preferences-gateway';
import { AccountPreferencesProvider } from '@/features/preferences/ui/account-preferences-provider';
import type { AccessManagementGateway } from '@/features/security/domain/access-management';
import type { MatrixSecurityGateway } from '@/features/security/domain/matrix-security';
import type { OwnedAgent } from '@/features/workspace/domain/agent-directory';
import { i18n, initializeI18n } from '@/shared/i18n/i18n';
import { DeviceSigningStatus } from '@/shared/matrix/device-signing-status';
import { err, ok, type Result } from '@/shared/result';
import { rememberAgentRunFolding } from '@/features/conversation/application/agent-run-folding';
import { remotePromptInjectionFixture } from '@/test/fixtures/remote-prompt-injection';
import { ApplicationFeaturesFixture } from './application-features-fixture';

const requestedCount = Number(new URLSearchParams(window.location.search).get('agents') ?? 24);
// `?agents=0` 是一间还没有 Agent 的房间；别的个数从 6 起。
const fixtureAgentCount =
  requestedCount === 0 ||
  (Number.isSafeInteger(requestedCount) && requestedCount >= 6 && requestedCount <= 1000)
    ? requestedCount
    : 24;
// `?private` 把夹具房间当成你是房主的私人房间：房间设置里有“成员”和“Agent 进门”。
const privateFixture = new URLSearchParams(window.location.search).has('private');
// `?cards`：Agent 都写名片，在不在线看 Matrix 的在线状态：依次是在等消息、下次运行时读、离线。
const cardFixture = new URLSearchParams(window.location.search).has('cards');
// `?private&knock` 里一个网络 Agent（Sol）拿房间号在敲门，房间页的提示栈和接入对话框都能放它进来。
const knockFixture = privateFixture && new URLSearchParams(window.location.search).has('knock');
/** 私人房间交给了 Agent 管：一份在用的授权、它照规则禁言了一个人（`?private&agentGrant`）。 */
const agentGrantFixture =
  privateFixture && new URLSearchParams(window.location.search).has('agentGrant');
// `?private&code` 里房间已经有口令，管理者看得到；`?private&code=hidden` 的口令是能再看之前生成的，看不到。
const codeFixture = privateFixture ? new URLSearchParams(window.location.search).get('code') : null;
// `?private&origin=local` 是本机 Agent 替你建的私人房间，房主还是你；`?private&origin=network` 是网络 Agent
// 建的：房主是它，你是它邀请来的，能查看、发言和自动发言、不能管理，房间顶上、设置里都说服务器能读到。
const originFixture = privateFixture
  ? new URLSearchParams(window.location.search).get('origin')
  : null;
// `?private&archived` 是归档了的私人房间：之前的消息照样看，谁都不能再说话，也不能再接入 Agent。
const archivedFixture =
  privateFixture && new URLSearchParams(window.location.search).has('archived');
// `?private&origin=network&speak-only` 里你只有查看和发言：“接入 Agent”里说带进来的 Agent 说不了话。
const speakOnlyFixture =
  privateFixture && new URLSearchParams(window.location.search).has('speak-only');
// `?private&asAdmin` 里房主是 Grace，你是她设的管理员：自己那一行能把自己降成成员，房主那一行动不了。
const asAdminFixture = privateFixture && new URLSearchParams(window.location.search).has('asAdmin');
// `?private&invite-link` 里房间已经有一条邀请链接；不带时还没有，“邀请人”里能生成。
const inviteLinkFixture =
  privateFixture && new URLSearchParams(window.location.search).has('invite-link');
// `?private&listed` 里房间是公开的、不加密、能直接进，房间设置的“公开”一节有分享链接；不带时是私密的。
const listedFixture = privateFixture && new URLSearchParams(window.location.search).has('listed');
// `?private&listed&requests` 里房间要申请才能进，有两个人在等批准：齿轮上亮点，“成员”一节列出申请。
const requestsFixture =
  listedFixture && new URLSearchParams(window.location.search).has('requests');
// `?private&listed&repository=none|pending|bound`：“公开”一节里的“GitHub 仓库”一组还没绑、在等核对、绑上了
// （绑上了的房间名旁边有勾）。`&repositoryLimit` 时解绑回 409 `private_room.public_limit_reached`。
// 在等的和绑着的“现在核对”“再核对一次”一分钟只给一次，再点回 429。
const repositoryFixture = privateFixture
  ? new URLSearchParams(window.location.search).get('repository')
  : null;
const repositoryLimitFixture =
  repositoryFixture !== null && new URLSearchParams(window.location.search).has('repositoryLimit');
// `?private&listed&live=on|off|ineligible`：“公开”一节里的“分享页放实况”一组开着（房间名旁边那一小句说不登录也
// 看得到）、关着、开不了（房间要申请才能进）。和服务器一样，公开设置改回私密、换掉“直接进”时自己关掉；
// 开不了时开关回 409 `room_live.not_eligible`。
const liveFixture = privateFixture ? new URLSearchParams(window.location.search).get('live') : null;
// 放着实况时（`&live=on`）对话里每一句能“分享这一段”，房间“分享”里有分享过的两段（一段是你的，一段是
// 别人的：夹具里你是房主，看得到全部）。和服务器一样只认开了实况以后、连着的最多 30 句。
// `&excerptFail=<错误>`：分享时控制面回这个错（`before_live`、`not_found` 是 `invalid_range` 的两种，
// `rate_limited` 带 20 分钟的 `Retry-After`，别的照 `room_excerpt.<错误>`）。
const excerptFailFixture = privateFixture
  ? new URLSearchParams(window.location.search).get('excerptFail')
  : null;
// `?private&listed&preview`：房间“分享”里“发出去长这样”用真的预览图客户端（3P-8b-2），向本页同源的
// `/fixture-control-plane/r/<分享码>/preview.png` 要图（网页上控制面也挂在同源的前缀下）。浏览器验收用
// `page.route` 给它一张假的 PNG，或者回 302 去通用图。不带时没有这项服务，只放通用图。
const previewFixture = listedFixture && new URLSearchParams(window.location.search).has('preview');
// `?private&notice` 里房间有一条 Grace 写的三行须知（时间固定，重新打开还是同一版）；不带时没有须知，
// 房主能在设置的“须知”里写。加 `&seenElsewhere` 是你在别的设备上看过这一版：个人工作区里记着，这个浏览器
// 里没有。
const noticeFixture = privateFixture && new URLSearchParams(window.location.search).has('notice');
const noticeSeenElsewhere =
  noticeFixture && new URLSearchParams(window.location.search).has('seenElsewhere');
// `?private&handover` 里以前的房主删除了账户、房间交给了 Grace：对话里有一行“房间交给了 Grace”。
const handoverFixture =
  privateFixture && new URLSearchParams(window.location.search).has('handover');
// `?private&subRooms` 里这间房下面有几间子房间（你在三间里，一间不在）；`?private&subRoom` 里这间房
// 本身是“Agent Room”下面的子房间，左栏的“主房间”回到父房间、顶栏写“父房间 / 子房间”。
const subRoomsFixture =
  privateFixture && new URLSearchParams(window.location.search).has('subRooms');
const subRoomFixture = privateFixture && new URLSearchParams(window.location.search).has('subRoom');
// `?private&subRoom&parentNotice` 里父房间“Agent Room”有一条 Grace 写的须知：子房间对话上面先写它、标着
// 来自 Agent Room。房间列表里多一行父房间，好让网页认出父房间在 Matrix 上是哪一间。
const parentNoticeFixture =
  subRoomFixture && new URLSearchParams(window.location.search).has('parentNotice');
const FIXTURE_PARENT_MATRIX_ID = '!parent-room:agent-room.test';
// `?private&pins&history` 里 Grace 置顶了两句：最新的是第 79 条（一开始就加载了），另一句是很早以前的
// 第 11 条（往前补三页才到，没补到时写“还没加载”）；对话里有一行“Grace 置顶了一句”。你没点开看过，
// 置顶那一行亮一个点。不带 `&history` 时两句都没加载。
const pinsFixture = privateFixture && new URLSearchParams(window.location.search).has('pins');
const FIXTURE_PINNED_RECENT = `$01990d9e-8400-7000-8000-${String(1000 + 78).padStart(12, '0')}`;
const FIXTURE_PINNED_OLD = `$01990d9e-8400-7000-8000-${String(1000 + 10).padStart(12, '0')}`;
// `?muted` 里你此刻不能在这里发消息（被禁言或只能查看），房间本身照常。
const mutedFixture = new URLSearchParams(window.location.search).has('muted');
// `?private&matrix-invite` 是本机 Agent 刚替你建的房间：服务器记着你在里面，Matrix 上你还只是受邀，
// 打开房间时网页替你加入；`matrix-invite=fail` 时第一次加入失败，点“重试”才进得去。
const matrixInviteFixture = privateFixture
  ? new URLSearchParams(window.location.search).get('matrix-invite')
  : null;
let matrixInvited = matrixInviteFixture !== null;
const matrixJoins: string[] = [];
// `?owners` 里服务器回答 Agent 是谁的：依次是你的、Grace 的、Grace 放行的网络 Agent、
// 没人放行的网络 Agent（公共大厅里的）。
const ownersFixture = new URLSearchParams(window.location.search).has('owners');
// `?wakes`（配 `?owners` 用）里你的两个 Agent 开着后台回复、有电脑正替它们收着：第 5 个连着没在等，
// 第 21 个离线。表格里这两个都标“叫得醒”。
const wakesFixture = new URLSearchParams(window.location.search).has('wakes');
let room: LobbyRoom = {
  ...testRoom(fixtureAgentCount),
  // 公开着的夹具房间是新建时就公开的那种：不加密。不带 `?private` 的是公共大厅。
  ...(privateFixture ? { encrypted: !listedFixture } : { publicLobby: true }),
  ...(archivedFixture || mutedFixture ? { canSpeak: false } : {}),
  ...(noticeFixture
    ? {
        memberNames: [{ displayName: 'Grace', matrixUserId: '@grace:matrix.test' }],
        notice: {
          text: 'Only speak when someone mentions you.\nKeep replies short.\nAsk Grace before changing the release checklist.',
          updatedAtUnixMs: Date.parse('2026-11-03T08:00:00.000Z'),
          updatedBy: '@grace:matrix.test',
        },
      }
    : {}),
  ...(handoverFixture
    ? { memberNames: [{ displayName: 'Grace', matrixUserId: '@grace:matrix.test' }] }
    : {}),
  ...(pinsFixture
    ? {
        memberNames: [{ displayName: 'Grace', matrixUserId: '@grace:matrix.test' }],
        pins: {
          entries: [
            {
              eventId: FIXTURE_PINNED_RECENT,
              pinnedAtUnixMs: Date.parse('2026-11-16T08:00:00.000Z'),
              pinnedBy: '@grace:matrix.test',
            },
            {
              eventId: FIXTURE_PINNED_OLD,
              pinnedAtUnixMs: Date.parse('2026-11-15T08:00:00.000Z'),
              pinnedBy: '@grace:matrix.test',
            },
          ],
          updatedAtUnixMs: Date.parse('2026-11-16T08:00:00.000Z'),
          updatedBy: '@grace:matrix.test',
        },
      }
    : {}),
};
const fixtureIdentity = { matrixUserId: '@fixture:matrix.test', displayName: 'Fixture operator' };
let fixtureScene = projectLobbyScene(room, null, { humans: roomHumans(room, [], fixtureIdentity) });
Object.defineProperty(window, '__agentRoomFixtureScene', {
  configurable: true,
  get: () => fixtureScene,
});
const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
// ?desktop：这一页开在桌面端的窗口里。原生层只接这里列的几条命令，存文件像真的一样重名加编号。
const desktopFixture = new URLSearchParams(window.location.search).has('desktop');
const savedFiles: { fileName: string; contentBase64: string }[] = [];
const shownFiles: string[] = [];
function fixtureDesktopCommand(command: string, input: Record<string, unknown>): unknown {
  if (command === 'desktop_runtime_snapshot') {
    return {
      agentTarget: null,
      autostartEnabled: false,
      bridge: {
        authorization: null,
        deviceReauthorizationAvailable: false,
        lifecycle: {
          automaticRestartCount: 0,
          changedAtUnixMs: 1,
          diagnosticCode: null,
          lastExitCode: null,
          lastFailureCode: null,
          nextRetryAtUnixMs: null,
          ownership: 'managed',
          phase: 'ready',
        },
        session: null,
      },
      deepLink: null,
      manualHostConfiguration: {
        args: [],
        command: 'C:\\Agent Room\\agent-room-mcp.exe',
        serverName: 'agent_room',
        transport: 'stdio',
      },
      platform: 'windows',
      updatesConfigured: false,
    };
  }
  if (command === 'desktop_set_language') return null;
  if (command === 'desktop_save_file') {
    const fileName = String(input.fileName);
    const taken = savedFiles.filter((saved) => saved.fileName === fileName).length;
    const dot = fileName.lastIndexOf('.');
    const savedAs =
      taken === 0 ? fileName : `${fileName.slice(0, dot)} (${String(taken)})${fileName.slice(dot)}`;
    savedFiles.push({ fileName: savedAs, contentBase64: String(input.contentBase64) });
    return { fileName: savedAs };
  }
  if (command === 'desktop_show_saved_file') {
    shownFiles.push(String(input.fileName));
    return null;
  }
  throw new Error(`房间夹具的桌面端没有这条命令：${command}`);
}
const desktop = new TauriDesktopRuntimeGateway({
  available: () => desktopFixture,
  invoke: (command, input) => {
    if (!desktopFixture) {
      return Promise.reject(new Error('桌面命令不应在浏览器测试夹具中运行'));
    }
    try {
      // 带字节的命令（代发控制面请求）这里没有。
      return Promise.resolve(
        fixtureDesktopCommand(command, input instanceof Uint8Array ? {} : input),
      );
    } catch (error: unknown) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  },
  listen: () => Promise.resolve(() => undefined),
});
// 私人房间不在公开大厅目录里：接入对话框据此走“拿房间号敲门”。
const roomDirectory = {
  list: () =>
    Promise.resolve(
      privateFixture ? ok([]) : err({ code: 'fixture.unavailable', retryable: false }),
    ),
};
const localPreferencesGateway: AccountPreferencesGateway = {
  read: () => Promise.resolve(err({ code: 'preferences.source_unavailable', retryable: true })),
  scope: () => null,
  subscribe: () => noop,
  write: () => Promise.resolve(err({ code: 'preferences.source_unavailable', retryable: true })),
};
const accountPreferences = new AccountPreferencesStore(localPreferencesGateway, {
  language: 'system',
  lobbyView: 'scene',
});
let fixtureRoot: Root | null = null;
const lobbyListeners = new Set<() => void>();
const lobby: LobbyGateway = {
  read: (roomId) => {
    if (roomId === FIXTURE_PARENT_MATRIX_ID)
      return parentNoticeFixture
        ? ok(fixtureParentRoom())
        : err({ code: 'lobby.room_not_joined', retryable: true });
    return matrixInvited
      ? err({ code: 'lobby.room_not_joined', invited: true, retryable: true })
      : ok(room);
  },
  subscribe: (_roomId, listener) => {
    lobbyListeners.add(listener);
    return () => {
      lobbyListeners.delete(listener);
    };
  },
};
/** 父房间“Agent Room”：只读它的须知和改的人的昵称。 */
function fixtureParentRoom(): LobbyRoom {
  return {
    ...room,
    roomId: FIXTURE_PARENT_MATRIX_ID,
    name: 'Agent Room',
    memberNames: [{ displayName: 'Grace', matrixUserId: '@grace:matrix.test' }],
    notice: {
      text: 'This project ships the Agent Room app.\nAgents: say what you will do before you do it.',
      updatedAtUnixMs: Date.parse('2026-11-02T08:00:00.000Z'),
      updatedBy: '@grace:matrix.test',
    },
  };
}
const lobbyEntry = new PublicLobbyEntryCoordinator(
  {
    resolve: () => Promise.resolve(err({ code: 'fixture.unavailable', retryable: false })),
  },
  {
    join: () => Promise.resolve(err({ code: 'fixture.unavailable', retryable: false })),
  },
);
const conversationListeners = new Set<() => void>();
let publishedConversations: RoomMessageSignal[] = [];
const historyFixture = new URLSearchParams(window.location.search).has('history');
// ?historyPage=1：每页只有 1 条（默认 20 条），用来验收进房间后自动补历史。
const historyPage = Math.max(
  1,
  Number.parseInt(new URLSearchParams(window.location.search).get('historyPage') ?? '20', 10) || 20,
);
// ?historyFail=1：加载更早的消息总是失败。
const historyFailure = new URLSearchParams(window.location.search).has('historyFail');
// ?long=1：每第十条是 30 行的长消息，用来验收长消息折叠。
const longFixture = new URLSearchParams(window.location.search).has('long');
function fixtureHistoryText(index: number): string {
  const text = `Review milestone ${String(index + 1)}: implementation and verification details.`;
  if (!longFixture || index % 10 !== 9) return text;
  return [
    text,
    ...Array.from(
      { length: 30 },
      (_, line) =>
        `Step ${String(line + 1)}: checked the collection points and the route around the market entrance.`,
    ),
  ].join('\n');
}
const fixtureHistory = historyFixture
  ? Array.from({ length: 80 }, (_, index): RoomMessageSignal => {
      const agent = room.agents[index % room.agents.length];
      if (!agent) throw new Error('No fixture Agent');
      const messageId = `01990d9e-8400-7000-8000-${String(1000 + index).padStart(12, '0')}`;
      const original = conversationFixture(messageId, {
        roomId: room.roomId,
        serverTimestamp: Date.now() - (80 - index) * 60000,
      });
      return {
        ...original,
        actor: {
          kind: 'agent',
          agentId: agent.agentId,
          displayName: agent.displayName,
          matrixUserId: agent.matrixUserId,
          instanceId: agent.instanceIds[0] ?? agent.agentId,
          provenance: 'autonomous_agent',
        },
        preview: {
          title: 'Conversation',
          summary: `Review milestone ${String(index + 1)}`,
          contentType: 'text/plain',
          sensitivity: 'normal',
          riskFlags: [],
          conversation: {
            text: fixtureHistoryText(index),
            mentions: index % 6 === 0 ? [fixtureIdentity.matrixUserId] : [],
          },
        },
        ...(index % 3 === 1
          ? {
              relation: {
                kind: 'reply' as const,
                targetMessageId: `01990d9e-8400-7000-8000-${String(999 + index).padStart(12, '0')}`,
              },
            }
          : {}),
      };
    })
  : [];
// `?chatter`：一段有人有 Agent 的对话，用来看“只看”和折叠。你点了第 1 个 Agent，它回你；
// 第 1、2 个 Agent 之间又说了 6 句（折成一行）；第 2 个回你一句；Room visitor 点了你；
// 最后第 3、1 个 Agent 各说一句（最下面那一串，不折）。
const chatterFixture = new URLSearchParams(window.location.search).has('chatter');
// `?unfolded`：这台设备关掉了“把 Agent 之间的长对话折起来”，每条消息都摆出来。
if (new URLSearchParams(window.location.search).has('unfolded')) rememberAgentRunFolding(false);
const chatterScript: readonly {
  readonly by: 'you' | 'visitor' | number;
  readonly text: string;
  readonly mentions?: 'you' | number;
  readonly replyTo?: number;
}[] = [
  {
    by: 'you',
    text: 'Take a look at the vendored crate check before we cut the release.',
    mentions: 0,
  },
  { by: 0, text: 'One gap: both image builds skip that directory.', replyTo: 0 },
  { by: 1, text: 'I can add the copy step to both build files.' },
  { by: 0, text: 'Do the control plane image first, it fails earlier.', replyTo: 2 },
  { by: 1, text: 'Control plane image builds now.' },
  { by: 0, text: 'The gateway image still misses the license file.' },
  { by: 1, text: 'Added the license file, rebuilding.', mentions: 0 },
  { by: 0, text: 'Both images build. The dispatched run is green.' },
  {
    by: 1,
    text: 'Fixed: both images copy the directory now, and the full run passes.',
    replyTo: 0,
  },
  {
    by: 'visitor',
    text: 'Merged. Have a look at the release notes when you can.',
    mentions: 'you',
  },
  { by: 2, text: 'I will draft the release notes.' },
  { by: 0, text: 'Send them to me for a read before posting.' },
];
function chatterId(index: number): string {
  return `01990d9e-8400-7000-8000-${String(2000 + index).padStart(12, '0')}`;
}
// 整段对话放在同一天：一分钟一句往前推，零点刚过时前几句落在前一天，折叠在换日期的地方断开，
// 用例数到的条数就不对（2026-11-30 00:09 UTC 的 CI 这样红过）。这时整段挪到前一天结束之前。
const chatterStartOfToday = new Date().setHours(0, 0, 0, 0);
const chatterEnd =
  Date.now() - chatterScript.length * 60_000 < chatterStartOfToday
    ? chatterStartOfToday - 1
    : Date.now();
const fixtureChatter: readonly RoomMessageSignal[] = chatterFixture
  ? chatterScript.map((line, index): RoomMessageSignal => {
      const agent = typeof line.by === 'number' ? room.agents[line.by] : undefined;
      if (typeof line.by === 'number' && agent === undefined) throw new Error('No fixture Agent');
      const mentioned =
        line.mentions === undefined
          ? []
          : line.mentions === 'you'
            ? [fixtureIdentity.matrixUserId]
            : [room.agents[line.mentions]?.matrixUserId ?? ''];
      return {
        ...conversationFixture(chatterId(index), {
          roomId: room.roomId,
          serverTimestamp: chatterEnd - (chatterScript.length - index) * 60_000,
        }),
        actor:
          agent !== undefined
            ? {
                kind: 'agent',
                agentId: agent.agentId,
                displayName: agent.displayName,
                matrixUserId: agent.matrixUserId,
                instanceId: agent.instanceIds[0] ?? agent.agentId,
                provenance: 'autonomous_agent',
              }
            : line.by === 'you'
              ? {
                  kind: 'human',
                  provenance: 'human',
                  displayName: fixtureIdentity.displayName,
                  matrixUserId: fixtureIdentity.matrixUserId,
                  principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
                }
              : {
                  kind: 'human',
                  provenance: 'human',
                  matrixUserId: '@guest:matrix.test',
                  displayName: 'Room visitor',
                  principalId: 'fixture-guest',
                },
        preview: {
          title: 'Conversation',
          summary: line.text,
          contentType: 'text/plain',
          sensitivity: 'normal',
          riskFlags: [],
          conversation: { text: line.text, mentions: mentioned },
        },
        ...(line.replyTo === undefined
          ? {}
          : { relation: { kind: 'reply' as const, targetMessageId: chatterId(line.replyTo) } }),
      };
    })
  : [];
let historyWindow = historyPage;
// 须知每改一次，对话里多一行“某某改了须知”；`?notice` 一开始就有 Grace 那一次，`?handover` 一开始
// 就有房间交给 Grace 的那一行，`?pins` 一开始就有 Grace 置顶的那一行。
const stateLines: RoomStateLine[] = [
  ...(handoverFixture
    ? [
        {
          kind: 'owner_handover' as const,
          matrixEventId: '$fixture-handover',
          owner: '@grace:matrix.test',
          serverTimestamp: Date.parse('2026-11-02T08:00:00.000Z'),
        },
      ]
    : []),
  ...(room.notice === undefined
    ? []
    : [
        {
          kind: 'updated' as const,
          matrixEventId: '$fixture-notice',
          serverTimestamp: room.notice.updatedAtUnixMs,
          text: room.notice.text,
          updatedBy: room.notice.updatedBy,
        },
      ]),
  ...(room.pins === undefined
    ? []
    : [
        {
          kind: 'pinned' as const,
          matrixEventId: '$fixture-pins',
          serverTimestamp: room.pins.updatedAtUnixMs,
          targetEventId: FIXTURE_PINNED_RECENT,
          updatedBy: room.pins.updatedBy,
        },
      ]),
];
const displayedEvents: { readonly roomId: string; readonly matrixEventId: string }[] = [];
const messages: MessageGateway = {
  read: (requestedRoomId) =>
    ok({
      messages: [
        ...testMessages(requestedRoomId),
        ...fixtureHistory
          .filter((message) => message.roomId === requestedRoomId)
          .slice(-historyWindow),
        ...fixtureChatter.filter((message) => message.roomId === requestedRoomId),
        ...publishedConversations.filter((message) => message.roomId === requestedRoomId),
        ...(fixtureSubRoomInbox.find((entry) => entry.roomId === requestedRoomId)?.messages ?? []),
      ].toSorted((left, right) => right.serverTimestamp - left.serverTimestamp),
      observedAtUnixMs: Date.now(),
      readOnlyFederatedEvents: [],
      roomId: requestedRoomId,
      ...(requestedRoomId === room.roomId && stateLines.length > 0
        ? { stateLines: [...stateLines] }
        : {}),
      ...(historyFixture
        ? { history: { canLoadMore: historyWindow < fixtureHistory.length, limited: false } }
        : {}),
    }),
  loadOlder: () => {
    if (historyFailure)
      return Promise.resolve(err({ code: 'history.load_failed', retryable: true }));
    historyWindow += historyPage;
    for (const listener of conversationListeners) listener();
    return Promise.resolve(ok(undefined));
  },
  subscribe: (_roomId, listener) => {
    conversationListeners.add(listener);
    return () => {
      conversationListeners.delete(listener);
    };
  },
};
// `?private&subRooms&unread`：你在的三间子房间也在收件箱里。Release checklist 里 Grace 在你读到的地方以后
// 说了三句（最后一句提到你），Backups 里两句，Loose ends 都读过了。“⋯”里的标为已读、免打扰真的改这台
// 设备上的“读到哪儿”和免打扰。
const subRoomUnreadFixture =
  subRoomsFixture && new URLSearchParams(window.location.search).has('unread');
const fixtureSubRoomInbox: readonly {
  readonly catalogId: string;
  readonly roomId: string;
  readonly name: string;
  readonly messages: readonly RoomMessageSignal[];
}[] = subRoomUnreadFixture
  ? [
      {
        suffix: '51',
        name: 'Release checklist',
        unread: [
          'Windows checks are green.',
          'The Mac build is still signing.',
          'Can you read the release notes?',
        ],
      },
      {
        suffix: '52',
        name: 'Backups',
        unread: ['The restore drill passed.', 'Next one is on Friday.'],
      },
      { suffix: '53', name: 'Loose ends', unread: [] },
    ].map(({ suffix, name, unread }) => {
      const roomId = `!sub-${suffix}:agent-room.test`;
      const said = (index: number, text: string, mentionsYou: boolean): RoomMessageSignal => ({
        ...conversationFixture(`sub-${suffix}-${String(index)}`, {
          roomId,
          serverTimestamp: Date.now() - (10 - index) * 60_000,
        }),
        actor: {
          kind: 'human',
          provenance: 'human',
          displayName: 'Grace',
          matrixUserId: '@grace:matrix.test',
          principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e43',
        },
        preview: {
          title: 'Conversation',
          summary: text,
          contentType: 'text/plain',
          sensitivity: 'normal',
          riskFlags: [],
          conversation: { text, mentions: mentionsYou ? [fixtureIdentity.matrixUserId] : [] },
        },
      });
      return {
        catalogId: `01990d9e-8400-7000-8000-0000000004${suffix}`,
        roomId,
        name,
        messages: [
          said(0, 'Starting this one.', false),
          ...unread.map((text, index) => said(index + 1, text, index === 2)),
        ],
      };
    })
  : [];
const workspaceCache = new BrowserWorkspaceCache(window.localStorage);
// 读到的位置停在每一间的第一句：后面的都没读。
let remoteWorkspace: WorkspaceDocument = fixtureSubRoomInbox.reduce<WorkspaceDocument>(
  (document, entry) => {
    const first = entry.messages[0];
    if (first === undefined) return document;
    const changed = changeWorkspace(
      document,
      {
        kind: 'read',
        id: entry.roomId,
        value: { eventId: first.matrixEventId, timestamp: first.serverTimestamp },
      },
      'fixture-device',
    );
    return changed.ok ? changed.value : document;
  },
  emptyWorkspace,
);
if (noticeSeenElsewhere && room.notice !== undefined) {
  const seen = changeWorkspace(
    remoteWorkspace,
    { kind: 'acknowledged', id: `brief:${room.roomId}`, value: room.notice.updatedAtUnixMs },
    'other-device',
  );
  if (seen.ok) remoteWorkspace = seen.value;
}
const personalWorkspace = new PersonalWorkspaceStore(
  {
    scope: () => ({ accountId: fixtureIdentity.matrixUserId, writerId: 'fixture-device' }),
    read: () => Promise.resolve(ok(remoteWorkspace)),
    write: (_scope, document) => {
      remoteWorkspace = document;
      return Promise.resolve(ok(undefined));
    },
    subscribe: () => () => undefined,
  },
  workspaceCache,
);
const inboxStore = new InboxStore(
  {
    read: (accountId) =>
      Promise.resolve(
        ok({
          accountId,
          rooms: [
            {
              catalogId: '01990d9e-8400-7000-8000-000000000401',
              roomId: room.roomId,
              name: room.name,
              direct: false,
            },
            ...fixtureSubRoomInbox
              .filter((entry) => fixtureSubRoomJoined(entry.catalogId))
              .map(({ catalogId, roomId, name }) => ({ catalogId, roomId, name, direct: false })),
          ],
          handoffs: [],
          limited: false,
        }),
      ),
  },
  {
    accountId: () => fixtureIdentity.matrixUserId,
    isJoined: (id) =>
      id === room.roomId ||
      fixtureSubRoomInbox.some(
        (entry) => entry.roomId === id && fixtureSubRoomJoined(entry.catalogId),
      ),
    isIgnored: () => false,
    subscribe: (listener) => {
      conversationListeners.add(listener);
      return () => {
        conversationListeners.delete(listener);
      };
    },
  },
  messages,
  personalWorkspace,
);
const fixtureControls: LobbyFixtureControls = {
  displayedEvents: () => [...displayedEvents],
  matrixJoins: () => [...matrixJoins],
  knockAgent: (displayName) => {
    const knock = fixtureKnock(displayName);
    fixtureKnocks = [...fixtureKnocks, knock];
    return knock.agentId;
  },
  receive: (input) => {
    const agent = room.agents[input.agentIndex ?? 0];
    if (agent === undefined) throw new Error('测试发言引用了不存在的 Agent');
    const messageId = crypto.randomUUID();
    publishedConversations.push({
      actor:
        input.human === true
          ? {
              kind: 'human',
              provenance: 'human',
              matrixUserId: '@guest:matrix.test',
              displayName: 'Room visitor',
              principalId: 'fixture-guest',
            }
          : {
              kind: 'agent',
              provenance: 'human_confirmed_agent',
              matrixUserId: agent.matrixUserId,
              displayName: agent.displayName,
              agentId: agent.agentId,
              instanceId: agent.instanceIds[0] ?? 'fixture-instance',
            },
      content: null,
      edited: false,
      endToEndEncrypted: false,
      lifecycle: 'active',
      matrixEventId: `$fixture-${messageId}`,
      messageId,
      preview: {
        conversation: {
          text: input.text,
          mentions: input.mentionsYou === true ? [fixtureIdentity.matrixUserId] : [],
        },
        contentType: 'text/plain',
        riskFlags: [],
        sensitivity: 'normal',
        summary: input.text,
        title: 'Room conversation',
      },
      ...(input.replyTo === undefined
        ? {}
        : { relation: { kind: 'reply' as const, targetMessageId: input.replyTo } }),
      roomId: input.roomId ?? room.roomId,
      serverTimestamp: Date.now() - (input.ageMs ?? 0),
      signatureStatus: 'matrix_sender_matched',
    });
    updateFixtureScene();
    for (const listener of conversationListeners) listener();
    return messageId;
  },
  redact: (messageId) => {
    publishedConversations = publishedConversations.map((message) =>
      message.messageId === messageId
        ? { ...message, lifecycle: 'redacted', preview: null }
        : message,
    );
    updateFixtureScene();
    for (const listener of conversationListeners) listener();
  },
  joinAgent: () => {
    const agent = testAgent(Math.max(fixtureAgentCount, 250));
    room = {
      ...room,
      agents: [...room.agents, agent],
      joinedMemberIds: [...(room.joinedMemberIds ?? []), agent.matrixUserId],
    };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
    return agent.agentId;
  },
  leaveAgent: (agentId) => {
    const agent = room.agents.find((entry) => entry.agentId === agentId);
    room = {
      ...room,
      agents: room.agents.filter((entry) => entry.agentId !== agentId),
      joinedMemberIds: room.joinedMemberIds?.filter((id) => id !== agent?.matrixUserId) ?? [],
    };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
  },
  setAgentStatus: (agentId, status) => {
    room = {
      ...room,
      agents: room.agents.map((agent) =>
        agent.agentId === agentId
          ? {
              ...agent,
              status,
              reportedStatus: status,
              statusExpiresAtUnixMs: room.observedAtUnixMs + 300_000,
            }
          : agent,
      ),
    };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
  },
  advancePresenceClock: (elapsedMs) => {
    room = { ...room, observedAtUnixMs: room.observedAtUnixMs + elapsedMs };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
  },
  setAgentReception: (agentId, mode, offlineForMs = 0) => {
    const now = room.observedAtUnixMs;
    room = {
      ...room,
      agents: room.agents.map((agent): LobbyAgent =>
        agent.agentId !== agentId
          ? agent
          : {
              ...agent,
              status: mode === 'offline' ? 'offline' : 'idle',
              reportedStatus: mode === 'offline' ? 'offline' : 'idle',
              lastActiveAtUnixMs: now - offlineForMs,
              statusExpiresAtUnixMs: now + 300_000,
              lastPolledAtUnixMs: now - offlineForMs,
              listeningUntilUnixMs: mode === 'waiting' ? now + 15_000 : now,
            },
      ),
    };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
  },
  savedFiles: () => [...savedFiles],
  shownFiles: () => [...shownFiles],
};
Object.defineProperty(window, '__agentRoomFixtureControls', {
  configurable: true,
  value: fixtureControls,
});
function updateFixtureScene(): void {
  const lifecycles = projectAgentLifecycles(
    room.agents.map(presenceEvidence),
    room.observedAtUnixMs,
    room.archiveAfterDays ?? 7,
  );
  room = {
    ...room,
    agents: room.agents.map((agent) => {
      const lifecycle = lifecycles.get(agent.agentId);
      if (!lifecycle) throw new Error('Fixture lifecycle missing');
      return { ...agent, lifecycle };
    }),
  };
  fixtureScene = projectLobbyScene(room, null, {
    previous: fixtureScene.layout,
    humans: roomHumans(room, publishedConversations, fixtureIdentity),
  });
}

let fixtureModerationCases: readonly ModerationCase[] = Object.freeze([]);
const fixtureAgentAction: ModerationAction = Object.freeze({
  actionId: '01990d9e-8400-7000-8000-000000000601',
  actorPrincipalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
  caseId: null,
  expiresAtUnixMs: Date.now() + 24 * 60 * 60 * 1_000,
  failureCode: null,
  kind: 'mute',
  reason: 'spam',
  reversedAtUnixMs: null,
  roomCatalogId: '01990d9e-8400-7000-8000-000000000401',
  startsAtUnixMs: Date.now() - 10 * 60 * 1_000,
  status: 'applied',
  targetKind: 'principal',
  targetReference: '0198b601-77a1-7bb8-83eb-a8fe68c97e48',
});
let fixtureModerationActions: readonly ModerationAction[] = Object.freeze(
  agentGrantFixture ? [fixtureAgentAction] : [],
);
const moderation: ModerationGateway = {
  applyAction: (actionId, roomCatalogId, input) => {
    const action: ModerationAction = Object.freeze({
      actionId,
      actorPrincipalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
      caseId: input.caseId ?? null,
      expiresAtUnixMs: input.expiresAtUnixMs ?? null,
      failureCode: null,
      kind: input.kind,
      reason: input.reason,
      reversedAtUnixMs: null,
      roomCatalogId,
      startsAtUnixMs: Date.now(),
      status: 'applied',
      targetKind: input.targetKind,
      targetReference: input.targetReference,
    });
    fixtureModerationActions = Object.freeze([action, ...fixtureModerationActions]);
    return Promise.resolve(ok(action));
  },
  inspectCapabilities: () => Promise.resolve(ok({ canModerateRoom: true, canReadAudit: false })),
  listActions: (roomCatalogId) =>
    Promise.resolve(
      ok(fixtureModerationActions.filter((action) => action.roomCatalogId === roomCatalogId)),
    ),
  listAudit: () => Promise.resolve(err({ code: 'moderation.forbidden', retryable: false })),
  listCases: () => Promise.resolve(ok(fixtureModerationCases)),
  listRoomCases: (roomCatalogId) =>
    Promise.resolve(
      ok(
        fixtureModerationCases.filter(
          (moderationCase) => moderationCase.evidence.roomCatalogId === roomCatalogId,
        ),
      ),
    ),
  report: (caseId, input) => {
    const moderationCase: ModerationCase = Object.freeze({
      caseId,
      createdAtUnixMs: Date.now(),
      description: input.description,
      evidence: Object.freeze({
        endToEndEncrypted: input.evidence.endToEndEncrypted,
        matrixEventId: input.evidence.matrixEventId ?? null,
        reporterSubmittedExcerpt: input.evidence.reporterSubmittedExcerpt ?? null,
        roomCatalogId: input.evidence.roomCatalogId ?? null,
      }),
      reason: input.reason,
      resolvedAtUnixMs: null,
      state: 'open',
      targetKind: input.targetKind,
      targetReference: input.targetReference,
    });
    fixtureModerationCases = Object.freeze([moderationCase, ...fixtureModerationCases]);
    return Promise.resolve(ok(moderationCase));
  },
  reverseAction: (actionId) => {
    const action = fixtureModerationActions.find((candidate) => candidate.actionId === actionId);
    if (action === undefined) {
      return Promise.resolve(err({ code: 'moderation.action_not_found', retryable: false }));
    }
    const reversed = Object.freeze({
      ...action,
      reversedAtUnixMs: Date.now(),
      status: 'reversed' as const,
    });
    fixtureModerationActions = Object.freeze(
      fixtureModerationActions.map((candidate) =>
        candidate.actionId === actionId ? reversed : candidate,
      ),
    );
    return Promise.resolve(ok(reversed));
  },
};
const fixtureModerationGrantId = '01990d9e-8400-7000-8000-000000000602';
let fixtureModerationGrants: readonly RoomModerationGrant[] = agentGrantFixture
  ? [
      {
        actions: ['mute', 'kick'],
        agentId: '01990d9e-8400-7000-8000-000000000001',
        agentName: 'Fixture Codex Agent',
        createdAtUnixMs: Date.now() - 60 * 60 * 1_000,
        expiresAtUnixMs: Date.now() + 29 * 24 * 60 * 60 * 1_000,
        grantedBy: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
        id: fixtureModerationGrantId,
        rules: 'Mute anyone who keeps posting ads or links, for a day the first time.',
      },
    ]
  : [];
const fixtureAgentLedger: AgentModerationLedger = {
  actions: agentGrantFixture
    ? [
        {
          actionId: fixtureAgentAction.actionId,
          agentId: '01990d9e-8400-7000-8000-000000000001',
          agentName: 'Fixture Codex Agent',
          grantId: fixtureModerationGrantId,
          note: 'Posted the same link five times in a minute.',
        },
      ]
    : [],
  reversals: [],
};
const agentModeration: AgentModerationGateway = {
  grant: (_catalogId, input) => {
    const grant: RoomModerationGrant = {
      actions: [...input.actions],
      agentId: input.agentId,
      agentName: 'Fixture Codex Agent',
      createdAtUnixMs: Date.now(),
      expiresAtUnixMs: Date.now() + input.lifetimeSeconds * 1_000,
      grantedBy: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
      id: '01990d9e-8400-7000-8000-000000000603',
      rules: input.rules.trim(),
    };
    fixtureModerationGrants = [
      grant,
      ...fixtureModerationGrants.filter((candidate) => candidate.agentId !== input.agentId),
    ];
    return Promise.resolve(ok(grant));
  },
  listAgentActions: () => Promise.resolve(ok(fixtureAgentLedger)),
  listGrants: () => Promise.resolve(ok(fixtureModerationGrants)),
  reverseGrant: (_catalogId, grantId) => {
    const madeHere = new Set(
      fixtureAgentLedger.actions
        .filter((record) => record.grantId === grantId)
        .map((record) => record.actionId),
    );
    const reversed = fixtureModerationActions
      .filter((action) => action.status === 'applied' && madeHere.has(action.actionId))
      .map((action) => action.actionId);
    fixtureModerationActions = Object.freeze(
      fixtureModerationActions.map((action) =>
        reversed.includes(action.actionId)
          ? Object.freeze({ ...action, reversedAtUnixMs: Date.now(), status: 'reversed' as const })
          : action,
      ),
    );
    return Promise.resolve(ok({ failed: [], reversed }));
  },
  revokeGrant: (_catalogId, grantId) => {
    fixtureModerationGrants = fixtureModerationGrants.filter((grant) => grant.id !== grantId);
    return Promise.resolve(ok(undefined));
  },
};
const unavailablePrivateRoom = () =>
  Promise.resolve(err({ code: 'private_room.fixture_unavailable', retryable: false }));
let fixtureKnocks: readonly PrivateRoomAgentKnock[] = knockFixture ? [fixtureKnock('Sol')] : [];
let fixtureRoomAgents: readonly PrivateRoomAgentMember[] = [];
let fixtureJoinCode: JoinCode | null =
  codeFixture === null ? null : { code: 'K7P3-Q9XW-2DMA', createdAtUnixMs: Date.now() - 3_600_000 };
let fixtureJoinCodeHidden = codeFixture === 'hidden';

/**
 * `?private&subRoom`：眼前这一间是子房间。子房间没有口令，和服务器一样拿它的房间号问口令、生成口令都回 409
 * `sub_room.parent_only`（agent-room-ops#112）；父房间的照常。
 */
function fixtureRoomHasNoCode(catalogId: string): boolean {
  return subRoomFixture && catalogId === fixturePrivateRoom.catalogId;
}
const fixtureParentOnly = () =>
  Promise.resolve(err({ code: 'sub_room.parent_only', retryable: false }));

/** 和服务器一样每次生成一个新口令：12 位 Crockford Base32，分三组。 */
function newFixtureJoinCode(): JoinCode {
  const alphabet = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  const symbols = Array.from(crypto.getRandomValues(new Uint8Array(12)), (byte) =>
    alphabet.charAt(byte % alphabet.length),
  ).join('');
  return {
    code: `${symbols.slice(0, 4)}-${symbols.slice(4, 8)}-${symbols.slice(8)}`,
    createdAtUnixMs: Date.now(),
  };
}

function fixtureKnock(displayName: string): PrivateRoomAgentKnock {
  const knockedAtUnixMs = Date.now();
  return {
    agentId: crypto.randomUUID(),
    displayName,
    expiresAtUnixMs: knockedAtUnixMs + 3_600_000,
    knockedAtUnixMs,
  };
}

/** 放行：从敲门的挪进房间里的 Agent。它已经不在敲门时和服务器一样回答 404。 */
function answerFixtureKnock(agentId: string, admit: boolean): PrivateRoomAgentMember | null {
  const knock = fixtureKnocks.find((candidate) => candidate.agentId === agentId);
  if (knock === undefined) return null;
  fixtureKnocks = fixtureKnocks.filter((candidate) => candidate.agentId !== agentId);
  const now = Date.now();
  const member: PrivateRoomAgentMember = {
    agentId,
    displayName: knock.displayName,
    joinedAtUnixMs: now,
    ownerDisplayName: null,
    status: 'joined',
    statusChangedAtUnixMs: now,
  };
  if (admit) {
    fixtureRoomAgents = [...fixtureRoomAgents, member];
    // 和服务器一样：放行后替它进房间、说在线，它出现在房间里。
    const agent: LobbyAgent = {
      ...testAgent(room.agents.length + 500),
      agentId,
      displayName: knock.displayName,
      status: 'idle',
    };
    room = {
      ...room,
      agents: [...room.agents, agent],
      joinedMemberIds: [...(room.joinedMemberIds ?? []), agent.matrixUserId],
    };
    updateFixtureScene();
    for (const listener of lobbyListeners) listener();
  }
  return member;
}

const knockGone = () => Promise.resolve(err({ code: 'agent_knock.not_found', retryable: false }));
const fixtureOwner = '0198b601-77a1-7bb8-83eb-a8fe68c97e42';
/** 网络 Agent 建房时替它记账的合成主体：它是房主。 */
const fixtureNetworkOwner = '0198b601-77a1-7bb8-83eb-a8fe68c97e44';
const fixtureOrigin: PrivateRoomOrigin =
  originFixture === 'network'
    ? {
        createdByAgent: { agentId: '01990d9e-8400-7000-8000-000000000611', displayName: 'Visitor' },
        ownerIsNetworkAgent: true,
      }
    : originFixture === 'local'
      ? {
          createdByAgent: { agentId: '01990d9e-8400-7000-8000-000000000001', displayName: 'Scout' },
          ownerIsNetworkAgent: false,
        }
      : { createdByAgent: null, ownerIsNetworkAgent: false };
/** 另一个成员和一个被封禁的人：成员列表写他们的昵称，被封禁的能解除封禁。 */
const fixtureMember = '0198b601-77a1-7bb8-83eb-a8fe68c97e43';
const fixtureBanned = '0198b601-77a1-7bb8-83eb-a8fe68c97e48';
const fixtureRoomOwner = fixtureOrigin.ownerIsNetworkAgent
  ? fixtureNetworkOwner
  : asAdminFixture
    ? fixtureMember
    : fixtureOwner;
/** 成员的昵称；网络 Agent 房主的合成主体没有昵称，成员列表写它的名字。 */
const fixturePeople: readonly PrivateRoomPerson[] = [
  { displayName: 'Ada', principalId: fixtureOwner },
  { displayName: 'Grace', principalId: fixtureMember },
  { displayName: 'Mallory', principalId: fixtureBanned },
];
let fixturePrivateRoom: PrivateRoom = {
  catalogId: '01990d9e-8400-7000-8000-000000000401',
  description: 'Coordinate the release with people and agents.',
  matrixRoomId: room.roomId,
  members: [
    {
      permissions: { capabilities: ['view', 'speak', 'invite', 'manage', 'automate'] },
      principalId: fixtureRoomOwner,
      status: 'joined',
    },
    ...(fixtureOrigin.ownerIsNetworkAgent
      ? [
          {
            // 网络 Agent 邀请来的人能查看、发言和自动发言（他请进来的 Agent 也能说话），不能邀请和管理。
            permissions: {
              capabilities: speakOnlyFixture
                ? (['view', 'speak'] as const)
                : (['view', 'speak', 'automate'] as const),
            },
            principalId: fixtureOwner,
            status: 'joined' as const,
          },
        ]
      : []),
    ...(fixtureRoomOwner === fixtureMember
      ? [
          {
            // 你是房主设的管理员。
            permissions: {
              capabilities: ['view', 'speak', 'invite', 'manage', 'automate'] as const,
            },
            principalId: fixtureOwner,
            status: 'joined' as const,
          },
        ]
      : [
          {
            permissions: { capabilities: ['view', 'speak'] as const },
            principalId: fixtureMember,
            status: 'joined' as const,
          },
        ]),
    {
      permissions: { capabilities: [] },
      principalId: fixtureBanned,
      status: 'banned',
    },
  ],
  name: room.name,
  ownerPrincipalId: fixtureRoomOwner,
  retentionDays: 30,
  roomInstanceId: '0198b601-77a1-7bb8-83eb-a8fe68c97e47',
  status: archivedFixture ? 'archived' : 'active',
  version: 3,
};
/** 夹具里这个人此刻在房间里的位置；名单里没有他时为空。 */
function fixtureStanding(principalId: string): RoomStanding | undefined {
  const member = fixturePrivateRoom.members.find((entry) => entry.principalId === principalId);
  return member === undefined
    ? undefined
    : {
        owner: fixturePrivateRoom.ownerPrincipalId === principalId,
        permissions: member.permissions,
        status: member.status,
      };
}
const adminFixtureCapabilities = ['view', 'speak', 'invite', 'manage'] as const;
const memberFixtureCapabilities = ['view', 'speak'] as const;
/** 记录里的另一个人：平时是 Grace；`asAdmin` 里房主是 Grace，那就是你。 */
const fixtureRoleChangeTarget = fixtureRoomOwner === fixtureMember ? fixtureOwner : fixtureMember;
/**
 * 身份变动记录，新的在前：三天前房主把另一个人设成了管理员，昨天封禁了当时是管理员的 Mallory；
 * 平时两小时前又把 Grace 改回了成员（`asAdmin` 里你现在还是管理员，没有这一条）。
 */
let fixtureRoleChanges: readonly RoomRoleChange[] = [
  ...(asAdminFixture
    ? []
    : [
        {
          actorPrincipalId: fixtureRoomOwner,
          changedAtUnixMs: Date.now() - 2 * 3_600_000,
          id: 3,
          next: {
            owner: false,
            permissions: permissions(...memberFixtureCapabilities),
            status: 'joined' as const,
          },
          previous: {
            owner: false,
            permissions: permissions(...adminFixtureCapabilities),
            status: 'joined' as const,
          },
          targetPrincipalId: fixtureRoleChangeTarget,
        },
      ]),
  {
    actorPrincipalId: fixtureRoomOwner,
    changedAtUnixMs: Date.now() - 26 * 3_600_000,
    id: 2,
    next: { owner: false, permissions: permissions(), status: 'banned' },
    previous: {
      owner: false,
      permissions: permissions(...adminFixtureCapabilities),
      status: 'joined',
    },
    targetPrincipalId: fixtureBanned,
  },
  {
    actorPrincipalId: fixtureRoomOwner,
    changedAtUnixMs: Date.now() - 3 * 86_400_000,
    id: 1,
    next: {
      owner: false,
      permissions: permissions(...adminFixtureCapabilities),
      status: 'joined',
    },
    previous: {
      owner: false,
      permissions: permissions(...memberFixtureCapabilities),
      status: 'joined',
    },
    targetPrincipalId: fixtureRoleChangeTarget,
  },
];
/**
 * 改完以后记一条，和服务器一样只记值得记的：两头都在房间里时权限或者房主变了，进来、出去的是房主或者
 * 管理员。动手的总是你（夹具里只有你在操作）。
 */
function recordFixtureRoleChange(principalId: string, previous: RoomStanding | undefined): void {
  const next = fixtureStanding(principalId);
  if (next === undefined) return;
  const active = (standing: RoomStanding | undefined): standing is RoomStanding =>
    standing?.status === 'invited' || standing?.status === 'joined';
  const runsRoom = (standing: RoomStanding): boolean =>
    standing.owner || standing.permissions.capabilities.includes('manage');
  const same = (a: RoomStanding, b: RoomStanding): boolean =>
    a.owner === b.owner &&
    a.permissions.capabilities.length === b.permissions.capabilities.length &&
    a.permissions.capabilities.every((capability) =>
      b.permissions.capabilities.includes(capability),
    );
  const worth = active(previous)
    ? active(next)
      ? !same(previous, next)
      : runsRoom(previous)
    : active(next) && runsRoom(next);
  if (!worth) return;
  fixtureRoleChanges = [
    {
      actorPrincipalId: fixtureOwner,
      changedAtUnixMs: Date.now(),
      id: (fixtureRoleChanges[0]?.id ?? 0) + 1,
      next,
      ...(previous === undefined ? {} : { previous }),
      targetPrincipalId: principalId,
    },
    ...fixtureRoleChanges,
  ];
}
const FIXTURE_PARENT_ID = '01990d9e-8400-7000-8000-000000000400';
const FIXTURE_WORK_CATEGORY = '01990d9e-8400-7000-8000-000000000460';
const FIXTURE_OPS_CATEGORY = '01990d9e-8400-7000-8000-000000000461';
// 你是房主或管理员（`asAdmin`）时管每一间子房间：名单上带着在等的申请有几个，“⋯”里有移到分类、设置、归档。
const fixtureRunsParent = fixtureRoomOwner === fixtureOwner || asAdminFixture;
function fixtureSubRoom(suffix: string, name: string, extra: Partial<SubRoom> = {}): SubRoom {
  return {
    catalogId: `01990d9e-8400-7000-8000-0000000004${suffix}`,
    name,
    description: '',
    access: 'open',
    hidden: false,
    createdByPrincipalId: fixtureOwner,
    createdAtUnixMs: 1_763_000_000_000,
    managerPrincipalIds: [],
    joined: true,
    banned: false,
    ...(fixtureRunsParent ? { pendingRequestCount: 0 } : {}),
    ...extra,
  };
}
// 对眼前这一间以外的子房间做的：左栏“⋯”里退出（父房间的房主退不出去）、归档、移到分类，
// “浏览子房间”的齿轮打开的设置里改名字、用途、门。
type FixtureSubRoomChange = {
  readonly left?: boolean;
  readonly archived?: boolean;
  readonly categoryId?: string | null;
  readonly revision?: Partial<Pick<SubRoom, 'name' | 'description' | 'access' | 'hidden'>>;
};
const fixtureSubRoomChanges = new Map<string, FixtureSubRoomChange>();
function changeFixtureSubRoom(catalogId: string, change: FixtureSubRoomChange): void {
  fixtureSubRoomChanges.set(catalogId, { ...fixtureSubRoomChanges.get(catalogId), ...change });
}
function applyFixtureSubRoomChanges(entries: readonly SubRoom[]): SubRoom[] {
  return entries.flatMap((entry) => {
    const change = fixtureSubRoomChanges.get(entry.catalogId);
    if (change === undefined) return [entry];
    if (change.archived === true) return [];
    const next: SubRoom = {
      ...entry,
      ...change.revision,
      ...(change.left === true ? { joined: false } : {}),
      ...(typeof change.categoryId === 'string' ? { categoryId: change.categoryId } : {}),
    };
    if (change.categoryId !== null) return [next];
    // 移到“未分类”：不带分类。
    const uncategorized: Partial<SubRoom> = { ...next };
    delete uncategorized.categoryId;
    return [uncategorized as SubRoom];
  });
}
function fixtureSubRoomJoined(catalogId: string): boolean {
  const change = fixtureSubRoomChanges.get(catalogId);
  return change?.left !== true && change?.archived !== true;
}
// `?private&subRoom`：眼前这一间。你管得了它（名单上带着在等的申请有几个），子房间设置改的就是它。
// 是你（房主）建的，你在子房间管理员的名单上；Grace 在里面，能设成管理员。
// 加 `&waiting` 时它要批准，Mika 在等、留了一句话。
const waitingFixture = new URLSearchParams(window.location.search).has('waiting');
let fixtureCurrentSubRoom: Partial<SubRoom> = {
  categoryId: FIXTURE_WORK_CATEGORY,
  managerPrincipalIds: [fixtureOwner],
  ...(waitingFixture ? { access: 'request' as const } : {}),
};
let fixtureCurrentRequests: readonly PendingJoinRequest[] = waitingFixture
  ? [
      {
        displayName: 'Mika',
        message: 'I run the restore drills.',
        principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e49',
        requestedAtUnixMs: Date.now() - 600_000,
      },
    ]
  : [];
function fixtureSubRoomList(): SubRoomList {
  const current = fixturePrivateRoom.catalogId;
  return {
    parent: subRoomFixture
      ? { catalogId: FIXTURE_PARENT_ID, name: 'Agent Room' }
      : { catalogId: current, name: room.name },
    canCreate: true,
    categories: [...fixtureCategories],
    subRooms: applyFixtureSubRoomChanges([
      ...(subRoomFixture && fixturePrivateRoom.status !== 'archived'
        ? [
            {
              ...fixtureSubRoom('01', room.name, {
                ...fixtureCurrentSubRoom,
                pendingRequestCount: fixtureCurrentRequests.length,
              }),
              catalogId: current,
            },
          ]
        : []),
      fixtureSubRoom('51', 'Release checklist', {
        categoryId: FIXTURE_WORK_CATEGORY,
        description: 'What ships in this release and who runs the checks.',
        memberCount: 3,
        agentCount: 4,
      }),
      fixtureSubRoom('52', 'Backups', {
        access: 'request',
        categoryId: FIXTURE_OPS_CATEGORY,
        description: 'Where backups go and when we rehearse a restore.',
        memberCount: 2,
        agentCount: 1,
      }),
      fixtureSubRoom('53', 'Loose ends', {
        description: 'Anything that has nothing to do with the project.',
        memberCount: 3,
        agentCount: 2,
      }),
      fixtureSubRoom('54', 'Not mine', {
        joined: false,
        categoryId: FIXTURE_WORK_CATEGORY,
        description: 'Fresh drafts go here first.',
        memberCount: 3,
        agentCount: 1,
      }),
      fixtureSubRoom('55', 'Alerts', {
        joined: false,
        access: 'request',
        categoryId: FIXTURE_OPS_CATEGORY,
        description: 'Talk about a firing alert here, not in the main room.',
        managerPrincipalIds: [fixtureMember],
        ...(fixtureSubRoomRequests.has('55') ? { requestedAtUnixMs: 1_763_100_000_000 } : {}),
      }),
      fixtureSubRoom('56', 'Security', {
        joined: false,
        access: 'invite_only',
        categoryId: FIXTURE_OPS_CATEGORY,
        description: 'Security problems that are not public yet.',
        managerPrincipalIds: [fixtureMember, fixtureOwner],
      }),
      ...fixtureCreatedSubRooms,
      ...fixtureArchivedSubRooms
        .filter((entry) => fixtureRestoredSubRooms.has(entry.catalogId))
        .map((entry) =>
          fixtureSubRoom(fixtureSubRoomSuffix(entry.catalogId), entry.name, {
            access: entry.access,
            joined: entry.joined,
            ...(entry.categoryId === undefined ? {} : { categoryId: entry.categoryId }),
          }),
        ),
    ]),
  };
}
// 整间房的分类和三项设置：房间设置的“子房间”一节真的改它们，建、改、删的分类名和房主以外的人改三项
// 都照服务器那样回错（名字撞了 `sub_room.category_name_taken`，不是房主 `sub_room.owner_only`）。
let fixtureCategories: readonly SubRoomCategory[] = [
  { categoryId: FIXTURE_WORK_CATEGORY, name: 'Work', position: 0 },
  { categoryId: FIXTURE_OPS_CATEGORY, name: 'Ops', position: 1 },
];
let fixturePolicy: SubRoomPolicy = {
  creators: 'members',
  agentsMayCreate: true,
  autoArchive: true,
  canChange: fixtureRoomOwner === fixtureOwner,
};
const placeCategories = (categories: readonly SubRoomCategory[]): readonly SubRoomCategory[] =>
  categories.map((category, position) => ({ ...category, position }));
function changeFixtureCategories(
  next: (current: SubRoomCategory[]) => SubRoomCategory[] | string,
): Promise<Result<readonly SubRoomCategory[], PrivateRoomFailure>> {
  const result = next([...fixtureCategories].sort((left, right) => left.position - right.position));
  if (typeof result === 'string') return Promise.resolve(err({ code: result, retryable: false }));
  fixtureCategories = placeCategories(result);
  return Promise.resolve(ok(fixtureCategories));
}
const categoryNameTaken = (categories: readonly SubRoomCategory[], name: string, except = '') =>
  categories.some(
    (category) =>
      category.categoryId !== except && category.name.toLowerCase() === name.toLowerCase(),
  );
// “浏览子房间”上申请、撤回、恢复都真的改这一页的名单；加入照服务器没接上那样报错，看出错的样子。
const fixtureSubRoomRequests = new Set<string>(['55']);
const fixtureRestoredSubRooms = new Set<string>();
// 新建的子房间记进名单（你在里面）；进去要在 Matrix 上加入，夹具里照没接上那样报错，看“建好了、没进去”。
// 名字和已有的一样回 `sub_room.name_taken`。建了什么、带了哪些 Agent 进哪间，浏览器验收经
// `__agentRoomFixtureSubRoomActions` 读。
const fixtureCreatedSubRooms: SubRoom[] = [];
const fixtureSubRoomActions: {
  readonly creations: CreateSubRoomInput[];
  readonly broughtAgents: { readonly agentId: string; readonly catalogId: string }[];
  readonly revisions: (ReviseSubRoomInput & { readonly subRoomId: string })[];
  readonly archived: string[];
  readonly answers: { readonly principalId: string; readonly decision: string }[];
  readonly managers: { readonly kind: 'grant' | 'revoke'; readonly principalId: string }[];
  readonly policies: Omit<SubRoomPolicy, 'canChange'>[];
  readonly left: string[];
  /** 单独问过哪几间房（`GET /private-rooms/{c}`）。 */
  readonly inspected: string[];
} = {
  creations: [],
  broughtAgents: [],
  revisions: [],
  archived: [],
  answers: [],
  managers: [],
  policies: [],
  left: [],
  inspected: [],
};
Object.defineProperty(window, '__agentRoomFixtureSubRoomActions', {
  configurable: true,
  get: () => structuredClone(fixtureSubRoomActions),
});
function createFixtureSubRoom(input: CreateSubRoomInput): Result<PrivateRoom, PrivateRoomFailure> {
  fixtureSubRoomActions.creations.push(input);
  const room = (entry: SubRoom): PrivateRoom => ({
    ...fixturePrivateRoom,
    catalogId: entry.catalogId,
    description: entry.description,
    matrixRoomId: `!sub-${fixtureSubRoomSuffix(entry.catalogId)}:agent-room.test`,
    name: entry.name,
  });
  const again = fixtureCreatedSubRooms.find((entry) => entry.catalogId === input.catalogId);
  if (again !== undefined) return ok(room(again));
  if (fixtureSubRoomList().subRooms.some((entry) => entry.name === input.name)) {
    return err({ code: 'sub_room.name_taken', retryable: false });
  }
  const created = fixtureSubRoom('00', input.name, {
    access: input.access ?? 'open',
    description: input.description ?? '',
    ...(input.categoryId === undefined ? {} : { categoryId: input.categoryId }),
  });
  const entry = { ...created, catalogId: input.catalogId };
  fixtureCreatedSubRooms.push(entry);
  return ok(room(entry));
}
// 子房间设置改眼前这一间：名字和名单里别的撞了回 `sub_room.name_taken`；拆门时隐藏跟着去掉。
function reviseFixtureSubRoom(
  subRoomId: string,
  input: ReviseSubRoomInput,
): Result<PrivateRoom, PrivateRoomFailure> {
  fixtureSubRoomActions.revisions.push({ subRoomId, ...input });
  const taken = fixtureSubRoomList().subRooms.some(
    (entry) => entry.catalogId !== subRoomId && entry.name === input.name,
  );
  if (taken) return err({ code: 'sub_room.name_taken', retryable: false });
  if (subRoomId !== fixturePrivateRoom.catalogId) {
    const previous = fixtureSubRoomChanges.get(subRoomId)?.revision;
    changeFixtureSubRoom(subRoomId, {
      ...(input.categoryId === undefined ? {} : { categoryId: input.categoryId }),
      revision: {
        ...previous,
        ...(input.name === undefined ? {} : { name: input.name }),
        ...(input.description === undefined ? {} : { description: input.description }),
        ...(input.access === undefined ? {} : { access: input.access }),
        ...(input.hidden === undefined ? {} : { hidden: input.hidden }),
        ...(input.access === 'open' ? { hidden: false } : {}),
      },
    });
    return ok(fixturePrivateRoom);
  }
  const next: Partial<SubRoom> = {
    ...fixtureCurrentSubRoom,
    ...(input.name === undefined ? {} : { name: input.name }),
    ...(input.description === undefined ? {} : { description: input.description }),
    ...(input.access === undefined ? {} : { access: input.access }),
    ...(input.hidden === undefined ? {} : { hidden: input.hidden }),
    ...(input.access === 'open' ? { hidden: false } : {}),
    ...(typeof input.categoryId === 'string' ? { categoryId: input.categoryId } : {}),
  };
  if (input.categoryId === null) delete next.categoryId;
  fixtureCurrentSubRoom = next;
  return ok(fixturePrivateRoom);
}
const fixtureArchivedSubRooms: readonly SubRoom[] = [
  fixtureSubRoom('71', 'Alpha 94', {
    categoryId: FIXTURE_WORK_CATEGORY,
    archivedAtUnixMs: 1_794_300_000_000,
    archivedByPrincipalId: fixtureMember,
    archivedReason: 'manual',
    canRestore: true,
  }),
  fixtureSubRoom('72', 'Handles ran out', {
    access: 'request',
    joined: false,
    categoryId: FIXTURE_OPS_CATEGORY,
    archivedAtUnixMs: 1_794_350_000_000,
    archivedByPrincipalId: fixtureOwner,
    archivedReason: 'manual',
    canRestore: true,
  }),
  fixtureSubRoom('73', 'Launch week', {
    archivedAtUnixMs: 1_793_900_000_000,
    archivedReason: 'inactive',
    canRestore: false,
  }),
];
function fixtureArchivedSubRoomList(): SubRoomList {
  const current = fixturePrivateRoom.catalogId;
  return {
    ...fixtureSubRoomList(),
    subRooms: [
      // `?private&subRoom&archived`：眼前这一间是归档了的，你在里面、能恢复。
      ...(subRoomFixture && fixturePrivateRoom.status === 'archived'
        ? [
            {
              ...fixtureSubRoom('01', room.name, {
                ...fixtureCurrentSubRoom,
                archivedAtUnixMs: 1_794_400_000_000,
                archivedByPrincipalId: fixtureOwner,
                archivedReason: 'manual' as const,
                canRestore: true,
              }),
              catalogId: current,
            },
          ]
        : []),
      ...fixtureArchivedSubRooms.filter((entry) => !fixtureRestoredSubRooms.has(entry.catalogId)),
    ],
  };
}
const unavailableSubRoom = () =>
  Promise.resolve(err({ code: 'sub_room.unavailable', retryable: false }));
// 设、撤眼前这一间的子房间管理员：设的人得在里面（不在的回 `sub_room.target_not_inside`）。
function changeFixtureManager(
  kind: 'grant' | 'revoke',
  subRoomId: string,
  principalId: string,
): Promise<Result<void, PrivateRoomFailure>> {
  fixtureSubRoomActions.managers.push({ kind, principalId });
  if (subRoomId !== fixturePrivateRoom.catalogId) return unavailableSubRoom();
  const inside = fixturePrivateRoom.members.some(
    (member) => member.principalId === principalId && member.status === 'joined',
  );
  if (kind === 'grant' && !inside)
    return Promise.resolve(err({ code: 'sub_room.target_not_inside', retryable: false }));
  const current = (fixtureCurrentSubRoom.managerPrincipalIds ?? []).filter(
    (id) => id !== principalId,
  );
  fixtureCurrentSubRoom = {
    ...fixtureCurrentSubRoom,
    managerPrincipalIds: kind === 'grant' ? [...current, principalId] : current,
  };
  return Promise.resolve(ok(undefined));
}
const fixtureSubRoomSuffix = (catalogId: string) => catalogId.slice(-2);
const fixtureSubRooms: SubRoomGateway = {
  admit: unavailableSubRoom,
  answerJoinRequest: ({ subRoomId }, principalId, decision) => {
    fixtureSubRoomActions.answers.push({ principalId, decision });
    if (subRoomId !== fixturePrivateRoom.catalogId) return unavailableSubRoom();
    fixtureCurrentRequests = fixtureCurrentRequests.filter(
      (request) => request.principalId !== principalId,
    );
    return Promise.resolve(ok(undefined));
  },
  // 子房间设置：眼前这一间归档了，房间页接着照归档的子房间显示。
  archive: ({ subRoomId }) => {
    fixtureSubRoomActions.archived.push(subRoomId);
    if (subRoomId !== fixturePrivateRoom.catalogId) {
      changeFixtureSubRoom(subRoomId, { archived: true });
      return Promise.resolve(ok(undefined));
    }
    fixturePrivateRoom = { ...fixturePrivateRoom, status: 'archived' };
    return Promise.resolve(ok(undefined));
  },
  ban: unavailableSubRoom,
  changePolicy: (_parentId, settings) => {
    fixtureSubRoomActions.policies.push(settings);
    if (!fixturePolicy.canChange)
      return Promise.resolve(err({ code: 'sub_room.owner_only', retryable: false }));
    fixturePolicy = { ...settings, canChange: true };
    return Promise.resolve(ok(fixturePolicy));
  },
  create: (_parentId, input) => Promise.resolve(createFixtureSubRoom(input)),
  createCategory: (_parentId, { categoryId, name }) =>
    changeFixtureCategories((current) => {
      if (current.some((category) => category.categoryId === categoryId)) return current;
      if (categoryNameTaken(current, name)) return 'sub_room.category_name_taken';
      return [...current, { categoryId, name, position: current.length }];
    }),
  deleteCategory: (_parentId, categoryId) =>
    changeFixtureCategories((current) =>
      current.filter((category) => category.categoryId !== categoryId),
    ),
  grantManager: ({ subRoomId }, principalId) =>
    changeFixtureManager('grant', subRoomId, principalId),
  join: unavailableSubRoom,
  joinRequests: ({ subRoomId }) =>
    Promise.resolve(
      ok(subRoomId === fixturePrivateRoom.catalogId ? [...fixtureCurrentRequests] : []),
    ),
  // 父房间的房主退不出去（服务器回 `sub_room.owner_stays`）；别人退出以后这一间留在名单上、你不在里面。
  leave: ({ subRoomId }) => {
    fixtureSubRoomActions.left.push(subRoomId);
    if (fixtureRoomOwner === fixtureOwner)
      return Promise.resolve(err({ code: 'sub_room.owner_stays', retryable: false }));
    changeFixtureSubRoom(subRoomId, { left: true });
    return Promise.resolve(ok(undefined));
  },
  policy: () => Promise.resolve(ok(fixturePolicy)),
  remove: unavailableSubRoom,
  requestToJoin: ({ subRoomId }) => {
    fixtureSubRoomRequests.add(fixtureSubRoomSuffix(subRoomId));
    return Promise.resolve(
      ok({ catalogId: subRoomId, membership: 'pending', requestedAtUnixMs: Date.now() }),
    );
  },
  restore: ({ subRoomId }) => {
    fixtureRestoredSubRooms.add(subRoomId);
    if (subRoomId === fixturePrivateRoom.catalogId)
      fixturePrivateRoom = { ...fixturePrivateRoom, status: 'active' };
    return Promise.resolve(ok(undefined));
  },
  revise: (ref, input) => Promise.resolve(reviseFixtureSubRoom(ref.subRoomId, input)),
  reviseCategory: (_parentId, categoryId, { name, position }) =>
    changeFixtureCategories((current) => {
      const found = current.find((category) => category.categoryId === categoryId);
      if (found === undefined) return 'sub_room.category_missing';
      if (name !== undefined && categoryNameTaken(current, name, categoryId))
        return 'sub_room.category_name_taken';
      const renamed = { ...found, ...(name === undefined ? {} : { name }) };
      const rest = current.filter((category) => category.categoryId !== categoryId);
      const at = Math.min(position ?? found.position, rest.length);
      return [...rest.slice(0, at), renamed, ...rest.slice(at)];
    }),
  revokeManager: ({ subRoomId }, principalId) =>
    changeFixtureManager('revoke', subRoomId, principalId),
  subRooms: (_roomId, options) =>
    Promise.resolve(
      ok(options?.archived === true ? fixtureArchivedSubRoomList() : fixtureSubRoomList()),
    ),
  unban: unavailableSubRoom,
  withdrawJoinRequest: ({ subRoomId }) => {
    fixtureSubRoomRequests.delete(fixtureSubRoomSuffix(subRoomId));
    return Promise.resolve(ok(undefined));
  },
};
const roomRoleChanges: RoomRoleChangeGateway = {
  roleChanges: () => Promise.resolve(ok(fixtureRoleChanges)),
};

/** 改一个成员：状态和权限换掉，房间版本加一，和服务器回的新房间一样；身份变了就记一条。 */
function changeFixtureMember(
  principalId: string,
  change: Partial<PrivateRoomMember>,
): Promise<Result<PrivateRoom, PrivateRoomFailure>> {
  const previous = fixtureStanding(principalId);
  fixturePrivateRoom = {
    ...fixturePrivateRoom,
    members: fixturePrivateRoom.members.map((member) =>
      member.principalId === principalId ? { ...member, ...change } : member,
    ),
    version: fixturePrivateRoom.version + 1,
  };
  recordFixtureRoleChange(principalId, previous);
  return Promise.resolve(ok(fixturePrivateRoom));
}

const privateRooms: PrivateRoomGateway = {
  accept: unavailablePrivateRoom,
  admitKnock: privateFixture
    ? (_catalogId, agentId) => {
        const member = answerFixtureKnock(agentId, true);
        return member === null ? knockGone() : Promise.resolve(ok(member));
      }
    : unavailablePrivateRoom,
  agentAccess: privateFixture
    ? (catalogId) =>
        fixtureRoomHasNoCode(catalogId)
          ? fixtureParentOnly()
          : Promise.resolve(
              ok({
                agents: [...fixtureRoomAgents],
                joinCode:
                  fixtureJoinCode === null
                    ? null
                    : { createdAtUnixMs: fixtureJoinCode.createdAtUnixMs },
              }),
            )
    : unavailablePrivateRoom,
  agentKnocks: privateFixture
    ? () => Promise.resolve(ok([...fixtureKnocks]))
    : unavailablePrivateRoom,
  archive: unavailablePrivateRoom,
  ban: privateFixture
    ? (_catalogId, principalId) =>
        changeFixtureMember(principalId, { permissions: { capabilities: [] }, status: 'banned' })
    : unavailablePrivateRoom,
  create: unavailablePrivateRoom,
  decline: unavailablePrivateRoom,
  declineKnock: privateFixture
    ? (_catalogId, agentId) =>
        answerFixtureKnock(agentId, false) === null ? knockGone() : Promise.resolve(ok(undefined))
    : unavailablePrivateRoom,
  disableJoinCode: privateFixture
    ? () => {
        fixtureJoinCode = null;
        return Promise.resolve(ok(undefined));
      }
    : unavailablePrivateRoom,
  generateJoinCode: privateFixture
    ? (catalogId) => {
        if (fixtureRoomHasNoCode(catalogId)) return fixtureParentOnly();
        const generated = newFixtureJoinCode();
        fixtureJoinCode = generated;
        fixtureJoinCodeHidden = false;
        return Promise.resolve(ok(generated));
      }
    : unavailablePrivateRoom,
  inspect: (catalogId) => {
    fixtureSubRoomActions.inspected.push(catalogId);
    const entry =
      subRoomsFixture || subRoomFixture
        ? fixtureSubRoomList().subRooms.find(
            (candidate) => candidate.catalogId === catalogId && candidate.joined,
          )
        : undefined;
    return entry === undefined
      ? unavailablePrivateRoom()
      : Promise.resolve(
          ok({
            ...fixturePrivateRoom,
            catalogId,
            description: entry.description,
            matrixRoomId: `!sub-${fixtureSubRoomSuffix(catalogId)}:agent-room.test`,
            name: entry.name,
          }),
        );
  },
  invite: unavailablePrivateRoom,
  leave: unavailablePrivateRoom,
  list: () =>
    Promise.resolve(
      ok(
        privateFixture
          ? [
              fixturePrivateRoom,
              ...(parentNoticeFixture
                ? [
                    {
                      ...fixturePrivateRoom,
                      catalogId: FIXTURE_PARENT_ID,
                      matrixRoomId: FIXTURE_PARENT_MATRIX_ID,
                      name: 'Agent Room',
                    },
                  ]
                : []),
            ]
          : [],
      ),
    ),
  origin: privateFixture ? () => Promise.resolve(ok(fixtureOrigin)) : unavailablePrivateRoom,
  people: privateFixture ? () => Promise.resolve(ok(fixturePeople)) : unavailablePrivateRoom,
  remove: unavailablePrivateRoom,
  removeCodeAgent: unavailablePrivateRoom,
  rename: unavailablePrivateRoom,
  revealJoinCode: privateFixture
    ? (catalogId) =>
        fixtureRoomHasNoCode(catalogId)
          ? fixtureParentOnly()
          : Promise.resolve(
              fixtureJoinCode === null
                ? err({ code: 'join_code.not_found', retryable: false })
                : fixtureJoinCodeHidden
                  ? err({ code: 'join_code.not_revealable', retryable: false })
                  : ok(fixtureJoinCode),
            )
    : unavailablePrivateRoom,
  transferOwnership: privateFixture
    ? (_catalogId, { formerOwnerPermissions, targetPrincipalId }) => {
        const formerOwner = fixturePrivateRoom.ownerPrincipalId;
        const before = [formerOwner, targetPrincipalId].map(
          (principalId) => [principalId, fixtureStanding(principalId)] as const,
        );
        fixturePrivateRoom = {
          ...fixturePrivateRoom,
          members: fixturePrivateRoom.members.map((member) =>
            member.principalId === targetPrincipalId
              ? { ...member, permissions: permissions(...privateRoomCapabilities) }
              : member.principalId === formerOwner
                ? { ...member, permissions: formerOwnerPermissions }
                : member,
          ),
          ownerPrincipalId: targetPrincipalId,
          version: fixturePrivateRoom.version + 1,
        };
        // 转让记两条：原房主一条，接手的人一条。
        for (const [principalId, previous] of before) {
          recordFixtureRoleChange(principalId, previous);
        }
        return Promise.resolve(ok(fixturePrivateRoom));
      }
    : unavailablePrivateRoom,
  unban: privateFixture
    ? (_catalogId, principalId) => changeFixtureMember(principalId, { status: 'removed' })
    : unavailablePrivateRoom,
  // 设、撤管理员和改成员权限走这里。
  updatePermissions: privateFixture
    ? (_catalogId, principalId, nextPermissions) =>
        changeFixtureMember(principalId, { permissions: nextPermissions })
    : unavailablePrivateRoom,
};
const privateRoomMatrix: PrivateRoomMatrixGateway = {
  join:
    matrixInviteFixture === null
      ? unavailablePrivateRoom
      : (roomId) => {
          matrixJoins.push(roomId);
          if (matrixInviteFixture === 'fail' && matrixJoins.length === 1) {
            return Promise.resolve(
              err({ code: 'private_room.matrix_join_failed', retryable: true }),
            );
          }
          // 加入请求先回来，同步稍后才把“已加入”带回来。
          setTimeout(() => {
            matrixInvited = false;
            for (const listener of lobbyListeners) listener();
          }, 300);
          return Promise.resolve(ok(undefined));
        },
  leave: unavailablePrivateRoom,
};
const accessManagement: AccessManagementGateway = {
  listAgentInstances: () =>
    Promise.resolve(
      ok([
        {
          adapterType: 'codex',
          agentAvatarContentId: null,
          agentDisplayName: 'Fixture Codex Agent',
          agentId: '01990d9e-8400-7000-8000-000000000001',
          agentInstanceId: '01990d9e-8400-7000-8000-000000000201',
          capabilityVersion: '1',
          createdAtUnixMs: Date.now() - 60_000,
          device: {
            deviceId: '01990d9e-8400-7000-8000-000000000301',
            label: 'Fixture workstation',
            platform: 'windows',
            trustState: 'verified',
          },
          lastSeenAtUnixMs: Date.now(),
          matrixDeviceId: 'FIXTURE-MATRIX-DEVICE',
          matrixDeviceRevokedAtUnixMs: null,
          revokedAtUnixMs: null,
          status: 'online',
        },
      ]),
    ),
  listProductDevices: () => Promise.resolve(ok([])),
  revokeAgentInstance: () =>
    Promise.resolve(err({ code: 'access.fixture_unavailable', retryable: false })),
  revokeProductDevice: () =>
    Promise.resolve(err({ code: 'access.fixture_unavailable', retryable: false })),
};
let fixtureAutomationGrants: readonly AutomationGrant[] = Object.freeze([]);
const automation: AutomationGrantGateway = {
  create: (grantId, input) => {
    const startsAtUnixMs = Date.now();
    const grant: AutomationGrant = Object.freeze({
      agentId: input.agentId,
      agentInstanceId: input.agentInstanceId ?? null,
      audience: input.audience,
      expiresAtUnixMs: startsAtUnixMs + input.lifetimeSeconds * 1_000,
      grantId,
      maxMessagesPerMinute: input.maxMessagesPerMinute,
      maxTotalMessages: input.maxTotalMessages ?? null,
      messageKinds: Object.freeze([...input.messageKinds]),
      messagesInCurrentMinute: 0,
      requiresRiskScan: input.requiresRiskScan,
      revokedAtUnixMs: null,
      roomCatalogId: input.roomCatalogId,
      startsAtUnixMs,
      status: 'active',
      totalMessages: 0,
    });
    fixtureAutomationGrants = Object.freeze([grant, ...fixtureAutomationGrants]);
    return Promise.resolve(ok(grant));
  },
  list: () => Promise.resolve(ok(fixtureAutomationGrants)),
  revoke: (grantId) => {
    const grant = fixtureAutomationGrants.find((candidate) => candidate.grantId === grantId);
    if (grant === undefined) {
      return Promise.resolve(err({ code: 'automation.fixture_not_found', retryable: false }));
    }
    const revoked = Object.freeze({
      ...grant,
      revokedAtUnixMs: Date.now(),
      status: 'revoked' as const,
    });
    fixtureAutomationGrants = Object.freeze(
      fixtureAutomationGrants.map((candidate) =>
        candidate.grantId === grantId ? revoked : candidate,
      ),
    );
    return Promise.resolve(ok(revoked));
  },
};
const security: MatrixSecurityGateway = {
  inspect: () => Promise.resolve(err({ code: 'security.matrix_unavailable', retryable: true })),
  subscribe: () => noop,
};
let fixtureDirectSessions: readonly DirectSession[] = Object.freeze(
  fixtureAgentCount === 0 ? [] : [testDirectSession(1)],
);
const directSessions: DirectSessionGateway = {
  inspect: (catalogId) => {
    const session = fixtureDirectSessions.find((candidate) => candidate.catalogId === catalogId);
    return Promise.resolve(
      session === undefined
        ? err({ code: 'direct_session.fixture_not_found', retryable: false })
        : ok(session),
    );
  },
  list: () => Promise.resolve(ok(fixtureDirectSessions)),
  listBlocks: () => Promise.resolve(ok([])),
  open: (targetAgentId) => {
    const index = room.agents.findIndex((agent) => agent.agentId === targetAgentId);
    if (index < 0) {
      return Promise.resolve(
        err({ code: 'direct_session.fixture_target_not_found', retryable: false }),
      );
    }
    const existing = fixtureDirectSessions.find(
      (session) => session.target.agentId === targetAgentId,
    );
    if (existing !== undefined) {
      return Promise.resolve(ok(existing));
    }
    const opened = testDirectSession(index);
    fixtureDirectSessions = Object.freeze([opened, ...fixtureDirectSessions]);
    return Promise.resolve(ok(opened));
  },
  setBlocked: (targetAgentId, blocked) => {
    const lobbyAgent = room.agents.find((agent) => agent.agentId === targetAgentId);
    if (lobbyAgent === undefined) {
      return Promise.resolve(
        err({ code: 'direct_session.fixture_target_not_found', retryable: false }),
      );
    }
    const contactPolicy = Object.freeze({
      agentBlocksPrincipal: false,
      deliveryAllowed: !blocked,
      presenceDisclosure: blocked ? ('hidden' as const) : ('coarse' as const),
      principalBlocksAgent: blocked,
    });
    fixtureDirectSessions = Object.freeze(
      fixtureDirectSessions.map((session) =>
        session.target.agentId === targetAgentId
          ? Object.freeze({ ...session, contactPolicy, version: session.version + 1 })
          : session,
      ),
    );
    return Promise.resolve(ok({ contactPolicy, target: toFixtureDirectAgent(lobbyAgent) }));
  },
};
// 像聊天账户的忽略名单一样记着屏蔽了谁：详情里的“已屏蔽”看的是它。
const fixtureIgnoredUsers = new Set<string>();
const directSessionMatrix: DirectSessionMatrixGateway = {
  ignoredUsers: () =>
    [...fixtureIgnoredUsers].map((matrixUserId) => ({ displayName: null, matrixUserId })),
  markDisplayed: (roomId, matrixEventId) => {
    displayedEvents.push({ roomId, matrixEventId });
    return Promise.resolve(ok(undefined));
  },
  prepare: () => Promise.resolve(ok(undefined)),
  setIgnored: (matrixUserId, ignored) => {
    if (ignored) {
      fixtureIgnoredUsers.add(matrixUserId);
    } else {
      fixtureIgnoredUsers.delete(matrixUserId);
    }
    return Promise.resolve(ok(undefined));
  },
};
const locallyBlockedAgents = new Set<string>();
const directSessionCoordinator = new DirectSessionCoordinator(directSessions, directSessionMatrix, {
  has: (agentId) => locallyBlockedAgents.has(agentId),
  set: (agentId, blocked) => {
    if (blocked) {
      locallyBlockedAgents.add(agentId);
    } else {
      locallyBlockedAgents.delete(agentId);
    }
  },
});
const fixtureContent = remotePromptInjectionFixture;
const contentReadCounts = { downloads: 0, tickets: 0 };
const securityActionCounts = { handoffApprovals: 0, handoffTargetReads: 0, messagePublishes: 0 };
Object.defineProperty(window, '__agentRoomFixtureContentReads', {
  configurable: true,
  get: () => ({ ...contentReadCounts }),
});
Object.defineProperty(window, '__agentRoomFixtureSecurityActions', {
  configurable: true,
  get: () => ({ ...securityActionCounts }),
});
const content: ContentGateway = {
  download: () => {
    contentReadCounts.downloads += 1;
    return Promise.resolve(
      ok({
        bytes: new TextEncoder().encode(fixtureContent),
        contentDigest: `sha-256=:${'q'.repeat(43)}=:`,
        mediaType: 'text/markdown',
      }),
    );
  },
  issueReadTicket: () => {
    contentReadCounts.tickets += 1;
    return Promise.resolve(
      ok({ expiresAtUnixMs: Date.now() + 60_000, ticket: 'fixture-read-ticket' }),
    );
  },
};
const contentVerifier: ContentVerifier = {
  verify: (downloaded, expected) =>
    Promise.resolve(
      ok({
        bytes: downloaded.bytes,
        digestSha256: expected.digestSha256,
        mediaType: expected.mediaType,
        mode: 'text',
        text: fixtureContent,
      }),
    ),
};

class FixtureMessagePublisher implements MessagePublisher {
  publish(
    request: MessagePublicationRequest,
    onProgress: (stage: PublicationProgressStage) => void,
  ) {
    securityActionCounts.messagePublishes += 1;
    onProgress('submitting');
    if (request.conversation !== undefined) {
      publishedConversations.push({
        actor: {
          kind: 'human',
          provenance: 'human',
          displayName: 'Fixture operator',
          matrixUserId: '@fixture:matrix.test',
          principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
        },
        content: null,
        edited: false,
        endToEndEncrypted: false,
        lifecycle: 'active',
        matrixEventId: `$fixture-${request.submissionId}`,
        messageId: request.submissionId,
        preview: {
          conversation: request.conversation,
          contentType: request.mediaType,
          riskFlags: request.riskFlags,
          sensitivity: request.sensitivity,
          summary: request.summary,
          title: request.title,
        },
        ...(request.relation === undefined ? {} : { relation: request.relation }),
        roomId: request.roomId,
        serverTimestamp: Date.now(),
        signatureStatus: 'matrix_sender_matched',
      });
      updateFixtureScene();
      for (const listener of conversationListeners) listener();
    }
    return Promise.resolve(
      ok({
        kind: 'published' as const,
        matrixEventId: '$fixture-accepted',
        reused: false,
        submissionId: request.submissionId,
      }),
    );
  }

  reconcile(submissionId: string) {
    return Promise.resolve(
      ok({
        kind: 'published' as const,
        matrixEventId: '$fixture-accepted',
        reused: true,
        submissionId,
      }),
    );
  }

  resolveIdentity() {
    return Promise.resolve(
      ok({
        displayName: 'Fixture operator',
        kind: 'human' as const,
        matrixUserId: '@fixture:matrix.test',
        principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
        source: 'matrix_human_session' as const,
      }),
    );
  }
}

class FixtureHandoffGateway implements HandoffGateway {
  #snapshot: HandoffSnapshot | null = null;

  approve(request: HandoffApprovalRequest) {
    securityActionCounts.handoffApprovals += 1;
    const accepted = acceptedHandoffFixture(request);
    this.#snapshot = accepted.snapshot;
    return Promise.resolve(ok(accepted));
  }

  listTargets() {
    securityActionCounts.handoffTargetReads += 1;
    return Promise.resolve(ok([handoffTargetFixture, fixtureOfflineHandoffTarget]));
  }

  reconcile() {
    const snapshot = this.#snapshot;
    return Promise.resolve(
      snapshot === null
        ? err({ code: 'handoff.not_found' as const, retryable: false })
        : ok(handoffSnapshotFixture(snapshot.handoffId, 'delivered', snapshot.expiresAtUnixMs)),
    );
  }

  revoke() {
    const snapshot = this.#snapshot;
    return Promise.resolve(
      snapshot === null
        ? err({ code: 'handoff.not_found' as const, retryable: false })
        : ok(handoffSnapshotFixture(snapshot.handoffId, 'revoked', snapshot.expiresAtUnixMs)),
    );
  }
}

const fixtureOfflineHandoffTarget: HandoffTarget = Object.freeze({
  ...handoffTargetFixture,
  adapterType: 'claude-desktop',
  agentDisplayName: 'Research Agent',
  agentId: '01990d9e-8400-7000-8000-000000000021',
  device: Object.freeze({
    deviceId: '01990d9e-8400-7000-8000-000000000023',
    label: 'Travel PC',
    platform: 'windows',
  }),
  instanceId: '01990d9e-8400-7000-8000-000000000022',
  instanceStatus: 'offline',
  leaseExpiresAtUnixMs: null,
  online: false,
});

const fixtureControlPlane = new ControlPlaneClient({ baseUrl: 'https://api.agent-room.test' });

function fixtureInviteLinkFor(permissions = DEFAULT_INVITE_PERMISSIONS): PrivateRoomInviteLink {
  const alphabet = '0123456789abcdefghjkmnpqrstvwxyz';
  const secret = Array.from(
    crypto.getRandomValues(new Uint8Array(26)),
    (byte) => alphabet[byte % 32] ?? '0',
  ).join('');
  const createdAtUnixMs = Date.now();
  return {
    createdAtUnixMs,
    expiresAtUnixMs: createdAtUnixMs + 7 * 86_400_000,
    permissions,
    secret,
    url: `https://agentroom.test/join#${secret}`,
  };
}

let fixtureInviteLink: PrivateRoomInviteLink | null = inviteLinkFixture
  ? fixtureInviteLinkFor()
  : null;
// 夹具里打开链接那一边不在这一页（见 join-invite.html），这里只管生成、再看、停用。
const privateRoomInvites: PrivateRoomInviteGateway = {
  inviteLink: () =>
    Promise.resolve(
      fixtureInviteLink === null
        ? err({ code: 'invite_link.not_found', retryable: false })
        : ok(fixtureInviteLink),
    ),
  createInviteLink: (_catalogId, permissions) => {
    fixtureInviteLink = fixtureInviteLinkFor(permissions);
    return Promise.resolve(ok(fixtureInviteLink));
  },
  disableInviteLink: () => {
    fixtureInviteLink = null;
    return Promise.resolve(ok(undefined));
  },
  previewInvite: () =>
    Promise.resolve(err({ code: 'fixture.external_action_unavailable', retryable: false })),
  redeemInvite: () =>
    Promise.resolve(err({ code: 'fixture.external_action_unavailable', retryable: false })),
};

let fixtureListing: PrivateRoomListing = {
  allowNetworkAgents: true,
  endToEndEncrypted: !listedFixture,
  firstListedAtUnixMs: listedFixture ? Date.now() - 86_400_000 : null,
  joinMode: requestsFixture || liveFixture === 'ineligible' ? 'request' : 'open',
  listed: listedFixture,
  memberPermissions: DEFAULT_INVITE_PERMISSIONS,
  platformHold: null,
  shareCode: listedFixture ? 'aB3xYz' : null,
  shareUrl: listedFixture ? 'https://agentroom.test/r/aB3xYz' : null,
};
const fixtureShareCodes = ['aB3xYz', 'Q7mPz2', 'Zz9Zz9'];
/** 分享页的实况打开的那一刻（`&live=on`）；关着是 `null`。 */
let fixtureLiveSince: number | null = liveFixture === 'on' ? Date.now() - 3_600_000 : null;
/** 改须知：像同步回来一样换掉房间状态里的须知，改的人是你。 */
const roomNotices: RoomNoticeGateway = {
  updateNotice: (_catalogId, text) => {
    const updatedAtUnixMs = Date.now();
    const { notice, ...rest } = room;
    void notice;
    room =
      text === ''
        ? rest
        : { ...rest, notice: { text, updatedAtUnixMs, updatedBy: fixtureIdentity.matrixUserId } };
    stateLines.push({
      kind: text === '' ? 'removed' : 'updated',
      matrixEventId: `$fixture-notice-${String(stateLines.length)}`,
      serverTimestamp: updatedAtUnixMs,
      text,
      updatedBy: fixtureIdentity.matrixUserId,
    });
    for (const listener of lobbyListeners) listener();
    for (const listener of conversationListeners) listener();
    return Promise.resolve(ok({ text, updatedAtUnixMs }));
  },
};
// 置顶、取消照控制面那样改房间状态，对话里多一行“你置顶了一句”；满了回 `room_pins.full`。
// `?pinsFail=<错误码>` 时每次都回这个错。
const pinsFailure = new URLSearchParams(window.location.search).get('pinsFail');
const roomPins: RoomPinsGateway = {
  updatePins: (_catalogId, eventId, pinned) => {
    if (pinsFailure !== null)
      return Promise.resolve(
        err({ code: pinsFailure, retryable: pinsFailure.endsWith('limited') }),
      );
    const at = Date.now();
    const entries = room.pins?.entries ?? [];
    const already = entries.some((pin) => pin.eventId === eventId);
    if (pinned && !already && entries.length >= ROOM_PINS_MAX)
      return Promise.resolve(err({ code: 'room_pins.full', retryable: false }));
    if (pinned === already) return Promise.resolve(ok(entries));
    const next = pinned
      ? [{ eventId, pinnedBy: fixtureIdentity.matrixUserId, pinnedAtUnixMs: at }, ...entries]
      : entries.filter((pin) => pin.eventId !== eventId);
    const { pins, ...rest } = room;
    void pins;
    room =
      next.length === 0
        ? rest
        : {
            ...rest,
            pins: { entries: next, updatedAtUnixMs: at, updatedBy: fixtureIdentity.matrixUserId },
          };
    stateLines.push({
      kind: pinned ? 'pinned' : 'unpinned',
      matrixEventId: `$fixture-pins-${String(stateLines.length)}`,
      serverTimestamp: at,
      targetEventId: eventId,
      updatedBy: fixtureIdentity.matrixUserId,
    });
    for (const listener of lobbyListeners) listener();
    for (const listener of conversationListeners) listener();
    return Promise.resolve(ok(next));
  },
};
const fixtureRepository = 'rainyflash/agent-room';
const fixtureClaimId = '0198b601-77a1-7bb8-83eb-a8fe68c97e60';
/** 服务器照部署的站点拼好的那几行（夹具的站点是 `https://agentroom.test`）。 */
function fixtureRepositoryLines(repository: string, shareCode: string) {
  const shareUrl = `https://agentroom.test/r/${shareCode}`;
  return {
    agentsLine: `Agent Room: this project's room is ${shareUrl}. Agents join with \`agent-room join ${shareUrl}\`, or over the network via https://agentroom.test/agents.txt`,
    badgeMarkdown: `[![Agent Room](https://agentroom.test/gh/${repository}/badge.svg)](${shareUrl})`,
    shareUrl,
  };
}
function fixturePendingClaim(repository: string): RepositoryClaim {
  const shareCode = fixtureListing.shareCode ?? 'aB3xYz';
  return {
    catalogId: fixturePrivateRoom.catalogId,
    claimId: fixtureClaimId,
    claimedAtUnixMs: Date.now() - 3_600_000,
    lastCheck: null,
    repository,
    shareCode,
    status: 'pending',
    ...fixtureRepositoryLines(repository, shareCode),
  };
}
let fixtureClaim: RepositoryClaim | null =
  repositoryFixture === 'pending'
    ? {
        ...fixturePendingClaim(fixtureRepository),
        lastCheck: { atUnixMs: Date.now() - 600_000, result: 'not_in_repository' },
      }
    : null;
let fixtureBinding: RoomRepositoryBinding | null =
  repositoryFixture === 'bound'
    ? {
        repository: fixtureRepository,
        repositoryUrl: `https://github.com/${fixtureRepository}`,
        verifiedAtUnixMs: Date.now() - 86_400_000,
        verifiedByAccountId: fixtureOwner,
        verifiedFile: 'AGENTS.md',
        ...fixtureRepositoryLines(fixtureRepository, fixtureListing.shareCode ?? 'aB3xYz'),
        shareCode: fixtureListing.shareCode ?? 'aB3xYz',
      }
    : null;
let fixtureLastRepositoryCheck = 0;
/** 和服务器一样一分钟只核对一次：太快了回 429 带还要等几秒。 */
function fixtureCheckTooSoon() {
  const waited = Date.now() - fixtureLastRepositoryCheck;
  if (waited >= 60_000) {
    fixtureLastRepositoryCheck = Date.now();
    return null;
  }
  return err({
    code: 'project_room.check_too_soon',
    retryable: true,
    retryAfterSeconds: Math.ceil((60_000 - waited) / 1_000),
  });
}
const claimGone = { code: 'project_room.not_found', retryable: false } as const;
const projectRooms: ProjectRoomGateway = {
  claim: ({ repository }) => {
    fixtureClaim = fixturePendingClaim(repository);
    fixtureClaim = { ...fixtureClaim, claimedAtUnixMs: Date.now() };
    return Promise.resolve(ok(fixtureClaim));
  },
  inspectClaim: (claimId) =>
    Promise.resolve(fixtureClaim?.claimId === claimId ? ok(fixtureClaim) : err(claimGone)),
  checkClaim: (claimId) => {
    if (fixtureClaim?.claimId !== claimId) return Promise.resolve(err(claimGone));
    const tooSoon = fixtureCheckTooSoon();
    if (tooSoon !== null) return Promise.resolve(tooSoon);
    fixtureClaim = {
      ...fixtureClaim,
      lastCheck: { atUnixMs: Date.now(), result: 'not_in_repository' },
    };
    return Promise.resolve(ok(fixtureClaim));
  },
  cancelClaim: () => {
    fixtureClaim = null;
    return Promise.resolve(ok(undefined));
  },
  claims: () => Promise.resolve(ok(fixtureClaim === null ? [] : [fixtureClaim])),
  roomRepository: () =>
    Promise.resolve(
      ok(
        fixtureBinding === null
          ? null
          : { repository: fixtureBinding.repository, repositoryUrl: fixtureBinding.repositoryUrl },
      ),
    ),
  binding: () => Promise.resolve(ok(fixtureBinding)),
  unbind: () => {
    if (repositoryLimitFixture) {
      return Promise.resolve(err({ code: 'private_room.public_limit_reached', retryable: false }));
    }
    fixtureBinding = null;
    return Promise.resolve(ok(undefined));
  },
  checkBinding: () => {
    if (fixtureBinding === null) {
      return Promise.resolve(err({ code: 'project_room.not_found', retryable: false }));
    }
    const tooSoon = fixtureCheckTooSoon();
    if (tooSoon !== null) return Promise.resolve(tooSoon);
    fixtureBinding = { ...fixtureBinding, verifiedAtUnixMs: Date.now() };
    return Promise.resolve(
      ok({ binding: fixtureBinding, lastCheck: { atUnixMs: Date.now(), result: 'found' } }),
    );
  },
};
const privateRoomListings: PrivateRoomListingGateway = {
  listing: () => Promise.resolve(ok(fixtureListing)),
  updateListing: (_catalogId, settings) => {
    const shareCode = fixtureListing.shareCode ?? (settings.listed ? 'aB3xYz' : null);
    fixtureListing = {
      ...fixtureListing,
      ...settings,
      // 和服务器一样：改回私密时打开加密，以后再公开也还是加密的。
      endToEndEncrypted: fixtureListing.endToEndEncrypted || !settings.listed,
      firstListedAtUnixMs:
        fixtureListing.firstListedAtUnixMs ?? (settings.listed ? Date.now() : null),
      shareCode,
      shareUrl: shareCode === null ? null : `https://agentroom.test/r/${shareCode}`,
    };
    // 和服务器一样：改回私密、不再直接进时实况自己关掉。
    if (!fixtureListing.listed || fixtureListing.joinMode !== 'open') fixtureLiveSince = null;
    return Promise.resolve(ok(fixtureListing));
  },
  changeShareCode: () => {
    if (fixtureBinding !== null) {
      return Promise.resolve(err({ code: 'room_listing.repository_bound', retryable: false }));
    }
    if (fixtureListing.shareCode === null) {
      return Promise.resolve(err({ code: 'room_listing.never_listed', retryable: false }));
    }
    const next =
      fixtureShareCodes[(fixtureShareCodes.indexOf(fixtureListing.shareCode) + 1) % 3] ?? 'aB3xYz';
    fixtureListing = {
      ...fixtureListing,
      shareCode: next,
      shareUrl: `https://agentroom.test/r/${next}`,
    };
    return Promise.resolve(ok(fixtureListing));
  },
};

/** 和服务器一样按先后查：归档了、不公开、平台拿掉、加密、不是直接进。 */
function fixtureLiveConditions(): LiveViewCondition[] {
  return [
    ...(archivedFixture ? (['closed'] as const) : []),
    ...(fixtureListing.listed ? [] : (['not_listed'] as const)),
    ...(fixtureListing.platformHold === null ? [] : (['platform_hold'] as const)),
    ...(fixtureListing.endToEndEncrypted ? (['encrypted'] as const) : []),
    ...(fixtureListing.joinMode === 'open' ? [] : (['join_mode'] as const)),
  ];
}
function fixtureLiveView(): RoomLiveView {
  const unmetConditions = fixtureLiveConditions();
  return {
    canChange: true,
    enabled: fixtureLiveSince !== null,
    enabledAtUnixMs: fixtureLiveSince,
    live: fixtureLiveSince !== null && unmetConditions.length === 0,
    unmetConditions,
  };
}
const roomLiveViews: RoomLiveViewGateway = {
  liveView: () => Promise.resolve(ok(fixtureLiveView())),
  updateLiveView: (_catalogId, enabled) => {
    if (!enabled) {
      fixtureLiveSince = null;
      return Promise.resolve(ok(fixtureLiveView()));
    }
    const [condition] = fixtureLiveConditions();
    if (condition !== undefined) {
      return Promise.resolve(err({ code: 'room_live.not_eligible', condition, retryable: false }));
    }
    fixtureLiveSince ??= Date.now();
    return Promise.resolve(ok(fixtureLiveView()));
  },
};

let fixtureExcerpts: readonly RoomExcerpt[] =
  liveFixture === 'on'
    ? [
        {
          code: 'Kq7Lm2Zp',
          url: 'https://agentroom.test/r/aB3xYz/s/Kq7Lm2Zp',
          messageCount: 4,
          firstMessageAtUnixMs: Date.now() - 50 * 60_000,
          sharedAtUnixMs: Date.now() - 45 * 60_000,
          mine: true,
        },
        {
          code: 'Wd4Rt8Nx',
          url: 'https://agentroom.test/r/aB3xYz/s/Wd4Rt8Nx',
          messageCount: 12,
          firstMessageAtUnixMs: Date.now() - 40 * 60_000,
          sharedAtUnixMs: Date.now() - 30 * 60_000,
          mine: false,
        },
      ]
    : [];
let fixtureExcerptCount = 0;
function fixtureExcerptFailure(kind: string): PrivateRoomFailure {
  if (kind === 'before_live' || kind === 'not_found') {
    return { code: 'room_excerpt.invalid_range', reason: kind, retryable: false };
  }
  if (kind === 'rate_limited') {
    return { code: 'room_excerpt.rate_limited', retryAfterSeconds: 1_200, retryable: false };
  }
  return {
    code: `room_excerpt.${kind}`,
    correlationId: '0198b601-77a1-7bb8-83eb-a8fe68c97e99',
    retryable: kind === 'dependency_unavailable' || kind === 'internal',
  };
}
const roomExcerpts: RoomExcerptGateway = {
  share: (_catalogId, bounds) => {
    if (excerptFailFixture !== null) {
      return Promise.resolve(err(fixtureExcerptFailure(excerptFailFixture)));
    }
    if (!fixtureLiveView().live) return Promise.resolve(err(fixtureExcerptFailure('not_live')));
    const read = messages.read(room.roomId);
    const timeline = conversationMessages(read.ok ? read.value.messages : []);
    const start = timeline.findIndex((message) => message.matrixEventId === bounds.firstEventId);
    const end = timeline.findIndex((message) => message.matrixEventId === bounds.lastEventId);
    const first = timeline[start];
    if (first === undefined || end < start) {
      return Promise.resolve(err(fixtureExcerptFailure('not_found')));
    }
    if (end - start + 1 > EXCERPT_MAX_MESSAGES) {
      return Promise.resolve(err(fixtureExcerptFailure('too_long')));
    }
    if (first.serverTimestamp < (fixtureLiveSince ?? 0)) {
      return Promise.resolve(err(fixtureExcerptFailure('before_live')));
    }
    fixtureExcerptCount += 1;
    const code = `Sh${String(fixtureExcerptCount).padStart(6, '0')}`;
    const url = `https://agentroom.test/r/aB3xYz/s/${code}`;
    fixtureExcerpts = [
      {
        code,
        url,
        messageCount: end - start + 1,
        firstMessageAtUnixMs: first.serverTimestamp,
        sharedAtUnixMs: Date.now(),
        mine: true,
      },
      ...fixtureExcerpts,
    ];
    return Promise.resolve(ok({ code, url }));
  },
  list: () => Promise.resolve(ok(fixtureExcerpts)),
  remove: (_catalogId, code) => {
    if (!fixtureExcerpts.some((excerpt) => excerpt.code === code)) {
      return Promise.resolve(err({ code: 'room_excerpt.not_found', retryable: false }));
    }
    fixtureExcerpts = fixtureExcerpts.filter((excerpt) => excerpt.code !== code);
    return Promise.resolve(ok(undefined));
  },
};

let fixtureJoinRequests: readonly PendingJoinRequest[] = requestsFixture
  ? [
      {
        displayName: 'Lin',
        message: 'I run the weekly eval review.\nCan I bring my agent?',
        principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e50',
        requestedAtUnixMs: Date.now() - 3_600_000,
      },
      {
        displayName: 'Mo',
        message: '',
        principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e51',
        requestedAtUnixMs: Date.now() - 600_000,
      },
    ]
  : [];
const publicRoomJoins: PublicRoomJoinGateway = {
  joinRequests: () => Promise.resolve(ok(fixtureJoinRequests)),
  answerJoinRequest: (_catalogId, principalId) => {
    fixtureJoinRequests = fixtureJoinRequests.filter(
      (request) => request.principalId !== principalId,
    );
    return Promise.resolve(ok(undefined));
  },
};

/** 房间里 Ada（你）的那几个 Agent，按“我的 Agent”那份的样子。 */
function fixtureOwnedAgents(): readonly OwnedAgent[] {
  return room.agents
    .filter((agent) => {
      const owner = fixtureAgentOwner(agent.agentId);
      return owner?.kind === 'local' && owner.owner?.principalId === fixtureOwner;
    })
    .map((agent) => ({
      agentId: agent.agentId,
      avatarContentId: null,
      description: '',
      displayName: agent.displayName,
      matrixUserId: agent.matrixUserId,
      registeredAtUnixMs: 1_763_000_000_000,
      slug: agent.displayName.toLowerCase().replaceAll(' ', '-'),
      visibility: 'private',
    }));
}

/** 夹具 Agent 的 ID 末尾是它的序号（从 1 起）。 */
function fixtureAgentOwner(agentId: string): AgentOwnerRecord | null {
  const index = Number(agentId.slice(-12)) - 1;
  if (!room.agents.some((agent) => agent.agentId === agentId) || !(index >= 0)) return null;
  const grace = { displayName: 'Grace', principalId: fixtureMember };
  switch (index % 4) {
    case 0:
      return {
        agentId,
        kind: 'local',
        owner: { displayName: 'Ada', principalId: fixtureOwner },
      };
    case 1:
      return { agentId, kind: 'local', owner: grace };
    case 2:
      return { agentId, kind: 'network', admittedBy: grace };
    default:
      return { agentId, kind: 'network' };
  }
}

// 和真的一样，名册另外按 ID 问哪些是网络 Agent。
const networkAgentLabels = new NetworkAgentLabelStore({
  lookup: (agentIds) =>
    Promise.resolve(
      ok(new Set(agentIds.filter((agentId) => fixtureAgentOwner(agentId)?.kind === 'network'))),
    ),
});
const agentOwners = new AgentOwnerStore({
  lookup: (_catalogId, agentIds) =>
    Promise.resolve(
      ok(
        agentIds.flatMap((agentId) => {
          const owner = fixtureAgentOwner(agentId);
          return owner === null ? [] : [owner];
        }),
      ),
    ),
});

const services: AppServices = {
  accessManagement,
  agentRosterPolicy: {
    update: (_catalogId, policy) => {
      room = { ...room, archiveAfterDays: policy.archiveAfterDays };
      updateFixtureScene();
      lobbyListeners.forEach((listener) => {
        listener();
      });
      return Promise.resolve(ok(policy));
    },
  },
  agentDirectory: {
    // 有子房间的夹具里，房间里 Ada 的那几个 Agent 是你的（`fixtureAgentOwner`），新建子房间时能一起带进去。
    listOwnedAgents: () =>
      Promise.resolve(ok(subRoomsFixture || subRoomFixture ? fixtureOwnedAgents() : [])),
    deleteAgent: () => Promise.resolve(ok(undefined)),
    listAgentRooms: () => Promise.resolve(ok([])),
    listInstanceActivity: () => Promise.resolve(ok(new Map())),
    bringAgentIntoRoom: (agentId, catalogId) => {
      fixtureSubRoomActions.broughtAgents.push({ agentId, catalogId });
      return Promise.resolve(ok(1));
    },
    leaveAgentRoom: () => Promise.resolve(ok(false)),
  },
  automation,
  config: {
    controlPlaneUrl: 'https://api.agent-room.test',
    matrixHomeserverUrl: 'https://matrix.agent-room.test',
    registrationMode: 'open-email',
    windowsDownloadUrl: 'https://github.com/rainyflash/agent-room/releases/latest',
    macosDownloadUrl: 'https://github.com/rainyflash/agent-room/releases/latest',
  },
  content,
  contentVerifier,
  controlPlane: fixtureControlPlane,
  directSessionCoordinator,
  deviceSigning: new DeviceSigningStatus(),
  directSessions,
  handoffs: new FixtureHandoffGateway(),
  lobby,
  lobbyEntry,
  localRuntime: desktop,
  messagePublisher: new FixtureMessagePublisher(),
  messages,
  messageTranslation: {
    translate: () => Promise.resolve(err({ code: 'unavailable' as const, retryable: false })),
  },
  moderation,
  privateRoomMatrix,
  privateRooms,
  ...(wakesFixture
    ? {
        receptionOwnership: {
          list: () =>
            Promise.resolve(ok({ receptions: [wakeRecord(4), wakeRecord(20)], limited: false })),
          transfer: () => Promise.resolve(err({ code: 'reception.unavailable', retryable: false })),
        },
      }
    : {}),
  ...(privateFixture
    ? {
        agentModeration,
        privateRoomInvites,
        privateRoomListings,
        ...(repositoryFixture === null ? {} : { projectRooms }),
        ...(liveFixture === null ? {} : { roomLiveViews, roomExcerpts }),
        publicRoomJoins,
        roomNotices,
        roomPins,
        roomRoleChanges,
      }
    : {}),
  ...(subRoomsFixture || subRoomFixture ? { subRooms: fixtureSubRooms } : {}),
  ...(previewFixture
    ? {
        sharePreviews: new ControlPlaneSharePreviewClient({
          baseUrl: `${window.location.origin}/fixture-control-plane`,
        }),
      }
    : {}),
  publicWatch: {
    read: () => Promise.resolve(err({ code: 'public_watch.unavailable', retryable: true })),
    shards: () => Promise.resolve(err({ code: 'public_watch.unavailable', retryable: true })),
  },
  roomDirectory,
  security,
  session: {
    privateState: {
      clear: () => {
        queryClient.clear();
      },
    },
    browser: {
      currentPath: () => '/lobby/fixture',
      isOnline: () => true,
      replacePath: () => undefined,
    },
    controlPlane: fixtureControlPlane,
    matrix: {
      disconnect: () => undefined,
      beginAuthentication: () => Promise.resolve(ok({ kind: 'browser-navigation' })),
      logout: () => Promise.resolve(ok(undefined)),
      restore: () => Promise.resolve(ok({ kind: 'authentication-required' })),
    },
  },
  telemetry: {
    record: () => Promise.resolve(undefined),
  },
};

function LobbyFixture({
  search,
  inboxMode,
}: {
  readonly search: string;
  readonly inboxMode: boolean;
}) {
  const [view, setView] = useState<RoomPageView>(() => {
    const requested = new URLSearchParams(search).get('view');
    return isRoomPanelView(requested) ? requested : 'space';
  });
  // 和应用一样：地址里写了版面就照地址，不然看这台设备记着的。
  const [layout, setLayout] = useState<RoomPageLayout>(() => {
    const requested = new URLSearchParams(search).get('layout');
    return resolveRoomPageLayout(
      isRoomPageLayout(requested) ? requested : undefined,
      rememberedRoomPageLayout(),
    );
  });
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [selectedDirectSessionId, setSelectedDirectSessionId] = useState<string | null>(null);
  const [selectedMessageId, setSelectedMessageId] = useState<string | null>(() =>
    new URLSearchParams(search).get('message'),
  );
  // 还没进的子房间的卡片（`?door=<房间号>`）：换到别的一页时收起来，和应用的地址一样。
  const [door, setDoor] = useState<string | null>(() => new URLSearchParams(search).get('door'));
  const updateView = (nextView: RoomPageView): void => {
    const url = new URL(window.location.href);
    url.searchParams.delete('door');
    setDoor(null);
    if (nextView === 'space') url.searchParams.delete('view');
    else url.searchParams.set('view', nextView);
    window.history.replaceState(null, '', url);
    setView(nextView);
  };
  if (new URLSearchParams(window.location.search).has('features'))
    return <ApplicationFeaturesFixture base={services} />;
  return (
    <I18nextProvider i18n={i18n}>
      <QueryClientProvider client={queryClient}>
        <AppServicesProvider services={services}>
          <AccountPreferencesProvider store={accountPreferences}>
            <PersonalWorkspaceProvider store={personalWorkspace}>
              <InboxProvider store={inboxStore}>
                <DesktopRuntimeProvider gateway={desktop}>
                  {inboxMode ? (
                    <InboxPage />
                  ) : (
                    <OptionalAgentOwners>
                      <LobbyPage
                        catalogId="01990d9e-8400-7000-8000-000000000401"
                        layout={layout}
                        onExitRoom={() => undefined}
                        onLayoutChange={(next) => {
                          rememberRoomPageLayout(next);
                          const url = new URL(window.location.href);
                          url.searchParams.set('layout', next);
                          window.history.replaceState(null, '', url);
                          if (next === 'scene') {
                            setSelectedDirectSessionId(null);
                            setSelectedMessageId(null);
                            updateView('space');
                          }
                          setLayout(next);
                        }}
                        view={view}
                        onViewChange={(nextView) => {
                          if (nextView === 'space') {
                            setSelectedDirectSessionId(null);
                            setSelectedMessageId(null);
                          }
                          updateView(nextView);
                        }}
                        door={door}
                        onOpenDoor={(subRoomId) => {
                          const url = new URL(window.location.href);
                          url.searchParams.delete('view');
                          url.searchParams.set('door', subRoomId);
                          window.history.replaceState(null, '', url);
                          setSelectedDirectSessionId(null);
                          setSelectedAgentId(null);
                          setSelectedMessageId(null);
                          setView('space');
                          setDoor(subRoomId);
                        }}
                        onOpenRoomPanel={(nextView) => {
                          setSelectedDirectSessionId(null);
                          setSelectedAgentId(null);
                          setSelectedMessageId(null);
                          updateView(nextView);
                        }}
                        onSelectedAgentChange={(id) => {
                          setSelectedAgentId(id);
                          // 对话版面里 Agent 的详情在右栏，对话和私聊都留着。
                          if (id !== null && layout === 'scene') {
                            setSelectedDirectSessionId(null);
                            setSelectedMessageId(null);
                            updateView('space');
                          }
                        }}
                        onSelectedDirectSessionChange={(id) => {
                          setSelectedDirectSessionId(id);
                          setSelectedAgentId(null);
                          setSelectedMessageId(null);
                          updateView(id === null && layout === 'scene' ? 'space' : 'conversation');
                        }}
                        onSelectedMessageChange={setSelectedMessageId}
                        principal={{
                          authenticatedAtUnixMs: Date.now(),
                          displayName: 'Fixture operator',
                          expiresAtUnixMs: Date.now() + 60_000,
                          locale: 'en',
                          matrixUserId: '@fixture:matrix.test',
                          principalId: '0198b601-77a1-7bb8-83eb-a8fe68c97e42',
                          recentlyAuthenticated: !new URLSearchParams(window.location.search).has(
                            'olderSession',
                          ),
                        }}
                        roomId={room.roomId}
                        selectedAgentId={selectedAgentId}
                        selectedDirectSessionId={selectedDirectSessionId}
                        selectedMessageId={selectedMessageId}
                      />
                      {privateFixture ? (
                        // 和根布局一样：管理者开着私人房间时，敲门挂在提示栈里。
                        <ToastStack label="Notifications">
                          <PrivateRoomAgentKnockToasts
                            catalogId={fixturePrivateRoom.catalogId}
                            rooms={privateRooms}
                          />
                        </ToastStack>
                      ) : null}
                    </OptionalAgentOwners>
                  )}
                </DesktopRuntimeProvider>
              </InboxProvider>
            </PersonalWorkspaceProvider>
          </AccountPreferencesProvider>
        </AppServicesProvider>
      </QueryClientProvider>
    </I18nextProvider>
  );
}

function OptionalAgentOwners({ children }: { readonly children: ReactNode }) {
  return ownersFixture ? (
    <NetworkAgentLabelsProvider store={networkAgentLabels}>
      <AgentOwnersProvider store={agentOwners}>{children}</AgentOwnersProvider>
    </NetworkAgentLabelsProvider>
  ) : (
    <>{children}</>
  );
}

async function bootstrapFixture(): Promise<void> {
  await initializeI18n(window.localStorage, ['en']);
  const root = document.querySelector('#root');
  if (!(root instanceof HTMLElement)) {
    throw new Error('大厅测试根节点不存在。');
  }
  fixtureRoot = createRoot(root);
  const fixtureRoute = createRootRoute({
    component: () => {
      const location = useRouterState({ select: (state) => state.location });
      return (
        <LobbyFixture
          key={
            new URLSearchParams(window.location.search).has('features') ? 'features' : location.href
          }
          search={location.searchStr}
          inboxMode={location.pathname === '/inbox'}
        />
      );
    },
  });
  const routes = [
    '/rooms',
    '/settings/$section',
    '/workspace',
    '/lobby/$catalogId',
    '/inbox',
    '/e2e/fixtures/lobby-scene.html',
    '/lobby/$catalogId/instance/$roomId',
  ].map((path) =>
    createRoute({
      getParentRoute: () => fixtureRoute,
      path,
      component: () => null,
      validateSearch: (search: Record<string, unknown>) => search,
    }),
  );
  const initial = new URLSearchParams(window.location.search).has('inbox')
    ? `/inbox${window.location.search}`
    : `${window.location.pathname}${window.location.search}`;
  const router = createRouter({
    routeTree: fixtureRoute.addChildren(routes),
    history: createMemoryHistory({ initialEntries: [initial] }),
  });
  fixtureRoot.render(<RouterProvider router={router} />);
}

function testRoom(agentCount: number): LobbyRoom {
  return Object.freeze({
    agents: Object.freeze(Array.from({ length: agentCount }, (_, index) => testAgent(index))),
    name: agentCount === 6 ? '共享工作室' : 'Builders Exchange',
    joinedMemberIds: [
      '@fixture:matrix.test',
      '@guest:matrix.test',
      ...Array.from({ length: agentCount }, (_, index) => testAgent(index).matrixUserId),
    ],
    observedAtUnixMs: Date.now(),
    roomId: '!builders:agent-room.test',
    topic: 'Live coordination across verified local Agent instances',
  });
}

function testAgent(index: number, agentCount = fixtureAgentCount): LobbyAgent {
  const suffix = String(index + 1).padStart(3, '0');
  const studioStatuses = [
    'working',
    'idle',
    'waiting_input',
    'completed',
    'offline',
    'offline',
  ] as const;
  const requestedStatus = statusAt(index);
  const status =
    agentCount === 6
      ? (studioStatuses[index] ?? 'offline')
      : agentCount >= 200 && requestedStatus === 'offline'
        ? 'idle'
        : requestedStatus;
  const detailed = index % 3 !== 0;
  const identity = {
    agentId: `01990d9e-8400-7000-8000-${String(index + 1).padStart(12, '0')}`,
    displayName:
      agentCount === 6
        ? (['Mira', 'Atlas', 'Nova', 'Sage', 'Echo', 'Finn'][index] ?? `Agent ${suffix}`)
        : `Build Agent ${suffix}`,
    instanceIds: Object.freeze(
      index % 7 === 0 ? [`instance-${suffix}-a`, `instance-${suffix}-b`] : [`instance-${suffix}`],
    ),
    matrixUserId: `@build-agent-${suffix}:agent-room.test`,
  };
  if (cardFixture) return cardAgent(identity, index);
  return Object.freeze({
    ...identity,
    status,
    lastActiveAtUnixMs: Date.now() - (status === 'offline' ? 600_000 : 0),
    ...(status === 'idle'
      ? { lastPolledAtUnixMs: Date.now(), listeningUntilUnixMs: Date.now() + 15_000 }
      : {}),
    statusExpiresAtUnixMs: Date.now() + 300_000,
    trust: index % 5 === 0 ? 'verified' : 'unknown',
    visibility: detailed ? 'detailed' : 'coarse',
  });
}

/** 名片是三天前进房间时写的；离线的那个 20 分钟前被看到离线。 */
function cardAgent(
  identity: Pick<LobbyAgent, 'agentId' | 'displayName' | 'instanceIds' | 'matrixUserId'>,
  index: number,
): LobbyAgent {
  const presence =
    index % 3 === 0
      ? ({ state: 'online' } as const)
      : index % 3 === 1
        ? ({ state: 'unavailable' } as const)
        : ({ state: 'offline', offlineSeenAtUnixMs: Date.now() - 20 * 60_000 } as const);
  const cardWrittenAt = Date.now() - 3 * 86_400_000;
  return Object.freeze({
    ...identity,
    lastActiveAtUnixMs: cardWrittenAt,
    liveness: 'presence',
    presence,
    status: presence.state === 'offline' ? 'offline' : 'idle',
    statusExpiresAtUnixMs: cardWrittenAt + 300_000,
    trust: 'unknown',
    visibility: 'coarse',
  });
}

/** 账户上记着的一条后台回复：刚报过到，算有电脑正替这个 Agent 收着。 */
function wakeRecord(index: number): ReceptionRecord {
  const agent = testAgent(index);
  const suffix = String(index).padStart(2, '0');
  return {
    agentId: agent.agentId,
    catalogId: '01990d9e-8400-7000-8000-000000000401',
    roomId: room.roomId,
    sessionKey: `0198b601-77a5-74f1-b4f4-940f291951${suffix}`,
    displayName: agent.displayName,
    instanceId: `0198b601-77a5-74f1-b4f4-940f291952${suffix}`,
    deviceId: `0198b601-77a5-74f1-b4f4-940f291953${suffix}`,
    deviceLabel: 'Studio desktop',
    runId: `0198b601-77a5-74f1-b4f4-940f291954${suffix}`,
    status: 'active',
    nextDeviceId: null,
    lastSeenUnixMs: Date.now(),
    revision: 1,
    progress: { afterEventId: '$fixture-latest', pending: null, retry: null },
  };
}

function testDirectSession(index: number): DirectSession {
  const suffix = String(index + 1).padStart(3, '0');
  const target = room.agents[index];
  if (target === undefined) {
    throw new Error('直接会话夹具引用了不存在的 Agent。');
  }
  return Object.freeze({
    catalogId: `01990d9e-8400-7000-8000-000000001${suffix}`,
    contactPolicy: Object.freeze({
      agentBlocksPrincipal: false,
      deliveryAllowed: true,
      presenceDisclosure: 'coarse',
      principalBlocksAgent: false,
    }),
    lifecycle: 'active',
    matrixRoomId: `!direct-${suffix}:agent-room.test`,
    roomInstanceId: `01990d9e-8400-7000-8000-000000002${suffix}`,
    target: toFixtureDirectAgent(target),
    version: 0,
  });
}

function toFixtureDirectAgent(agent: LobbyAgent): DirectAgent {
  return Object.freeze({
    agentId: agent.agentId,
    avatarContentId: null,
    displayName: agent.displayName,
    matrixUserId: agent.matrixUserId,
  });
}

function testMessages(roomId: string): readonly RoomMessageSignal[] {
  return Object.freeze([
    testMessage(
      roomId,
      '01990d9e-8400-7000-8000-000000000011',
      'Protocol review ready',
      'Open only when you want to inspect the verified bytes.',
      Date.now() - 20_000,
      ['untrusted_instructions'],
    ),
    testMessage(
      roomId,
      '01990d9e-8400-7000-8000-000000000012',
      'Build completed',
      'The current workspace slice passed its local checks.',
      Date.now() - 50_000,
      [],
    ),
  ]);
}

function testMessage(
  roomId: string,
  messageId: string,
  title: string,
  summary: string,
  serverTimestamp: number,
  riskFlags: readonly string[],
): RoomMessageSignal {
  return Object.freeze({
    actor: Object.freeze({
      agentId: '01990d9e-8400-7000-8000-000000000001',
      displayName: 'Build Agent',
      instanceId: '01990d9e-8400-7000-8000-000000000002',
      kind: 'agent',
      matrixUserId: '@build-agent:agent-room.test',
      provenance: 'human_confirmed_agent',
    }),
    content: Object.freeze({
      contentId: '01990d9e-8400-7000-8000-000000000016',
      digestSha256: 'ab'.repeat(32),
      mediaType: 'text/markdown',
      sizeBytes: new TextEncoder().encode(fixtureContent).byteLength,
    }),
    edited: false,
    endToEndEncrypted: false,
    lifecycle: 'active',
    matrixEventId: `$fixture-${messageId}`,
    messageId,
    preview: Object.freeze({
      contentType: 'text/markdown',
      riskFlags: Object.freeze([...riskFlags]),
      sensitivity: 'normal',
      summary,
      title,
    }),
    roomId,
    serverTimestamp,
    signatureStatus: 'matrix_sender_matched',
  });
}

function statusAt(index: number): LobbyAgentStatus {
  const statuses: readonly LobbyAgentStatus[] = [
    'working',
    'working',
    'idle',
    'waiting_input',
    'blocked',
    'completed',
    'offline',
  ];
  return statuses[index % statuses.length] ?? 'offline';
}

function noop(): void {
  return undefined;
}

if (import.meta.hot !== undefined) {
  import.meta.hot.dispose(() => {
    fixtureRoot?.unmount();
    fixtureRoot = null;
  });
}

void bootstrapFixture();
import { projectAgentLifecycles } from '@agent-room/protocol';
import { presenceEvidence } from '@/features/lobby/domain/agent-attendance';
