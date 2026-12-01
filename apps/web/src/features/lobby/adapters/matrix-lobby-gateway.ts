import { evaluateAgentStatusLease } from '@agent-room/protocol/status-lease';
import {
  agentConnection,
  agentLifecyclePolicy,
  projectAgentLifecycles,
  type AgentPresenceEvidence,
  type MatrixPresenceObservation,
} from '@agent-room/protocol';
import { presenceEvidence } from '../domain/agent-attendance';
import { agentRosterPolicySchema } from '../domain/agent-roster-policy';
import { z } from 'zod';

import type {
  MatrixLobbyMemberName,
  MatrixLobbyRoomSnapshot,
  MatrixLobbySource,
} from './matrix-lobby-source';
import {
  lobbyAgentStatuses,
  type AgentQuota,
  type LobbyAgent,
  type LobbyAgentStatus,
  type LobbyGateway,
  type LobbyMemberName,
  type LobbyReadResult,
  type LobbyRoom,
} from '@/features/lobby/domain/lobby';
import { shownMemberName } from '@/features/lobby/domain/member-names';
import { parseRoomNotice } from '@/features/room-notice/domain/room-notice';
import { parseRoomPins } from '@/features/room-pins/domain/room-pins';
import { err, ok } from '@/shared/result';

const uuidV7Schema = z
  .string()
  .regex(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u);
const matrixUserIdSchema = z
  .string()
  .min(4)
  .max(255)
  .regex(/^@[^:]+:[^:]+$/u);
const actorAgentSchema = z
  .looseObject({
    agentId: uuidV7Schema,
    avatarUrl: z
      .string()
      .max(2_048)
      .regex(/^https:\/\//u)
      .optional(),
    displayName: z.string().min(1).max(80),
    matrixUserId: matrixUserIdSchema,
  })
  .superRefine(limitProperties(16));
const actorSchema = z
  .looseObject({
    agent: actorAgentSchema,
    instanceId: uuidV7Schema,
    provenance: z.enum(['human', 'human_confirmed_agent', 'autonomous_agent']),
  })
  .superRefine(limitProperties(12));
const statusEventSchema = z
  .looseObject({
    actor: actorSchema,
    correlationId: z.uuid(),
    createdAt: z.iso.datetime({ offset: true }),
    eventType: z.literal('io.github.rainyflash.agentroom.agent.status.v1'),
    id: uuidV7Schema,
    leaseExpiresAt: z.iso.datetime({ offset: true }),
    lastPolledAt: z.iso.datetime({ offset: true }).optional(),
    liveness: z.literal('presence').optional(),
    listeningUntil: z.iso.datetime({ offset: true }).nullable().optional(),
    waitingUntil: z.iso.datetime({ offset: true }).nullable().optional(),
    progress: z.number().min(0).max(1).optional(),
    schemaVersion: z.literal('1.0'),
    signature: z
      .string()
      .min(43)
      .max(128)
      .regex(/^[A-Za-z0-9_-]+$/u),
    startedAt: z.iso.datetime({ offset: true }).optional(),
    status: z.enum(lobbyAgentStatuses),
    quota: z.unknown().optional(),
    taskSummary: z.string().min(1).max(160).optional(),
    visibility: z.enum(['coarse', 'detailed']),
  })
  .superRefine((event, context) => {
    limitProperties(24)(event, context);
    const createdAt = Date.parse(event.createdAt);
    if (
      exceeds(event.listeningUntil, createdAt + agentLifecyclePolicy.receptionFreshnessMs) ||
      exceeds(event.waitingUntil, createdAt + agentLifecyclePolicy.waitingLeaseMs)
    ) {
      context.addIssue({ code: 'custom', message: '等待信号过期时间超出上限。' });
    }
    if (
      event.visibility === 'coarse' &&
      (event.taskSummary !== undefined ||
        event.startedAt !== undefined ||
        event.progress !== undefined)
    ) {
      context.addIssue({ code: 'custom', message: '粗粒度状态不得携带任务详情。' });
    }
  });

const agentQuotaSchema = z.object({
  label: z.string().min(1).max(64),
  remainingPct: z.number().int().min(0).max(100).optional(),
  resetAt: z.string().min(1).max(64).optional(),
  source: z.string().min(1).max(64).optional(),
  status: z.enum(['ok', 'stale', 'unknown']),
  summary: z.string().min(1).max(256),
  updatedAt: z.string().min(1).max(64).optional(),
});

function parseAgentQuota(raw: unknown): AgentQuota | undefined {
  if (raw === undefined || raw === null) return undefined;
  const parsed = agentQuotaSchema.safeParse(raw);
  if (!parsed.success) return undefined;
  const data = parsed.data;
  return Object.freeze({
    label: data.label,
    status: data.status,
    summary: data.summary,
    ...(data.remainingPct === undefined ? {} : { remainingPct: data.remainingPct }),
    ...(data.resetAt === undefined ? {} : { resetAt: data.resetAt }),
    ...(data.source === undefined ? {} : { source: data.source }),
    ...(data.updatedAt === undefined ? {} : { updatedAt: data.updatedAt }),
  });
}

type ParsedStatusEvent = z.output<typeof statusEventSchema>;

function exceeds(deadline: string | null | undefined, limit: number): boolean {
  return deadline !== undefined && deadline !== null && Date.parse(deadline) > limit;
}

/**
 * 旧版只发 `listeningUntil`（最多 15 秒）；新版另带 `waitingUntil`（最多 3 分钟），
 * 跟着续租就能一直亮着，不必每几秒重发。取两者中较晚的一个。
 */
function waitDeadline(event: ParsedStatusEvent): number | null {
  const deadlines = [event.listeningUntil, event.waitingUntil].flatMap((deadline) =>
    deadline === undefined || deadline === null ? [] : [Date.parse(deadline)],
  );
  return deadlines.length === 0 ? null : Math.max(...deadlines);
}

type AgentCandidate = {
  readonly createdAtUnixMs: number;
  readonly event: ParsedStatusEvent;
  readonly expiresAtUnixMs: number;
  /** 名片才有：这个 Agent 的 Matrix 在线状态，还没拿到就没有。 */
  readonly presence?: MatrixPresenceObservation;
  readonly status: LobbyAgentStatus;
};

const STATUS_PRIORITY: Readonly<Record<LobbyAgentStatus, number>> = Object.freeze({
  blocked: 5,
  completed: 2,
  idle: 1,
  offline: 0,
  waiting_input: 4,
  working: 3,
});

const STATUS_LEASE_POLICY = Object.freeze({
  allowedClockSkewMs: 15_000,
  maximumLeaseMs: 300_000,
});

export class MatrixLobbyGateway implements LobbyGateway {
  readonly #now: () => number;
  readonly #source: MatrixLobbySource;

  constructor(source: MatrixLobbySource, now: () => number = Date.now) {
    this.#source = source;
    this.#now = now;
  }

  read(roomId: string): LobbyReadResult {
    try {
      const read = this.#source.read(roomId);
      if (read.kind === 'matrix-unavailable') {
        return err({ code: 'lobby.matrix_unavailable', retryable: true });
      }
      if (read.kind === 'room-not-joined') {
        return err({
          code: 'lobby.room_not_joined',
          ...(read.invited === true ? { invited: true as const } : {}),
          retryable: true,
        });
      }
      const observedAtUnixMs = this.#now();
      return ok(projectRoom(read.room, observedAtUnixMs));
    } catch {
      return err({ code: 'lobby.room_projection_invalid', retryable: true });
    }
  }

  subscribe(roomId: string, listener: () => void): () => void {
    return this.#source.subscribe(roomId, listener);
  }
}

function projectRoom(room: MatrixLobbyRoomSnapshot, observedAtUnixMs: number): LobbyRoom {
  const notice = room.notice === undefined ? undefined : parseRoomNotice(room.notice);
  const pins = room.pins === undefined ? undefined : parseRoomPins(room.pins);
  const archiveAfterDays =
    room.rosterPolicy === undefined
      ? agentLifecyclePolicy.archiveAfterDays
      : agentRosterPolicySchema.parse(room.rosterPolicy).archiveAfterDays;
  const joinedMembers = new Set(room.joinedMemberIds);
  const candidatesByAgent = new Map<string, AgentCandidate[]>();
  for (const stateEvent of room.statusEvents) {
    const parsed = statusEventSchema.safeParse(stateEvent.content);
    if (!parsed.success) {
      continue;
    }
    const event = parsed.data;
    if (
      stateEvent.stateKey !== event.actor.instanceId ||
      stateEvent.sender !== event.actor.agent.matrixUserId ||
      !joinedMembers.has(event.actor.agent.matrixUserId)
    ) {
      continue;
    }
    const lease = evaluateAgentStatusLease(
      event,
      observedAtUnixMs,
      observedAtUnixMs,
      STATUS_LEASE_POLICY,
    );
    if (!lease.ok) {
      continue;
    }
    const presence =
      event.liveness === 'presence'
        ? room.presence?.get(event.actor.agent.matrixUserId)
        : undefined;
    const observed = {
      createdAtUnixMs: Date.parse(event.createdAt),
      event,
      expiresAtUnixMs: lease.value.effectiveExpiresAtUnixMs,
      ...(presence === undefined ? {} : { presence }),
    };
    const candidate: AgentCandidate = Object.freeze({
      ...observed,
      // 名片没有工作状态，租约也是名义上的：连着就算空闲，断了算离线。
      status:
        event.liveness === 'presence'
          ? agentConnection(candidateEvidence(observed), observedAtUnixMs) === 'online'
            ? 'idle'
            : 'offline'
          : lease.value.status,
    });
    const existing = candidatesByAgent.get(event.actor.agent.agentId);
    if (existing === undefined) {
      candidatesByAgent.set(event.actor.agent.agentId, [candidate]);
    } else {
      existing.push(candidate);
    }
  }

  const agents = [...candidatesByAgent.entries()]
    .flatMap(([agentId, candidates]) => aggregateAgent(agentId, candidates, observedAtUnixMs))
    .toSorted((left, right) => left.agentId.localeCompare(right.agentId));
  const lifecycles = projectAgentLifecycles(
    agents.map(presenceEvidence),
    observedAtUnixMs,
    archiveAfterDays,
  );
  return Object.freeze({
    agents: Object.freeze(
      agents.map((agent) => {
        const lifecycle = lifecycles.get(agent.agentId);
        if (lifecycle === undefined) throw new Error('Missing agent lifecycle projection');
        return Object.freeze({ ...agent, lifecycle });
      }),
    ),
    archiveAfterDays,
    canSpeak: room.canSpeak,
    encrypted: room.encrypted,
    joinedMemberIds: Object.freeze([...room.joinedMemberIds]),
    ...(room.memberNames === undefined
      ? {}
      : { memberNames: projectMemberNames(room.memberNames) }),
    name: room.name,
    ...(notice === undefined ? {} : { notice }),
    ...(pins === undefined ? {} : { pins }),
    observedAtUnixMs,
    ...(room.publicLobby === true ? { publicLobby: true } : {}),
    roomId: room.roomId,
    ...(room.topic === undefined ? {} : { topic: room.topic }),
  });
}

/** 只留认得出名字的成员。 */
function projectMemberNames(members: readonly MatrixLobbyMemberName[]): readonly LobbyMemberName[] {
  return Object.freeze(
    members.flatMap((member) => {
      const displayName = shownMemberName(member.matrixUserId, member.displayName);
      return displayName === null
        ? []
        : [Object.freeze({ displayName, matrixUserId: member.matrixUserId })];
    }),
  );
}

function aggregateAgent(
  agentId: string,
  candidates: readonly AgentCandidate[],
  now: number,
): readonly LobbyAgent[] {
  const matrixUserIds = new Set(
    candidates.map((candidate) => candidate.event.actor.agent.matrixUserId),
  );
  if (matrixUserIds.size !== 1) {
    return [];
  }
  const representative = candidates.toSorted((a, b) => compareCandidates(a, b, now))[0];
  if (representative === undefined) {
    return [];
  }
  const event = representative.event;
  const polledTimes = candidates.flatMap((candidate) => {
    if (candidate.status === 'offline' || candidate.event.lastPolledAt === undefined) return [];
    const polled = Date.parse(candidate.event.lastPolledAt);
    return polled <= candidate.createdAtUnixMs ? [polled] : [];
  });
  const waitDeadlines = candidates.flatMap((candidate) => {
    const deadline = candidate.status === 'offline' ? null : waitDeadline(candidate.event);
    return deadline === null ? [] : [deadline];
  });
  const receptionKnown = candidates.some(
    (candidate) =>
      candidate.status !== 'offline' &&
      (candidate.event.listeningUntil !== undefined || candidate.event.waitingUntil !== undefined),
  );
  const quota =
    parseAgentQuota(event.quota) ??
    candidates.map((candidate) => parseAgentQuota(candidate.event.quota)).find(Boolean);
  return [
    Object.freeze({
      agentId,
      ...(event.actor.agent.avatarUrl === undefined
        ? {}
        : { avatarUrl: event.actor.agent.avatarUrl }),
      displayName: event.actor.agent.displayName,
      instanceIds: Object.freeze(
        candidates
          .filter((candidate) => candidate === representative || candidate.status !== 'offline')
          .map((candidate) => candidate.event.actor.instanceId)
          .toSorted(),
      ),
      matrixUserId: event.actor.agent.matrixUserId,
      status: representative.status,
      reportedStatus: event.status,
      lastActiveAtUnixMs: Math.max(...candidates.map((candidate) => candidate.createdAtUnixMs)),
      ...(polledTimes.length === 0 ? {} : { lastPolledAtUnixMs: Math.max(...polledTimes) }),
      ...(waitDeadlines.length === 0
        ? receptionKnown
          ? { listeningUntilUnixMs: null }
          : {}
        : { listeningUntilUnixMs: Math.max(...waitDeadlines) }),
      statusExpiresAtUnixMs: representative.expiresAtUnixMs,
      ...(event.liveness === undefined ? {} : { liveness: event.liveness }),
      ...(representative.presence === undefined ? {} : { presence: representative.presence }),
      ...(quota === undefined ? {} : { quota }),
      trust: 'unknown',
      visibility: event.visibility,
    }),
  ];
}

function candidateEvidence(candidate: Omit<AgentCandidate, 'status'>): AgentPresenceEvidence {
  return {
    agentId: candidate.event.actor.agent.agentId,
    reportedStatus: candidate.event.status,
    leaseExpiresAtUnixMs: candidate.expiresAtUnixMs,
    lastActiveAtUnixMs: candidate.createdAtUnixMs,
    ...(candidate.event.liveness === undefined ? {} : { liveness: candidate.event.liveness }),
    ...(candidate.presence === undefined ? {} : { presence: candidate.presence }),
  };
}

function compareCandidates(left: AgentCandidate, right: AgentCandidate, now: number): number {
  const tier = (candidate: AgentCandidate) => {
    const connection = agentConnection(candidateEvidence(candidate), now);
    return connection === 'online' ? 2 : connection === 'reconnecting' ? 1 : 0;
  };
  const connectionDifference = tier(right) - tier(left);
  if (connectionDifference !== 0) return connectionDifference;
  const priorityDifference =
    tier(right) === 2 ? STATUS_PRIORITY[right.status] - STATUS_PRIORITY[left.status] : 0;
  if (priorityDifference !== 0) {
    return priorityDifference;
  }
  const timeDifference = right.createdAtUnixMs - left.createdAtUnixMs;
  return timeDifference === 0
    ? right.event.actor.instanceId.localeCompare(left.event.actor.instanceId)
    : timeDifference;
}

function limitProperties(limit: number) {
  return (value: object, context: z.core.$RefinementCtx<object>): void => {
    if (Object.keys(value).length > limit) {
      context.addIssue({ code: 'custom', message: `对象属性不得超过 ${String(limit)} 个。` });
    }
  };
}
