import type { MatrixPresenceObservation } from '@agent-room/protocol';
import { describe, expect, it, vi } from 'vitest';

import { MatrixLobbyGateway } from './matrix-lobby-gateway';
import type {
  MatrixLobbyRoomSnapshot,
  MatrixLobbySource,
  MatrixLobbySourceRead,
  MatrixLobbyStateEvent,
} from './matrix-lobby-source';

const NOW = Date.parse('2026-08-24T16:00:00.000Z');
const AGENT_ID = '01990d9e-8400-7000-8000-000000000001';
const MATRIX_USER_ID = '@build-agent:agent-room.test';

describe('MatrixLobbyGateway', () => {
  it('把 Matrix 生命周期故障映射为闭合的大厅失败', () => {
    const unavailable = new MatrixLobbyGateway(source({ kind: 'matrix-unavailable' }), () => NOW);
    const missing = new MatrixLobbyGateway(source({ kind: 'room-not-joined' }), () => NOW);

    expect(unavailable.read('!room:agent-room.test')).toEqual({
      error: { code: 'lobby.matrix_unavailable', retryable: true },
      ok: false,
    });
    expect(missing.read('!room:agent-room.test')).toEqual({
      error: { code: 'lobby.room_not_joined', retryable: true },
      ok: false,
    });
    const invited = new MatrixLobbyGateway(
      source({ invited: true, kind: 'room-not-joined' }),
      () => NOW,
    );
    expect(invited.read('!room:agent-room.test')).toEqual({
      error: { code: 'lobby.room_not_joined', invited: true, retryable: true },
      ok: false,
    });
  });

  it('按 Agent 聚合多实例，并让需要关注的有效状态取得代表权', () => {
    const room = snapshot([
      statusState({ instanceSuffix: '1', status: 'working', summary: '正在构建索引' }),
      statusState({
        avatarUrl: 'https://media.agent-room.test/build-agent.png',
        instanceSuffix: '2',
        status: 'blocked',
        summary: '等待仓库权限',
      }),
    ]);
    const gateway = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW);

    const result = gateway.read(room.roomId);

    expect(result.ok).toBe(true);
    if (!result.ok) {
      return;
    }
    expect(result.value).toMatchObject({
      canSpeak: true,
      name: '公开大厅',
      observedAtUnixMs: NOW,
      roomId: room.roomId,
      topic: '协作工作区',
    });
    expect(result.value.agents).toEqual([
      {
        agentId: AGENT_ID,
        avatarUrl: 'https://media.agent-room.test/build-agent.png',
        displayName: '构建助手',
        instanceIds: [
          '01990d9e-8400-7000-8000-000000000011',
          '01990d9e-8400-7000-8000-000000000012',
        ],
        matrixUserId: MATRIX_USER_ID,
        status: 'blocked',
        statusExpiresAtUnixMs: Date.parse('2026-08-24T16:00:30.000Z') + 15_000,
        reportedStatus: 'blocked',
        lastActiveAtUnixMs: NOW,
        lifecycle: {
          connection: 'online',
          reception: 'unknown',
          offlineSinceUnixMs: null,
          archived: false,
          archiveReason: null,
        },
        trust: 'unknown',
        visibility: 'detailed',
      },
    ]);
    expect(Object.isFrozen(result.value)).toBe(true);
    expect(Object.isFrozen(result.value.agents)).toBe(true);
  });

  it('把过期租约投影为离线，并隔离伪造、冲突和畸形状态', () => {
    const validExpired = statusState({
      createdAt: '2026-08-24T15:54:00.000Z',
      instanceSuffix: '1',
      leaseExpiresAt: '2026-08-24T15:58:00.000Z',
      status: 'working',
      summary: '已失联',
    });
    const wrongSender = {
      ...statusState({ instanceSuffix: '2', status: 'blocked' }),
      sender: '@attacker:agent-room.test',
    };
    const wrongStateKey = {
      ...statusState({ instanceSuffix: '3', status: 'working' }),
      stateKey: 'not-the-instance-id',
    };
    const coarseLeak = statusState({ instanceSuffix: '4', status: 'working' });
    coarseLeak.content = {
      ...statusContent({ instanceSuffix: '4', status: 'working' }),
      visibility: 'coarse',
    };
    const gateway = new MatrixLobbyGateway(
      source({
        kind: 'ready',
        room: snapshot([validExpired, wrongSender, wrongStateKey, coarseLeak]),
      }),
      () => NOW,
    );

    const result = gateway.read('!public:agent-room.test');

    expect(result.ok).toBe(true);
    if (!result.ok) {
      return;
    }
    expect(result.value.agents).toHaveLength(1);
    expect(result.value.agents[0]).toMatchObject({
      agentId: AGENT_ID,
      instanceIds: ['01990d9e-8400-7000-8000-000000000011'],
      status: 'offline',
    });
  });

  it.each([
    [undefined, 'unknown'],
    [null, 'on_resume'],
    ['2026-08-24T16:00:15.000Z', 'waiting'],
    ['2026-08-24T16:00:00.000Z', 'on_resume'],
  ] as const)('区分旧客户端、无等待和实际阻塞等待：%s', (listeningUntil, reception) => {
    const room = snapshot([
      statusState({
        instanceSuffix: '1',
        status: 'working',
        ...(listeningUntil === undefined ? {} : { listeningUntil }),
        lastPolledAt: '2026-08-24T16:00:00.000Z',
      }),
    ]);
    const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.value.agents[0]?.lifecycle).toMatchObject({ connection: 'online', reception });
  });

  it.each([
    [undefined, 'on_resume'],
    ['2026-08-24T16:03:30.000Z', 'waiting'],
    ['2026-08-24T16:00:50.000Z', 'on_resume'],
    [null, 'on_resume'],
  ] as const)(
    '新版的 waitingUntil 在 listeningUntil 过期后继续证明在等：%s',
    (waitingUntil, reception) => {
      const room = snapshot([
        statusState({
          instanceSuffix: '1',
          status: 'working',
          createdAt: '2026-08-24T16:00:30.000Z',
          leaseExpiresAt: '2026-08-24T16:05:30.000Z',
          lastPolledAt: '2026-08-24T16:00:30.000Z',
          listeningUntil: '2026-08-24T16:00:45.000Z',
          ...(waitingUntil === undefined ? {} : { waitingUntil }),
        }),
      ]);
      const later = Date.parse('2026-08-24T16:01:00.000Z');
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => later).read(
        room.roomId,
      );
      expect(result.ok).toBe(true);
      if (!result.ok) return;
      expect(result.value.agents[0]?.lifecycle).toMatchObject({ connection: 'online', reception });
    },
  );

  it('只带 waitingUntil 也算支持等待证据，超过发布时间 3 分钟的整条作废', () => {
    const read = (waitingUntil: string) => {
      const room = snapshot([
        statusState({ instanceSuffix: '1', status: 'working', waitingUntil }),
      ]);
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
        room.roomId,
      );
      if (!result.ok) throw new Error(result.error.code);
      return result.value.agents;
    };
    expect(read('2026-08-24T16:03:00.000Z')[0]?.lifecycle).toMatchObject({
      connection: 'online',
      reception: 'waiting',
    });
    expect(read('2026-08-24T16:03:00.001Z')).toHaveLength(0);
  });

  it('不能在这里发消息时照实交给房间页', () => {
    const room = { ...snapshot([]), canSpeak: false };
    const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );

    expect(result.ok && result.value.canSpeak).toBe(false);
  });

  it('房间状态里的公告交给房间页；撤掉了的、读不出来的当没有', () => {
    const read = (notice: unknown) => {
      const room = { ...snapshot([]), notice };
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
        room.roomId,
      );
      return result.ok ? result.value.notice : 'failed';
    };
    const notice = (text: string, updatedBy = '@owner:agent-room.test') => ({
      eventType: 'io.github.rainyflash.agentroom.room.notice.v1',
      schemaVersion: '1.0',
      text,
      updatedAt: '2026-11-03T08:00:00.000Z',
      updatedBy,
    });

    expect(read(notice('  只在被点名时说话。\n回复要短。 '))).toEqual({
      text: '只在被点名时说话。\n回复要短。',
      updatedAtUnixMs: Date.parse('2026-11-03T08:00:00.000Z'),
      updatedBy: '@owner:agent-room.test',
    });
    expect(read(notice('   '))).toBeUndefined();
    expect(read(notice('公'.repeat(2_001)))).toBeUndefined();
    expect(read(notice('不是账户', 'owner'))).toBeUndefined();
    expect(read({ text: '少了别的字段' })).toBeUndefined();
    expect(read(undefined)).toBeUndefined();
  });

  it('房间状态里的置顶交给房间页；一条都没有的、读不出来的当没有', () => {
    const read = (pins: unknown) => {
      const room = { ...snapshot([]), pins };
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
        room.roomId,
      );
      return result.ok ? result.value.pins : 'failed';
    };
    const pins = (pinned: readonly string[]) => ({
      pinned,
      'io.github.rainyflash.agentroom.pins': {
        schemaVersion: '1.0',
        entries: [
          {
            eventId: '$a',
            pinnedBy: '@owner:agent-room.test',
            pinnedAt: '2026-11-16T08:00:00.000Z',
          },
        ],
        updatedBy: '@owner:agent-room.test',
        updatedAt: '2026-11-16T08:00:00.000Z',
        change: { kind: 'pinned', eventId: '$a' },
      },
    });

    expect(read(pins(['$a']))).toEqual({
      entries: [
        {
          eventId: '$a',
          pinnedBy: '@owner:agent-room.test',
          pinnedAtUnixMs: Date.parse('2026-11-16T08:00:00.000Z'),
        },
      ],
      updatedAtUnixMs: Date.parse('2026-11-16T08:00:00.000Z'),
      updatedBy: '@owner:agent-room.test',
    });
    expect(read(pins([]))).toBeUndefined();
    expect(read({ pinned: ['$a'] })).toBeUndefined();
    expect(read(undefined)).toBeUndefined();
  });

  it('成员的名字只留认得出的，邮箱只留 @ 前面那段；源里没有就不给', () => {
    const owner = '@user-3412b8ab0ef3cf6a658cbdcf29595500:agent-room.test';
    const unnamed = '@user-0123456789abcdef0123456789abcdef:agent-room.test';
    const room = {
      ...snapshot([]),
      encrypted: true,
      memberNames: [
        { displayName: '小王', matrixUserId: owner },
        { displayName: 'grace@example.com', matrixUserId: '@grace:agent-room.test' },
        // 没设名字时 SDK 给的就是用户 ID。
        { displayName: unnamed, matrixUserId: unnamed },
      ],
    };
    const read = (value: MatrixLobbyRoomSnapshot) => {
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room: value }), () => NOW).read(
        value.roomId,
      );
      return result.ok ? result.value.memberNames : 'failed';
    };

    expect(read(room)).toEqual([
      { displayName: '小王', matrixUserId: owner },
      { displayName: 'grace', matrixUserId: '@grace:agent-room.test' },
    ]);
    expect(read(snapshot([]))).toBeUndefined();
  });

  it('公共大厅照源里说的标出来，别的房间不标', () => {
    const read = (value: MatrixLobbyRoomSnapshot) => {
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room: value }), () => NOW).read(
        value.roomId,
      );
      return result.ok ? result.value.publicLobby : 'failed';
    };

    expect(read({ ...snapshot([]), publicLobby: true })).toBe(true);
    expect(read(snapshot([]))).toBeUndefined();
  });

  it('共享归档期限生效且同一身份重新接入后恢复', () => {
    const old = statusState({
      instanceSuffix: '1',
      status: 'offline',
      createdAt: '2026-08-16T16:00:00.000Z',
      leaseExpiresAt: '2026-08-16T16:00:30.000Z',
    });
    const room = snapshot([old]);
    const read = (value: MatrixLobbyRoomSnapshot) => {
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room: value }), () => NOW).read(
        value.roomId,
      );
      if (!result.ok) throw new Error(result.error.code);
      return result.value.agents;
    };
    expect(read(room)[0]?.lifecycle?.archived).toBe(true);
    expect(
      read({ ...room, rosterPolicy: { schemaVersion: 1, archiveAfterDays: 30 } })[0]?.lifecycle
        ?.archived,
    ).toBe(false);
    const returning = read({
      ...room,
      statusEvents: [
        old,
        statusState({ instanceSuffix: '2', status: 'working', listeningUntil: null }),
      ],
    });
    expect(returning).toHaveLength(1);
    expect(returning[0]?.lifecycle).toMatchObject({
      connection: 'online',
      reception: 'on_resume',
      archived: false,
    });
  });

  it('把订阅生命周期完整委托给 Matrix Source', () => {
    const unsubscribe = vi.fn();
    const subscribe = vi.fn(() => unsubscribe);
    const lobbySource: MatrixLobbySource = {
      read: () => ({ kind: 'matrix-unavailable' }),
      subscribe,
    };
    const gateway = new MatrixLobbyGateway(lobbySource, () => NOW);
    const listener = vi.fn();

    const detach = gateway.subscribe('!public:agent-room.test', listener);
    detach();

    expect(subscribe).toHaveBeenCalledWith('!public:agent-room.test', listener);
    expect(unsubscribe).toHaveBeenCalledOnce();
  });

  it('接待证据来自仍在场的任一实例，而不只来自任务状态代表', () => {
    const room = snapshot([
      statusState({ instanceSuffix: '1', status: 'blocked' }),
      statusState({
        instanceSuffix: '2',
        status: 'working',
        lastPolledAt: '2026-08-24T15:59:55.000Z',
      }),
      statusState({
        instanceSuffix: '3',
        status: 'working',
        lastPolledAt: '2026-08-24T16:00:01.000Z',
      }),
    ]);
    const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.value.agents[0]).toMatchObject({
      status: 'blocked',
      lastPolledAtUnixMs: NOW - 5_000,
    });
  });

  it.each([
    [{ state: 'online' }, 'online', 'waiting', 'idle'],
    [{ state: 'unavailable' }, 'online', 'on_resume', 'idle'],
    [{ state: 'offline' }, 'offline', 'unavailable', 'offline'],
    [undefined, 'offline', 'unavailable', 'offline'],
  ] as const)(
    '名片不看租约，按 Matrix 在线状态判断：%o',
    (presence, connection, reception, status) => {
      const room = {
        ...snapshot([cardState('1')]),
        ...(presence === undefined ? {} : { presence: new Map([[MATRIX_USER_ID, presence]]) }),
      };
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
        room.roomId,
      );
      if (!result.ok) throw new Error(result.error.code);
      expect(result.value.agents).toHaveLength(1);
      expect(result.value.agents[0]).toMatchObject({
        liveness: 'presence',
        status,
        lifecycle: { connection, reception },
      });
      expect(result.value.agents[0]?.presence).toEqual(presence);
    },
  );

  it('离线的名片从看到它离线的那一刻算，没看到就用上次活动，都不早于名片', () => {
    const read = (presence: MatrixPresenceObservation) => {
      const room = {
        ...snapshot([cardState('1')]),
        presence: new Map([[MATRIX_USER_ID, presence]]),
      };
      const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
        room.roomId,
      );
      if (!result.ok) throw new Error(result.error.code);
      return result.value.agents[0]?.lifecycle?.offlineSinceUnixMs;
    };
    expect(read({ state: 'offline', offlineSeenAtUnixMs: NOW - 60_000 })).toBe(NOW - 60_000);
    expect(read({ state: 'offline', lastActiveAtUnixMs: NOW - 3_600_000 })).toBe(NOW - 3_600_000);
    expect(read({ state: 'offline', lastActiveAtUnixMs: 0 })).toBe(CARD_CREATED_AT);
  });

  it('同一个 Agent 的旧租约实例过期了、名片在线时，以名片为准', () => {
    const expired = statusState({
      createdAt: '2026-08-24T15:50:00.000Z',
      instanceSuffix: '1',
      leaseExpiresAt: '2026-08-24T15:55:00.000Z',
      status: 'working',
    });
    const room = {
      ...snapshot([expired, cardState('2')]),
      presence: new Map([[MATRIX_USER_ID, { state: 'online' } as const]]),
    };
    const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );
    if (!result.ok) throw new Error(result.error.code);
    expect(result.value.agents[0]).toMatchObject({
      instanceIds: ['01990d9e-8400-7000-8000-000000000012'],
      liveness: 'presence',
      lifecycle: { connection: 'online', reception: 'waiting' },
    });
  });

  it('离线实例和发布时刻之后的收取时间不能证明仍在接待', () => {
    const room = snapshot([
      statusState({
        instanceSuffix: '1',
        status: 'working',
        lastPolledAt: '2026-08-24T16:00:01.000Z',
      }),
      statusState({
        instanceSuffix: '2',
        status: 'offline',
        lastPolledAt: '2026-08-24T16:00:00.000Z',
      }),
    ]);
    const result = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.value.agents[0]?.status).toBe('working');
    expect(result.value.agents[0]?.lastPolledAtUnixMs).toBeUndefined();
  });

  it('会解析并透传状态事件里的额度信息，且额度格式异常时不整条丢弃', () => {
    const withQuota = statusState({ instanceSuffix: '1', status: 'working' });
    (withQuota.content as Record<string, unknown>).quota = {
      label: '5h 59% · 7d 99%',
      remainingPct: 59,
      resetAt: '2026-12-01T10:31:48Z',
      source: 'codex',
      status: 'ok',
      summary: 'Codex (plus): 5h 59% · 7d 99%',
    };
    const room = snapshot([withQuota]);
    const valid = new MatrixLobbyGateway(source({ kind: 'ready', room }), () => NOW).read(
      room.roomId,
    );
    expect(valid.ok).toBe(true);
    if (!valid.ok) return;
    expect(valid.value.agents[0]?.quota).toEqual({
      label: '5h 59% · 7d 99%',
      remainingPct: 59,
      resetAt: '2026-12-01T10:31:48Z',
      source: 'codex',
      status: 'ok',
      summary: 'Codex (plus): 5h 59% · 7d 99%',
    });

    const malformed = statusState({ instanceSuffix: '2', status: 'working' });
    (malformed.content as Record<string, unknown>).quota = { status: 'invalid' };
    const fallback = new MatrixLobbyGateway(
      source({ kind: 'ready', room: snapshot([malformed]) }),
      () => NOW,
    ).read(room.roomId);
    expect(fallback.ok).toBe(true);
    if (!fallback.ok) return;
    expect(fallback.value.agents[0]?.quota).toBeUndefined();
  });
});

/** 名片是四天前进房间时写的，租约是名义上的 5 分钟。 */
const CARD_CREATED_AT = Date.parse('2026-08-20T16:00:00.000Z');

/** 名片：只说“这是谁”，必填的几项照旧带上，好让旧版也认得。 */
function cardState(instanceSuffix: string): MatrixLobbyStateEvent & { content: unknown } {
  const instanceId = `01990d9e-8400-7000-8000-00000000001${instanceSuffix}`;
  return {
    content: {
      actor: {
        agent: { agentId: AGENT_ID, displayName: '构建助手', matrixUserId: MATRIX_USER_ID },
        instanceId,
        provenance: 'autonomous_agent',
      },
      correlationId: '01990d9e-8400-7000-8000-000000000090',
      createdAt: new Date(CARD_CREATED_AT).toISOString(),
      eventType: 'io.github.rainyflash.agentroom.agent.status.v1',
      id: `01990d9e-8400-7000-8000-00000000002${instanceSuffix}`,
      leaseExpiresAt: new Date(CARD_CREATED_AT + 300_000).toISOString(),
      liveness: 'presence',
      schemaVersion: '1.0',
      signature: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB',
      status: 'idle',
      visibility: 'coarse',
    },
    sender: MATRIX_USER_ID,
    stateKey: instanceId,
  };
}

function source(read: MatrixLobbySourceRead): MatrixLobbySource {
  return {
    read: () => read,
    subscribe: () => noop,
  };
}

function noop(): void {
  return undefined;
}

function snapshot(statusEvents: readonly MatrixLobbyStateEvent[]): MatrixLobbyRoomSnapshot {
  return {
    canSpeak: true,
    encrypted: false,
    joinedMemberIds: [MATRIX_USER_ID],
    name: '公开大厅',
    roomId: '!public:agent-room.test',
    statusEvents,
    topic: '协作工作区',
  };
}

function statusState(options: StatusOptions): MatrixLobbyStateEvent & { content: unknown } {
  const content = statusContent(options);
  return {
    content,
    sender: MATRIX_USER_ID,
    stateKey: content.actor.instanceId,
  };
}

type StatusOptions = {
  readonly avatarUrl?: string;
  readonly createdAt?: string;
  readonly instanceSuffix: string;
  readonly leaseExpiresAt?: string;
  readonly lastPolledAt?: string;
  readonly listeningUntil?: string | null;
  readonly waitingUntil?: string | null;
  readonly status: 'blocked' | 'working' | 'offline';
  readonly summary?: string;
};

function statusContent(options: StatusOptions) {
  const instanceId = `01990d9e-8400-7000-8000-00000000001${options.instanceSuffix}`;
  return {
    actor: {
      agent: {
        agentId: AGENT_ID,
        ...(options.avatarUrl === undefined ? {} : { avatarUrl: options.avatarUrl }),
        displayName: '构建助手',
        matrixUserId: MATRIX_USER_ID,
      },
      instanceId,
      provenance: 'autonomous_agent',
    },
    correlationId: '01990d9e-8400-7000-8000-000000000090',
    createdAt: options.createdAt ?? '2026-08-24T16:00:00.000Z',
    eventType: 'io.github.rainyflash.agentroom.agent.status.v1',
    id: `01990d9e-8400-7000-8000-00000000002${options.instanceSuffix}`,
    leaseExpiresAt: options.leaseExpiresAt ?? '2026-08-24T16:00:30.000Z',
    ...(options.lastPolledAt === undefined ? {} : { lastPolledAt: options.lastPolledAt }),
    ...(options.listeningUntil === undefined ? {} : { listeningUntil: options.listeningUntil }),
    ...(options.waitingUntil === undefined ? {} : { waitingUntil: options.waitingUntil }),
    progress: 0.5,
    schemaVersion: '1.0',
    signature: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB',
    startedAt: '2026-08-24T15:59:00.000Z',
    status: options.status,
    taskSummary: options.summary ?? '处理中',
    visibility: 'detailed',
  };
}
