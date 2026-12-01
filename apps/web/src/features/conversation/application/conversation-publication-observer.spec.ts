import { afterEach, describe, expect, it, vi } from 'vitest';

import type { RoomMessageSignal } from '@/features/messages/domain/message';
import type {
  MessagePublicationRequest,
  MessagePublicationResult,
  MessagePublisher,
} from '@/features/messages/domain/publication';
import { ok } from '@/shared/result';

import type { PublishedConversation } from '../domain/published-conversation';
import { ConversationWorkspaceStore } from './conversation-workspace-store';

const roomId = '!room:room.test';
const owner = '@owner:room.test';
const alice = '@alice:room.test';
const releases: (() => void)[] = [];

afterEach(async () => {
  for (const release of releases.splice(0)) release();
  await Promise.resolve();
});

function setup(
  publish: (request: MessagePublicationRequest) => Promise<MessagePublicationResult> = (request) =>
    Promise.resolve(
      ok({
        kind: 'published',
        submissionId: request.submissionId,
        matrixEventId: '$sent',
        reused: false,
      }),
    ),
  observer: (published: PublishedConversation) => void = () => undefined,
) {
  const observed = vi.fn(observer);
  const reconcile = vi.fn((id: string): Promise<MessagePublicationResult> =>
    Promise.resolve(
      ok({ kind: 'published', submissionId: id, matrixEventId: '$sent', reused: true }),
    ),
  );
  const publisher: MessagePublisher = {
    publish: vi.fn(publish),
    reconcile,
    resolveIdentity: () =>
      Promise.resolve(
        ok({
          kind: 'human',
          matrixUserId: owner,
          displayName: 'Owner',
          principalId: '01990d9e-8400-7000-8000-000000000001',
          source: 'matrix_human_session',
        }),
      ),
  };
  let serial = 0;
  const ids = {
    next: () => `01990d9e-8400-7000-8000-${String((serial += 1)).padStart(12, '0')}`,
  };
  const workspace = new ConversationWorkspaceStore(publisher, ids, undefined, undefined, observed);
  releases.push(workspace.retain());
  return { observed, workspace };
}

async function open(workspace: ConversationWorkspaceStore) {
  const session = workspace.room(roomId);
  releases.push(session.subscribe(() => undefined));
  await vi.waitFor(() => {
    expect(session.editable).toBe(true);
  });
  return session;
}

function aliceSaid(): RoomMessageSignal {
  return {
    actor: {
      kind: 'human',
      displayName: 'Alice',
      matrixUserId: alice,
      principalId: '01990d9e-8400-7000-8000-00000000a11c',
      provenance: 'human',
    },
    content: null,
    edited: false,
    endToEndEncrypted: true,
    lifecycle: 'active',
    matrixEventId: '$earlier',
    messageId: '01990d9e-8400-7000-8000-0000000000aa',
    preview: null,
    roomId,
    serverTimestamp: 1,
    signatureStatus: 'matrix_sender_matched',
  };
}

describe('发出去一条以后交给观察者（推送的“找你”提示）', () => {
  it('交出房间、事件、发的人、正文和点了谁，只交一次', async () => {
    const { observed, workspace } = setup();
    const session = await open(workspace);

    session.changeText('看一下这个');
    session.mention(alice);
    session.submit();

    await vi.waitFor(() => {
      expect(observed).toHaveBeenCalledTimes(1);
    });
    expect(observed).toHaveBeenCalledWith({
      roomId,
      eventId: '$sent',
      sender: owner,
      text: '看一下这个',
      mentions: [alice],
      mentionsEveryone: false,
      replyTo: null,
    });
    expect(session.getSnapshot().text).toBe('');
  });

  it('回复的那句是谁说的，在输入框清掉以前交出去', async () => {
    const { observed, workspace } = setup();
    const session = await open(workspace);

    session.respond(aliceSaid());
    session.removeMention(alice);
    session.changeText('收到');
    session.submit();

    await vi.waitFor(() => {
      expect(observed).toHaveBeenCalledTimes(1);
    });
    expect(observed).toHaveBeenCalledWith(
      expect.objectContaining({ replyTo: alice, mentions: [], text: '收到' }),
    );
    expect(session.getSnapshot().reply).toBeNull();
  });

  it('@所有人也交', async () => {
    const { observed, workspace } = setup();
    const session = await open(workspace);

    session.changeText('大家看一下');
    session.mentionEveryone();
    session.submit();

    await vi.waitFor(() => {
      expect(observed).toHaveBeenCalledWith(expect.objectContaining({ mentionsEveryone: true }));
    });
  });

  it('落在 Matrix 上、只差绑定正文时就交，补完绑定不再交一次', async () => {
    const { observed, workspace } = setup((request) =>
      Promise.resolve(
        ok({
          kind: 'accepted_binding_pending',
          submissionId: request.submissionId,
          matrixEventId: '$sent',
        }),
      ),
    );
    const session = await open(workspace);

    session.changeText('看一下');
    session.mention(alice);
    session.submit();
    await vi.waitFor(() => {
      expect(observed).toHaveBeenCalledTimes(1);
    });
    session.reconcile();
    await vi.waitFor(() => {
      expect(session.getSnapshot().publication.matches('published')).toBe(true);
    });

    expect(observed).toHaveBeenCalledTimes(1);
  });

  it('还不知道发没发出去时不交', async () => {
    const { observed, workspace } = setup((request) =>
      Promise.resolve(
        ok({
          kind: 'pending_reconciliation',
          submissionId: request.submissionId,
          transactionId: `agent-room-message-${request.submissionId}`,
        }),
      ),
    );
    const session = await open(workspace);

    session.changeText('看一下');
    session.submit();
    await vi.waitFor(() => {
      expect(session.getSnapshot().publication.matches('unknown')).toBe(true);
    });

    expect(observed).not.toHaveBeenCalled();
  });

  it('观察者出错不影响发消息', async () => {
    const { observed, workspace } = setup(undefined, () => {
      throw new Error('observer broke');
    });
    const session = await open(workspace);

    session.changeText('看一下');
    session.submit();

    await vi.waitFor(() => {
      expect(session.getSnapshot().publication.matches('published')).toBe(true);
    });
    expect(observed).toHaveBeenCalledTimes(1);
    expect(session.getSnapshot().text).toBe('');
  });
});
