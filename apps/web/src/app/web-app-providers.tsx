import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { RouterProvider } from '@tanstack/react-router';
import { useEffect, useMemo } from 'react';

import { AppServicesProvider, type AppServices } from '@/app/app-services';
import { router } from '@/app/router';
import { ControlPlaneAutomationGrantClient } from '@/features/automation/adapters/control-plane-automation-grant-client';
import type { DesktopRuntimeGateway } from '@/features/desktop/domain/desktop-runtime';
import { BrowserDirectBlockRegistry } from '@/features/direct-sessions/adapters/browser-direct-block-registry';
import { ControlPlaneDirectSessionClient } from '@/features/direct-sessions/adapters/control-plane-direct-session-client';
import { MatrixSdkDirectSessionGateway } from '@/features/direct-sessions/adapters/matrix-direct-session-gateway';
import { DirectSessionCoordinator } from '@/features/direct-sessions/application/direct-session-coordinator';
import { ControlPlaneHandoffGateway } from '@/features/handoffs/adapters/control-plane-handoff-gateway';
import { ControlPlanePublicLobbyEntryClient } from '@/features/lobby-entry/adapters/control-plane-public-lobby-entry-client';
import { MatrixSdkPublicLobbyEntryGateway } from '@/features/lobby-entry/adapters/matrix-public-lobby-entry-gateway';
import { PublicLobbyEntryCoordinator } from '@/features/lobby-entry/application/public-lobby-entry-coordinator';
import { MatrixLobbyGateway } from '@/features/lobby/adapters/matrix-lobby-gateway';
import { ControlPlaneNetworkAgentLookup } from '@/features/lobby/adapters/control-plane-network-agent-lookup';
import { ControlPlaneAgentOwnerLookup } from '@/features/lobby/adapters/control-plane-agent-owner-lookup';
import { AgentOwnerStore } from '@/features/lobby/application/agent-owner-store';
import { NetworkAgentLabelStore } from '@/features/lobby/application/network-agent-label-store';
import { AgentOwnersProvider } from '@/features/lobby/ui/agent-owners';
import { NetworkAgentLabelsProvider } from '@/features/lobby/ui/network-agent-labels';
import { ControlPlaneAgentRosterPolicy } from '@/features/lobby/adapters/control-plane-agent-roster-policy';
import { MatrixSdkLobbySource } from '@/features/lobby/adapters/matrix-lobby-source';
import { MatrixPresenceTracker } from '@/features/lobby/adapters/matrix-presence-tracker';
import { BrowserContentVerifier } from '@/features/messages/adapters/browser-content-verifier';
import { BrowserMachineTranslationGateway } from '@/features/messages/adapters/browser-machine-translation-gateway';
import { BrowserMessageBodyPreparer } from '@/features/messages/adapters/browser-message-body-preparer';
import { BrowserMessageSubmissionJournal } from '@/features/messages/adapters/browser-message-submission-journal';
import { ControlPlaneContentClient } from '@/features/messages/adapters/control-plane-content-client';
import { ControlPlaneMessagePublicationContentGateway } from '@/features/messages/adapters/control-plane-message-publication-content-gateway';
import { MatrixTypingNotifier } from '@/features/conversation/adapters/matrix-typing-notifier';
import { MatrixSdkHumanMessageGateway } from '@/features/messages/adapters/matrix-human-message-gateway';
import { MatrixMessageGateway } from '@/features/messages/adapters/matrix-message-gateway';
import { MatrixSdkMessageSource } from '@/features/messages/adapters/matrix-message-source';
import { MatrixRoomKeyRecovery } from '@/features/messages/adapters/matrix-room-key-recovery';
import { MatrixRoomKeyResponder } from '@/features/messages/adapters/matrix-room-key-responder';
import { MatrixSenderTrustRetry } from '@/features/messages/adapters/matrix-sender-trust-retry';
import { RoomKeyRecoveryProvider } from '@/features/messages/ui/room-key-recovery-context';
import { HumanMessagePublisher } from '@/features/messages/application/human-message-publisher';
import { ControlPlaneModerationClient } from '@/features/moderation/adapters/control-plane-moderation-client';
import { ControlPlaneAccountClient } from '@/features/account/adapters/control-plane-account-client';
import { MatrixAccountPreferencesGateway } from '@/features/preferences/adapters/matrix-account-preferences-gateway';
import { AccountPreferencesStore } from '@/features/preferences/application/account-preferences-store';
import { AccountPreferencesProvider } from '@/features/preferences/ui/account-preferences-provider';
import { ControlPlanePrivateRoomClient } from '@/features/private-rooms/adapters/control-plane-private-room-client';
import { ControlPlaneSubRoomClient } from '@/features/private-rooms/adapters/control-plane-sub-room-client';
import { ControlPlaneProjectRoomClient } from '@/features/private-rooms/adapters/control-plane-project-room-client';
import { ControlPlaneRoomLiveViewClient } from '@/features/private-rooms/adapters/control-plane-room-live-view-client';
import { ControlPlaneRoomExcerptClient } from '@/features/room-excerpts/adapters/control-plane-room-excerpt-client';
import { ControlPlaneSharePreviewClient } from '@/features/room-share/adapters/control-plane-share-preview-client';
import { MatrixSdkPrivateRoomGateway } from '@/features/private-rooms/adapters/matrix-private-room-gateway';
import { ControlPlanePublicRoomDirectoryClient } from '@/features/room-directory/adapters/control-plane-public-room-directory-client';
import { ControlPlanePublicWatchClient } from '@/features/public-watch/adapters/control-plane-public-watch-client';
import { ControlPlaneExploreClient } from '@/features/explore/adapters/control-plane-explore-client';
import { ControlPlaneAccessManagementClient } from '@/features/security/adapters/control-plane-access-management-client';
import { MatrixSdkSecurityGateway } from '@/features/security/adapters/matrix-sdk-security-gateway';
import { ControlPlaneClient } from '@/features/session/adapters/control-plane-client';
import { DesktopControlPlaneClient } from '@/features/session/adapters/desktop-control-plane-client';
import { ControlPlaneDesktopMatrixSessions } from '@/features/session/adapters/control-plane-desktop-matrix-sessions';
import { desktopControlPlaneFetch } from '@/features/session/adapters/desktop-control-plane-fetch';
import { DesktopMatrixGateway } from '@/features/session/adapters/desktop-matrix-gateway';
import { GuardedMatrixGateway } from '@/features/session/adapters/guarded-matrix-gateway';
import { ControlPlaneEncryptionKeyEscrow } from '@/features/session/adapters/control-plane-encryption-key-escrow';
import { MatrixWebGateway } from '@/features/session/adapters/matrix-web-gateway';
import { TauriMatrixSessionVault } from '@/features/session/adapters/tauri-matrix-session-vault';
import { ControlPlaneFrontendTelemetryClient } from '@/features/telemetry/adapters/control-plane-frontend-telemetry-client';
import { ControlPlaneRoundTripProbe } from '@/features/telemetry/adapters/control-plane-round-trip-probe';
import { WindowBrowserGateway } from '@/shared/browser/window-browser-gateway';
import type { RuntimeConfig } from '@/shared/config/runtime-config';
import { readLanguagePreference } from '@/shared/i18n/i18n';
import { MatrixClientRegistry } from '@/shared/matrix/matrix-client-registry';
import { DeviceSigningStatus } from '@/shared/matrix/device-signing-status';
import { MatrixSecretStorageKeyCache } from '@/shared/matrix/matrix-secret-storage-key-cache';
import { ControlPlaneAgentDirectoryClient } from '@/features/workspace/adapters/control-plane-agent-directory-client';
import { ReauthenticationWatch } from '@/shared/http/reauthentication-watch';
import { SessionRequestScope } from '@/shared/http/session-request-scope';
import { MatrixWorkspaceGateway } from '@/features/personal-workspace/adapters/matrix-workspace-gateway';
import { BrowserWorkspaceCache } from '@/features/personal-workspace/adapters/browser-workspace-cache';
import { PersonalWorkspaceStore } from '@/features/personal-workspace/application/personal-workspace-store';
import { PersonalWorkspaceProvider } from '@/features/personal-workspace/ui/personal-workspace-provider';
import { ControlPlaneInboxGateway } from '@/features/inbox/adapters/control-plane-inbox-gateway';
import { MatrixInboxSource } from '@/features/inbox/adapters/matrix-inbox-source';
import { InboxStore } from '@/features/inbox/application/inbox-store';
import { InboxProvider } from '@/features/inbox/ui/inbox-provider';
import { ReceptionOwnershipClient } from '@/features/desktop/adapters/reception-ownership-client';
import { ControlPlanePushClient } from '@/features/push/adapters/control-plane-push-client';
import { detectNativePushBridge } from '@/features/push/adapters/native-push-bridge';
import { WebCryptoPushPreviewSealer } from '@/features/push/adapters/push-preview-crypto';
import { PushHintSender } from '@/features/push/application/push-hints';
import { PushRegistration } from '@/features/push/application/push-registration';

export type CloudAppProvidersProps = {
  readonly config: RuntimeConfig;
  readonly localRuntime: DesktopRuntimeGateway;
};

export function CloudAppProviders({ config, localRuntime }: CloudAppProvidersProps) {
  const runtime = useMemo(() => createCloudRuntime(config, localRuntime), [config, localRuntime]);
  useVerticalSecurityDriver(runtime.matrixClients);
  return (
    <QueryClientProvider client={runtime.queryClient}>
      <AppServicesProvider services={runtime.services}>
        <AccountPreferencesProvider store={runtime.accountPreferences}>
          <PersonalWorkspaceProvider store={runtime.personalWorkspace}>
            <InboxProvider store={runtime.inbox}>
              <NetworkAgentLabelsProvider store={runtime.networkAgentLabels}>
                <AgentOwnersProvider store={runtime.agentOwners}>
                  <RoomKeyRecoveryProvider recovery={runtime.roomKeyRecovery}>
                    <RouterProvider router={router} />
                  </RoomKeyRecoveryProvider>
                </AgentOwnersProvider>
              </NetworkAgentLabelsProvider>
            </InboxProvider>
          </PersonalWorkspaceProvider>
        </AccountPreferencesProvider>
      </AppServicesProvider>
    </QueryClientProvider>
  );
}

export function createCloudRuntime(
  config: RuntimeConfig,
  localRuntime: DesktopRuntimeGateway,
): CloudRuntimeComposition {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { refetchOnWindowFocus: true, retry: false } },
  });
  // 桌面端发往控制面的请求一律由原生层带上登录代发：macOS 的 WKWebView 不替跨站请求带 Cookie。
  // 服务器说要重新登录时，会话里的“最近登录过”跟着改成没有。
  const reauthentication = new ReauthenticationWatch(
    localRuntime.isAvailable()
      ? desktopControlPlaneFetch(config.controlPlaneUrl, localRuntime)
      : globalThis.fetch.bind(globalThis),
  );
  const controlPlaneFetch = reauthentication.fetch;
  const privateRequests = new SessionRequestScope(controlPlaneFetch);
  const businessApi = { baseUrl: config.controlPlaneUrl, fetch: privateRequests.fetch };
  // Authentication must remain usable while private requests are being cancelled.
  const browserControlPlane = new ControlPlaneClient({
    baseUrl: config.controlPlaneUrl,
    fetch: controlPlaneFetch,
  });
  const controlPlane = localRuntime.isAvailable()
    ? new DesktopControlPlaneClient({ controlPlane: browserControlPlane, runtime: localRuntime })
    : browserControlPlane;
  const roomDirectory = new ControlPlanePublicRoomDirectoryClient(businessApi);
  const telemetry = new ControlPlaneFrontendTelemetryClient({
    baseUrl: config.controlPlaneUrl,
    fetch: controlPlaneFetch,
  });
  const roundTrip = new ControlPlaneRoundTripProbe({
    baseUrl: config.controlPlaneUrl,
    fetch: controlPlaneFetch,
  });
  const matrixClients = new MatrixClientRegistry();
  const secretStorageKeys = new MatrixSecretStorageKeyCache();
  const deviceSigning = new DeviceSigningStatus();
  const matrixCore = new MatrixWebGateway({
    baseUrl: config.matrixHomeserverUrl,
    deviceDisplayName: localRuntime.isAvailable() ? 'Agent Room Desktop' : 'Agent Room Web',
    onClientActivity: (client) => {
      matrixClients.refresh(client);
    },
    onClientChange: (client) => {
      matrixClients.replace(client);
    },
    secretStorageKeys,
    // 服务器替账户保管签名钥匙，登录后自动签好这台设备（ADR 0011）。
    encryptionKeyEscrow: new ControlPlaneEncryptionKeyEscrow(businessApi),
    deviceSigning,
    ...(localRuntime.isAvailable() ? { sessionVault: new TauriMatrixSessionVault() } : {}),
  });
  const matrix = new GuardedMatrixGateway(
    localRuntime.isAvailable()
      ? new DesktopMatrixGateway({
          matrix: matrixCore,
          // 桌面端的聊天登录由控制面替人发，不开系统浏览器（specs/desktop-sign-in）。
          sessions: new ControlPlaneDesktopMatrixSessions({
            baseUrl: config.controlPlaneUrl,
            fetch: controlPlaneFetch,
          }),
        })
      : matrixCore,
    window.sessionStorage,
    config.matrixHomeserverUrl,
  );
  const accountPreferences = new AccountPreferencesStore(
    new MatrixAccountPreferencesGateway(matrixClients),
    { language: readLanguagePreference(window.localStorage), lobbyView: 'scene' },
  );
  const personalWorkspace = new PersonalWorkspaceStore(
    new MatrixWorkspaceGateway(matrixClients),
    new BrowserWorkspaceCache(window.localStorage),
  );
  // 写名片的 Agent 在不在线、在不在等消息看 Matrix 的在线状态（specs/agent-liveness），
  // 房间页和“我的 Agent”共用一份。
  const agentPresence = new MatrixPresenceTracker(matrixClients);
  const lobby = new MatrixLobbyGateway(new MatrixSdkLobbySource(matrixClients, agentPresence));
  const networkAgentLabels = new NetworkAgentLabelStore(
    new ControlPlaneNetworkAgentLookup(businessApi),
  );
  // 房间里的 Agent 是谁的（specs/room-people）：名字按登录的人能看的给，退出登录时清空。
  // 同一个客户端也管邀请链接（specs/room-people）。
  const privateRooms = new ControlPlanePrivateRoomClient(businessApi);
  const agentOwners = new AgentOwnerStore(new ControlPlaneAgentOwnerLookup(businessApi));
  const lobbyEntry = new PublicLobbyEntryCoordinator(
    new ControlPlanePublicLobbyEntryClient(businessApi),
    new MatrixSdkPublicLobbyEntryGateway(matrixClients),
  );
  const messages = new MatrixMessageGateway(new MatrixSdkMessageSource(matrixClients));
  // 缺密钥解不开 Agent 的消息时，自动请它重发（specs/room-key-recovery）。
  const roomKeyRecovery = new MatrixRoomKeyRecovery(matrixClients);
  // 新请进房间的 Agent 请这台设备重发它加入前的消息的密钥时回答（pre-join-history.md）。
  const roomKeyResponder = new MatrixRoomKeyResponder(matrixClients);
  // 新 Agent 头一句被判成“发送的设备没签名”时，它的设备列表一更新就再解一次。
  const senderTrustRetry = new MatrixSenderTrustRetry(matrixClients);
  const inbox = new InboxStore(
    new ControlPlaneInboxGateway(businessApi),
    new MatrixInboxSource(matrixClients),
    messages,
    personalWorkspace,
  );
  const messagePublisher = new HumanMessagePublisher({
    bodyPreparer: new BrowserMessageBodyPreparer(),
    content: new ControlPlaneMessagePublicationContentGateway(businessApi),
    journal: new BrowserMessageSubmissionJournal(window.localStorage, window.sessionStorage),
    matrix: new MatrixSdkHumanMessageGateway(matrixClients),
    session: controlPlane,
  });
  const directSessions = new ControlPlaneDirectSessionClient(businessApi);
  const directSessionCoordinator = new DirectSessionCoordinator(
    directSessions,
    new MatrixSdkDirectSessionGateway(matrixClients),
    new BrowserDirectBlockRegistry(window.localStorage),
  );
  const moderation = new ControlPlaneModerationClient(businessApi);
  // iOS 推送（specs/ios-app/push.md）：登记和提示走登录范围；退出登录时删登记那一下，登录范围里的请求
  // 已经被中止了，用不在登录范围里的 fetch（这时登录 Cookie 还在）。不在 iOS 应用里时登记什么都不做。
  const pushApi = new ControlPlanePushClient(businessApi);
  const pushRegistration = new PushRegistration({
    gateway: pushApi,
    removal: new ControlPlanePushClient({
      baseUrl: config.controlPlaneUrl,
      fetch: controlPlaneFetch,
    }),
    native: detectNativePushBridge(window),
  });
  const pushHints = new PushHintSender({
    gateway: pushApi,
    sealer: new WebCryptoPushPreviewSealer(),
  });
  const services: AppServices = {
    account: new ControlPlaneAccountClient(businessApi),
    receptionOwnership: new ReceptionOwnershipClient(businessApi),
    accessManagement: new ControlPlaneAccessManagementClient(businessApi),
    agentDirectory: new ControlPlaneAgentDirectoryClient(businessApi),
    agentModeration: moderation,
    agentPresence,
    agentRosterPolicy: new ControlPlaneAgentRosterPolicy(businessApi.baseUrl, businessApi.fetch),
    automation: new ControlPlaneAutomationGrantClient(businessApi),
    config,
    content: new ControlPlaneContentClient(businessApi),
    contentVerifier: new BrowserContentVerifier(),
    controlPlane,
    directSessionCoordinator,
    directSessions,
    deviceSigning,
    // 发现页不登录也能看：和围观页一样不放进登录范围。
    explore: new ControlPlaneExploreClient({
      baseUrl: config.controlPlaneUrl,
      fetch: controlPlaneFetch,
    }),
    handoffs: new ControlPlaneHandoffGateway(businessApi),
    lobby,
    lobbyEntry,
    localRuntime,
    messagePublisher,
    messages,
    messageTranslation: new BrowserMachineTranslationGateway(),
    moderation,
    push: { registration: pushRegistration, hints: pushHints },
    privateRoomMatrix: new MatrixSdkPrivateRoomGateway(matrixClients),
    privateRooms,
    privateRoomInvites: privateRooms,
    privateRoomListings: privateRooms,
    projectRooms: new ControlPlaneProjectRoomClient(businessApi),
    roomLiveViews: new ControlPlaneRoomLiveViewClient(businessApi),
    roomExcerpts: new ControlPlaneRoomExcerptClient(businessApi),
    roomNotices: privateRooms,
    roomPins: privateRooms,
    roomRoleChanges: privateRooms,
    publicRoomEntry: privateRooms,
    publicRoomJoins: privateRooms,
    subRooms: new ControlPlaneSubRoomClient(businessApi),
    // 不登录也能看：不放进登录范围，没登录的人打开别的页面时清理登录状态也不会中止它。
    publicWatch: new ControlPlanePublicWatchClient({
      baseUrl: config.controlPlaneUrl,
      fetch: controlPlaneFetch,
    }),
    roomDirectory,
    roundTrip,
    security: new MatrixSdkSecurityGateway(matrixClients),
    // 预览图不要登录：发现页上没登录的人也能分享，不放进登录范围。桌面端照样经原生层代发。
    sharePreviews: new ControlPlaneSharePreviewClient({
      baseUrl: config.controlPlaneUrl,
      fetch: controlPlaneFetch,
    }),
    session: {
      beforeSignOut: () => pushRegistration.beforeSignOut(),
      browser: new WindowBrowserGateway(),
      controlPlane,
      matrix,
      privateState: {
        clear: () => {
          privateRequests.clear();
          queryClient.clear();
          agentOwners.clear();
        },
      },
      reauthentication,
    },
    telemetry,
    onboardingSteps: telemetry,
    typing: new MatrixTypingNotifier(matrixClients),
  };
  return {
    accountPreferences,
    agentOwners,
    personalWorkspace,
    inbox,
    matrixClients,
    networkAgentLabels,
    queryClient,
    roomKeyRecovery,
    roomKeyResponder,
    senderTrustRetry,
    services,
  };
}

export type CloudRuntimeComposition = {
  readonly accountPreferences: AccountPreferencesStore;
  readonly agentOwners: AgentOwnerStore;
  readonly personalWorkspace: PersonalWorkspaceStore;
  readonly inbox: InboxStore;
  readonly matrixClients: MatrixClientRegistry;
  readonly networkAgentLabels: NetworkAgentLabelStore;
  readonly queryClient: QueryClient;
  readonly roomKeyRecovery: MatrixRoomKeyRecovery;
  /** 没有界面，跟着运行时活着：在后台回答 Agent 的房间密钥请求。 */
  readonly roomKeyResponder: MatrixRoomKeyResponder;
  /** 没有界面，跟着运行时活着：设备列表过时时判成没签名的消息，更新以后再解一次。 */
  readonly senderTrustRetry: MatrixSenderTrustRetry;
  readonly services: AppServices;
};

function useVerticalSecurityDriver(matrixClients: MatrixClientRegistry): void {
  useEffect(() => {
    if (import.meta.env.VITE_AGENT_ROOM_VERTICAL_SECURITY_DRIVER !== 'enabled') {
      return;
    }
    let active = true;
    let uninstall: (() => void) | undefined;
    void import('@/test/vertical-security-driver').then((driver) => {
      if (active) {
        uninstall = driver.installVerticalSecurityDriver(matrixClients);
      }
    });
    return () => {
      active = false;
      uninstall?.();
    };
  }, [matrixClients]);
}
