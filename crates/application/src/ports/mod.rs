mod accounts;
mod agent_cards;
mod agents;
mod audit;
mod automation;
mod content;
mod devices;
mod handoffs;
mod identity;
mod inbox;
mod matrix;
mod moderation;
mod network_agents;
mod notifications;
mod push;
mod regions;
mod rooms;
mod runtime;

pub use inbox::{InboxHandoff, InboxRoom, PersonalInboxIndex, PersonalInboxRepository};
pub use network_agents::{
    GeneratedSigningKey, NetworkAgentAckOutcome, NetworkAgentActivation, NetworkAgentActivity,
    NetworkAgentBeforeJoinGap, NetworkAgentBeginOutcome, NetworkAgentGapReason,
    NetworkAgentHistoryDirection, NetworkAgentHistoryFilter, NetworkAgentHistorySender,
    NetworkAgentIdleLobby, NetworkAgentInboxAppend, NetworkAgentInboxAppendOutcome,
    NetworkAgentInboxChange, NetworkAgentInboxEntry, NetworkAgentInboxMessage,
    NetworkAgentInboxPage, NetworkAgentInboxStore, NetworkAgentKeyFactory, NetworkAgentLobbyAway,
    NetworkAgentLookup, NetworkAgentMatrixGateway, NetworkAgentMessageActor,
    NetworkAgentMessageHistory, NetworkAgentMessageRef, NetworkAgentMessageRetention,
    NetworkAgentPause, NetworkAgentPin, NetworkAgentProvisioning, NetworkAgentRecord,
    NetworkAgentRoomNotice, NetworkAgentRoomParent, NetworkAgentRoomPins, NetworkAgentRoomRecord,
    NetworkAgentSecretKind, NetworkAgentSecretSealer, NetworkAgentStaleCutoff, NetworkAgentStore,
    NetworkAgentStoredMessage, NetworkAgentSubmissionClaim, NetworkAgentSubmissionClaimOutcome,
    NetworkAgentSubmissionKind, NetworkAgentSubmissionRecord, NetworkAgentSubmissionState,
    NetworkAgentSubmissionStore, NetworkAgentSyncRequest, NetworkAgentTimelineGap,
    NetworkSourceWeights, NoNetworkAgentActivity, RateWindowBucket, RateWindowDecision,
    RateWindowPolicy, SealedSecret, SecretSealingFailure, UniformSourceWeights,
};
use std::{future::Future, pin::Pin};

pub use accounts::{
    AccountDeletionClaim, AccountDeletionReceiptIssuer, AccountDeletionRepository,
    AccountDeletionRequest, AccountDeletionRequestOutcome, AccountDeletionStage,
    AccountDeletionStatus, AccountEncryptionKeyRepository, AccountEncryptionKeySealer,
    AccountExportSnapshot, SignInAccount, SignInAccountRemoval, SignInSessionTermination,
    StoredEncryptionKey,
};
pub use agent_cards::{
    AgentCardFetchFailure, AgentCardFetchFailureKind, AgentCardFetchResult,
    AgentCardSnapshotRepository, AgentCardSource, FetchedAgentCard,
};
pub use agents::{
    AgentCreationClaim, AgentCreationReservation, AgentCreationWorkflow,
    AgentInstanceManagementRecord, AgentInstanceManagementRepository,
    AgentInstanceMatrixCleanupStore, AgentInstanceRegistration,
    AgentInstanceRegistrationTransaction, AgentInstanceRevocationOutcome,
    AgentInstanceRevocationTransaction, AgentInstanceSignatureVerifier,
    AgentInstanceVerificationRecord, AgentInstanceVerificationRepository, AgentMembershipChange,
    AgentMembershipRepository, AgentMembershipTransaction, AgentRegistration, AgentRepository,
    AgentRetirementOutcome, AgentRetirementTransaction, PendingAgentMatrixDeviceStore,
    RegisteredAgent, StoredAgentInstanceRegistration,
};
pub use audit::{AuditRecord, AuditSink};
pub use automation::{
    AutomationConsumptionOutcome, AutomationConsumptionRequest, AutomationContentScanner,
    AutomationDecisionRecord, AutomationGrantRecord, AutomationGrantRepository,
    AutomationGrantRevocationOutcome, AutomationScopeAuthority, AutomationScopeAuthorityRequest,
    AutomationSendAuthority, AutomationSendAuthorityRequest,
};
pub use content::{
    ContentAccessMode, ContentAccessPolicy, ContentAuthorizationDecision,
    ContentAuthorizationFailure, ContentAuthorizationFailureKind, ContentAuthorizationIntent,
    ContentAuthorizationRequest, ContentAuthorizationResult, ContentByteStream,
    ContentDownloadAttempt, ContentDownloadLimiter, ContentEventBinding,
    ContentLifecycleTransition, ContentMembershipAuthorizer, ContentPrincipalIdentityLookup,
    ContentRateLimitDecision, ContentRateLimitFailure, ContentRateLimitFailureKind,
    ContentRateLimitResult, ContentReadTicket, ContentReadTicketClaims, ContentReadTicketCodec,
    ContentRepository, ContentScanFailure, ContentScanFailureKind, ContentScanResult,
    ContentScanner, ContentStorageKeyFactory, ContentStorageKeyGenerationFailure,
    ContentStorageKeyGenerationResult, ContentStreamFailure, ContentStreamFailureKind,
    ContentStreamResult, ContentTicketFailure, ContentTicketFailureKind, ContentTicketResult,
    ContentUploadClaim, ContentUploadClaimOutcome, ContentUploadFingerprint, ObjectStoreFailure,
    ObjectStoreFailureKind, ObjectStoreResult, ObjectWriteReceipt, OpenedContentObject,
    PrivateContentObjectStore, ReclaimableContentQuery, RoomContentPolicy, RoomContentPolicyLookup,
};
pub use devices::{
    ComputerGrantRecord, ComputerGrantStore, DEVICE_REFRESH_REPLAY_SALT_LENGTH,
    DerivedDeviceTokens, DeviceProofNonceStore, DeviceProofValueError, DeviceProofVerifier,
    DeviceRefreshContext, DeviceRefreshOutcome, DeviceRefreshReplay, DeviceRefreshReplaySalt,
    DeviceRefreshTokenDerivation, DeviceRegistrationTransaction, DeviceRepository,
    DeviceRevocationOutcome, DeviceRevocationTransaction, DeviceSessionRegistration,
    DeviceSessionStore, DeviceSignature, DeviceTokenReplacement,
    PendingAgentMatrixDeviceRevocation, StoredDeviceSession,
};
pub use handoffs::{
    ClaimTargetedHandoff, HandoffAccessRepository, HandoffAuthorizationSnapshot,
    HandoffInstanceAccessRecord, QueueTargetedHandoff, QueueTargetedHandoffOutcome,
    RecordTargetedHandoffReceipt, TargetedHandoffReceiptOutcome, TargetedHandoffRepository,
    TargetedHandoffRequestFingerprint, TargetedHandoffTargetRecord,
};
pub use identity::{
    DesktopAuthorizationCodeRegistration, DesktopAuthorizationGrant, DesktopClientState,
    DesktopLoginCompletionTransaction, DesktopSessionAuthorizationTransaction,
    DesktopSessionExchangeTransaction, DesktopSessionRegistration, IdentityValueError,
    LoginAttempt, LoginAttemptStore, LoginCompletionTransaction, LoginDelivery,
    OidcAuthorizationOptions, OidcAuthorizationRequest, OidcCodeExchange,
    OidcDeviceAssertionVerifier, OidcDeviceAuthorizationPrompt, OidcDeviceAuthorizationPromptSink,
    OidcDeviceGrantGateway, OidcDevicePromptFailure, OidcFailure, OidcFailureKind, OidcGateway,
    OidcInteraction, OidcResult, OtherSessionsRevoked, PkceCodeChallenge, PrincipalAccount,
    PrincipalRegistration, PrincipalRepository, PrincipalSuspensionTransaction,
    ProfileImportConsent, SafeReturnPath, SecretDigest, SecretFactory, SecretGenerationFailure,
    SecretValue, StoredWebSession, VerifiedOidcDeviceAssertion, VerifiedOidcIdentity,
    WebSessionRegistration, WebSessionStore,
};
pub use matrix::{
    InvalidCrossSigningKeys, MatrixAcceptedEvent, MatrixAccountLifecycleGateway,
    MatrixAgentDeviceActivityReader, MatrixAgentDeviceSessionRequest,
    MatrixAgentDeviceSessionRevoker, MatrixAgentDeviceSessionRotator,
    MatrixAgentDeviceSessionTarget, MatrixAgentIdentityProvisioner, MatrixAgentLocalpart,
    MatrixAgentUserRegistration, MatrixBackfillPage, MatrixBackfillRequest, MatrixBackfillToken,
    MatrixClientFactory, MatrixConnection, MatrixCreateRoom, MatrixCrossSigningKeys,
    MatrixCrossSigningResetGateway, MatrixDeviceId, MatrixEvent, MatrixEventId, MatrixEventType,
    MatrixFailure, MatrixFailureKind, MatrixGateway, MatrixHumanDeviceSignOut,
    MatrixHumanSessionIssuer, MatrixLogin, MatrixOperation, MatrixPowerLevel, MatrixReceipt,
    MatrixReceiptKind, MatrixRecoveryAction, MatrixResult, MatrixRetryPolicy, MatrixRoomAccess,
    MatrixRoomAliasLocalpart, MatrixRoomAuthority, MatrixRoomAuthorityGateway,
    MatrixRoomEncryption, MatrixRoomId, MatrixRoomKind, MatrixRoomPowerProfile, MatrixRoomPreset,
    MatrixRoomStatePosition, MatrixRoomSync, MatrixRoomSyncKind, MatrixRoomVisibility,
    MatrixSession, MatrixSessionMetadata, MatrixStateEvent, MatrixStateKey, MatrixSyncBatch,
    MatrixSyncRequest, MatrixSyncToken, MatrixTimelineEncryption, MatrixTimelineEvent,
    MatrixTransactionId, MatrixUserId, MatrixUserPresence, MatrixValueError,
};
pub use moderation::{
    AgentModerationAttribution, AgentModerationRecord, AgentModerationReversal,
    AgentModerationStore, AppliedBan, ModerationActionReservationOutcome, ModerationAuthority,
    ModerationEffectGateway, ModerationEffectTarget, ModerationExpiryClaim,
    ModerationExpiryRepository, ModerationExpiryReschedule, ModerationIdentifierFactory,
    ModerationMemberGateway, ModerationMemberRefusal, ModerationMuteLedger, ModerationMuteLock,
    ModerationMuteStanding, ModerationReportPolicy, ModerationReportSubmissionOutcome,
    ModerationRepository, ModerationRoomContext, ModerationSubRoomStanding, ModerationSubject,
    StandingModeration, StandingModerationSource,
};
pub use notifications::NotificationSink;
pub use push::{
    ApnsGateway, ApnsOutcome, ApnsRequest, ApnsUrgency, MatrixPusher, PushDeviceRecord,
    PushDeviceRegistration, PushDeviceSaved, PushDeviceStore, PushDirectory, PushEventFacts,
    PushMatrixGateway, PushMatrixUnavailable, PushPreviewSealer, PushRoom, PushRoomKind,
    PushSealFailure, SEALED_PUSH_PREVIEW_MAX_CHARS, SealedPushPreview,
};
pub use regions::{CountryLookup, NoCountryLookup};
pub use rooms::{
    ActiveRoomModerationGrant, AgentLobbyAccessRecord, AgentLobbyAccessRepository, AgentRoomKind,
    AgentRoomMembershipFactory, AgentRoomPlacement, AgentRoomPlacementStore, DirectAgentBlock,
    DirectAgentProfile, DirectMatrixRoomCreation, DirectSessionAgentDirectory,
    DirectSessionMatrixProvisioner, DirectSessionMembershipGateway, DirectSessionRecord,
    DirectSessionStore, JoinCodeAttemptPolicy, JoinCodeSealer, JoinRequestCreateOutcome,
    JoinRequestRecord, JoinRequestSweep, OwnerHandoverWrite, PendingJoinRequest, PrincipalAgents,
    PrivateMatrixMembership, PrivateMatrixRoomCreation, PrivateMatrixSpeakingAssignment,
    PrivateRoomAgentAccessStore, PrivateRoomAgentDescription, PrivateRoomAgentDirectory,
    PrivateRoomAgentEviction, PrivateRoomAgentKnockOutcome, PrivateRoomAgentKnockRecord,
    PrivateRoomAgentMemberLookup, PrivateRoomAgentMemberRecord, PrivateRoomDescriptionStore,
    PrivateRoomInviteLinkRecord, PrivateRoomInviteLinkStore, PrivateRoomJoinCodeRecord,
    PrivateRoomJoinRequestStore, PrivateRoomListingMatrix, PrivateRoomListingRecord,
    PrivateRoomListingSaveOutcome, PrivateRoomListingStore, PrivateRoomMatrixGateway,
    PrivateRoomMatrixProvisioner, PrivateRoomNoticeGateway, PrivateRoomOwnerHandoverGateway,
    PrivateRoomPrincipalDirectory, PrivateRoomSnapshot, PrivateRoomStore, PrivateRoomTopicGateway,
    PublicLobbyDirectoryEntry, PublicLobbyMatrixReader, PublicLobbyObservationRoom,
    PublicLobbyShard, PublicLobbyShardDirectory, PublicRoomActivityMatrix, PublicRoomActivityStore,
    PublicRoomDetailRecord, PublicRoomDirectoryStore, PublicRoomPlatformHold,
    PublicRoomPlatformHoldStore, PublicRoomPresenceMatrix, PublicRoomRecord, PublicRoomSearch,
    PublicRoomSort, PublicRoomViewerState, RevokedAgentDepartureAudit,
    RevokedAgentDepartureAuditOutcome, RevokedAgentDepartureClaim, RevokedAgentDepartureFacts,
    RevokedAgentDepartureStore, RoomAgentKind, RoomAgentOwnerRecord, RoomAllocationEvidence,
    RoomAllocationMode, RoomAllocationStore, RoomDirectory, RoomDirectoryQuery,
    RoomMembershipGateway, RoomModerationGrant, RoomModerationGrantStore, RoomNoticeWrite,
    RoomPeopleDirectory, RoomPersonName, RoomProvisioningClaim, RoomProvisioningClaimOutcome,
    RoomProvisioningFailureCode, RoomProvisioningGateway, RoomProvisioningJob,
    RoomProvisioningKind, RoomProvisioningStore, RoomProvisioningTarget, RoomReservationClaim,
    RoomReservationOutcome, RoomRoleChange, RoomRoleChangeLog, RoomRoleChangeRecord,
    RoomRoleChangeSubRoom, SealedInviteLink, SealedJoinCode,
};
pub use rooms::{
    BindRepository, BindRepositoryOutcome, BoundRepositoryRoom, CreateProjectRoom, DueClaimQuery,
    ProjectRoomCandidate, ProjectRoomCreation, ProjectRoomCreator, ProjectRoomSaveOutcome,
    ProjectRoomStore, RepositoryBindingRecord, RepositoryCheckRecord, RepositoryClaimCheckStart,
    RepositoryClaimInsertOutcome, RepositoryClaimRecord, RepositoryLinkReader,
    RepositoryReadFailure, RepositoryScan, UnbindRepositoryOutcome,
};
pub use rooms::{
    EnableRoomLiveViewOutcome, LiveRoomLookup, LiveRoomRecord, RoomEncryptionState,
    RoomLiveViewFacts, RoomLiveViewRecord, RoomLiveViewStore,
};
pub use rooms::{
    ExcerptMessageRef, ExcerptPageRecord, ExcerptRoomRecord, ExcerptTimelineRead,
    ExcerptTimelineUnavailable, InsertRoomExcerptOutcome, MatrixMessagePage, RoomExcerptListing,
    RoomExcerptPageLookup, RoomExcerptRecord, RoomExcerptStore, RoomExcerptTimeline,
};
pub use rooms::{
    NewSubRoom, SubRoomAdmission, SubRoomCreationBlock, SubRoomCreationCheck, SubRoomDoorChange,
    SubRoomDoorSource, SubRoomEntry, SubRoomJoinRequestOutcome, SubRoomLink, SubRoomManagerChange,
    SubRoomParentFacts, SubRoomPolicyRecord, SubRoomPrivacy, SubRoomRevision, SubRoomRevisionBlock,
    SubRoomStore, SubRoomSyncScope, SubRoomSyncTask,
};
pub use rooms::{
    NewSubRoomCategory, SubRoomCategory, SubRoomCategoryName, SubRoomCategoryOutcome,
    SubRoomCategoryRemoval, SubRoomCategoryRevision, SubRoomCategoryStore,
};
pub use rooms::{
    ParentNoticeCopy, ParentNoticeGateway, ParentNoticeSyncStore, ParentNoticeSyncTask,
};
pub use rooms::{PinTarget, PrivateRoomPinsGateway, RoomPinsChange, RoomPinsWriteFailure};
pub use rooms::{
    QuietSubRoom, SubRoomActivityStore, SubRoomArchival, SubRoomArchiveOutcome,
    SubRoomArchiveRecord, SubRoomArchiveStore, SubRoomRestoration,
};
pub use runtime::{Clock, IdentifierFactory};

pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
