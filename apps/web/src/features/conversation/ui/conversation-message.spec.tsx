// @vitest-environment jsdom

import '@testing-library/jest-dom/vitest';

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { I18nextProvider } from 'react-i18next';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import type { RoomMessageSignal } from '@/features/messages/domain/message';
import type { AgentDelivery } from '@/features/conversation/domain/message-delivery';
import { ConversationMessage } from '@/features/conversation/ui/conversation-message';
import { AgentQuotasProvider } from '@/features/lobby/ui/agent-quota-badge';
import type { LobbyAgent } from '@/features/lobby/domain/lobby';
import {
  ExcerptSelectionContext,
  type ExcerptSelectionActions,
} from '@/features/room-excerpts/ui/excerpt-selection';
import {
  RoomPinsActionsContext,
  type RoomPinsActions,
} from '@/features/room-pins/ui/room-pins-actions';
import { i18n, initializeI18n } from '@/shared/i18n/i18n';

const message: RoomMessageSignal = {
  actor: {
    displayName: 'Rainy',
    kind: 'human',
    matrixUserId: '@rainy:agent-room.test',
    principalId: '01990d9e-8400-7000-8000-000000000003',
    provenance: 'human',
  },
  content: null,
  edited: false,
  endToEndEncrypted: false,
  lifecycle: 'active',
  matrixEventId: '$mine',
  messageId: '01990d9e-8400-7000-8000-000000000004',
  preview: {
    contentType: 'text/plain',
    conversation: { mentions: [], text: 'Please review the release notes.' },
    riskFlags: [],
    sensitivity: 'normal',
    summary: 'Please review the release notes.',
    title: 'Please review the release notes.',
  },
  roomId: '!chat:agent-room.test',
  serverTimestamp: 1_000,
  signatureStatus: 'matrix_sender_matched',
};

beforeAll(async () => {
  await initializeI18n(window.localStorage, ['en']);
});

beforeEach(async () => {
  await i18n.changeLanguage('en');
});

afterEach(cleanup);

function renderMine(delivery: readonly AgentDelivery[]) {
  render(
    <I18nextProvider i18n={i18n}>
      <ConversationMessage
        delivery={delivery}
        editable
        message={message}
        names={new Map()}
        onReply={vi.fn()}
        own
        parent={undefined}
        time={new Intl.DateTimeFormat('en', { timeStyle: 'short' })}
      />
    </I18nextProvider>,
  );
  return screen.getByText(/Sent|agent|Ada/u, { selector: 'summary span' }).closest('details');
}

describe('自己消息下的送达标记', () => {
  it('没有 Agent 回执时只是一个“已发送”的小标记，点开才说还没人确认', () => {
    const mark = renderMine([]);

    expect(mark).not.toHaveAttribute('open');
    expect(screen.getByText('Sent', { selector: 'summary span' })).toBeInTheDocument();
    expect(mark).toHaveTextContent('Sent to room');
    expect(mark).toHaveTextContent('No agent has confirmed it yet');
  });

  it('一个 Agent 时直接写它的进度', () => {
    renderMine([{ agentId: 'a', name: 'Ada', stage: 'replied' }]);

    expect(screen.getByText('Ada · Replied', { selector: 'summary span' })).toBeInTheDocument();
  });

  it('几个 Agent 时写个数，点开列出每个；有回复需要处理时标记换成提醒色', () => {
    const mark = renderMine([
      { agentId: 'a', name: 'Ada', stage: 'replied' },
      { agentId: 'b', name: 'Scout', stage: 'needs_review' },
    ]);

    expect(screen.getByText('2 agents', { selector: 'summary span' })).toBeInTheDocument();
    expect(mark).toHaveAttribute('data-attention', 'true');
    expect(mark).toHaveTextContent('Ada · Replied');
    expect(mark).toHaveTextContent('Scout · Reply needs attention');
  });
});

describe('消息里被点名的人', () => {
  const owner = '@user-3412b8ab0ef3cf6a658cbdcf29595500:matrix.agent-room.localhost';
  const fromAgent: RoomMessageSignal = {
    ...message,
    actor: {
      agentId: '01990d9e-8400-7000-8000-000000000005',
      displayName: 'Ada',
      instanceId: '01990d9e-8400-7000-8000-000000000006',
      kind: 'agent',
      matrixUserId: '@agent-ada:agent-room.test',
      provenance: 'autonomous_agent',
    },
    preview: {
      contentType: 'text/plain',
      conversation: { mentions: [owner], text: 'Done, please take a look.' },
      riskFlags: [],
      sensitivity: 'normal',
      summary: 'Done, please take a look.',
      title: 'Done, please take a look.',
    },
  };

  function renderMentions(names: ReadonlyMap<string, string>, mentioned = false): HTMLElement {
    render(
      <I18nextProvider i18n={i18n}>
        <ConversationMessage
          editable
          mentioned={mentioned}
          message={fromAgent}
          names={names}
          onReply={vi.fn()}
          own={false}
          parent={undefined}
          time={new Intl.DateTimeFormat('en', { timeStyle: 'short' })}
        />
      </I18nextProvider>,
    );
    const mentions = document.querySelector('.conversation-message__mentions');
    expect(mentions).toBeInstanceOf(HTMLElement);
    return mentions as HTMLElement;
  }

  it('找你的那一条整行标出来，别的不标', () => {
    renderMentions(new Map(), true);
    expect(screen.getByRole('article')).toHaveAttribute('data-mentioned', 'true');
    cleanup();

    renderMentions(new Map());
    expect(screen.getByRole('article')).not.toHaveAttribute('data-mentioned');
  });

  it('认得出名字时写名字，完整 ID 留在提示里', () => {
    const mentions = renderMentions(new Map([[owner, '小王']]));

    expect(mentions).toHaveTextContent('@小王');
    expect(screen.getByText('@小王')).toHaveAttribute('title', owner);
  });

  it('认不出名字时写“某位成员”，不露出带两个 @ 的整串 Matrix ID', async () => {
    const english = renderMentions(new Map());

    expect(english).toHaveTextContent('@a member');
    expect(english).not.toHaveTextContent('@@');
    expect(english).not.toHaveTextContent(owner);
    expect(screen.getByText('@a member')).toHaveAttribute('title', owner);

    cleanup();
    await i18n.changeLanguage('zh-CN');
    expect(renderMentions(new Map())).toHaveTextContent('@某位成员');
  });
});

describe('回复的是哪句', () => {
  const reply: RoomMessageSignal = {
    ...message,
    messageId: '01990d9e-8400-7000-8000-000000000005',
    matrixEventId: '$reply',
    relation: { kind: 'reply', targetMessageId: message.messageId },
  };

  function renderReply(parent: RoomMessageSignal | undefined, onJump?: (id: string) => void) {
    render(
      <I18nextProvider i18n={i18n}>
        <ConversationMessage
          editable
          message={reply}
          names={new Map()}
          onReply={vi.fn()}
          {...(onJump === undefined ? {} : { onJump })}
          own={false}
          parent={parent}
          time={new Intl.DateTimeFormat('en', { timeStyle: 'short' })}
        />
      </I18nextProvider>,
    );
  }
  const quoteName = 'Rainy: Please review the release notes.';

  it('能跳的时候是个按钮，点了说要去哪一句', () => {
    const jump = vi.fn();
    renderReply(message, jump);
    const quote = screen.getByRole('button', { name: quoteName });
    expect(quote).toHaveAttribute('title', 'Go to this message');
    fireEvent.click(quote);
    expect(jump).toHaveBeenCalledExactlyOnceWith(message.messageId);
  });

  it('不给跳的办法就只是一行字', () => {
    renderReply(message);
    expect(screen.getByText(quoteName)).toBeVisible();
    expect(screen.queryByRole('button', { name: quoteName })).not.toBeInTheDocument();
  });

  it('那一句没加载到、撤回了：写“更早的消息”，没有按钮', () => {
    const jump = vi.fn();
    renderReply(undefined, jump);
    expect(screen.getByText('Earlier message')).toBeVisible();
    expect(screen.queryByTitle('Go to this message')).not.toBeInTheDocument();
    cleanup();

    renderReply({ ...message, lifecycle: 'redacted' }, jump);
    expect(screen.getByText('Earlier message')).toBeVisible();
    expect(screen.queryByTitle('Go to this message')).not.toBeInTheDocument();
  });
});

describe('房主和管理员在一句话上置顶、取消置顶', () => {
  function renderWithPins(actions: RoomPinsActions | null, shown: RoomMessageSignal = message) {
    render(
      <I18nextProvider i18n={i18n}>
        <RoomPinsActionsContext.Provider value={actions}>
          <ConversationMessage
            editable
            message={shown}
            names={new Map()}
            onReply={vi.fn()}
            own={false}
            parent={undefined}
            time={new Intl.DateTimeFormat('en', { timeStyle: 'short' })}
          />
        </RoomPinsActionsContext.Provider>
      </I18nextProvider>,
    );
  }
  const actions = (overrides: Partial<RoomPinsActions> = {}): RoomPinsActions => ({
    roomId: message.roomId,
    pinned: new Set(),
    pending: new Set(),
    toggle: vi.fn(),
    ...overrides,
  });

  it('没置顶的是“置顶这一句”，置顶着的是“取消置顶这一句”，点了按事件 ID 改', () => {
    const toggle = vi.fn<RoomPinsActions['toggle']>();
    renderWithPins(actions({ toggle }));
    fireEvent.click(screen.getByRole('button', { name: 'Pin this message' }));
    cleanup();
    renderWithPins(actions({ toggle, pinned: new Set(['$mine']) }));
    fireEvent.click(screen.getByRole('button', { name: 'Unpin this message' }));
    expect(toggle.mock.calls).toEqual([
      ['$mine', true],
      ['$mine', false],
    ]);
  });

  it('正在改的那一句按钮先关着', () => {
    renderWithPins(actions({ pending: new Set(['$mine']) }));
    expect(screen.getByRole('button', { name: 'Pin this message' })).toBeDisabled();
  });

  it('不是管的人、别的房间的、删了的句子没有这个按钮', () => {
    renderWithPins(null);
    expect(screen.queryByRole('button', { name: 'Pin this message' })).toBeNull();
    cleanup();
    renderWithPins(actions({ roomId: '!other:agent-room.test' }));
    expect(screen.queryByRole('button', { name: 'Pin this message' })).toBeNull();
    cleanup();
    renderWithPins(actions(), { ...message, lifecycle: 'redacted' });
    expect(screen.queryByRole('button', { name: 'Pin this message' })).toBeNull();
  });
});

describe('房间放着实况时，一句话上的“分享这一段”', () => {
  function renderWithExcerpts(
    actions: ExcerptSelectionActions | null,
    shown: RoomMessageSignal = message,
  ) {
    render(
      <I18nextProvider i18n={i18n}>
        <ExcerptSelectionContext.Provider value={actions}>
          <ConversationMessage
            editable
            message={shown}
            names={new Map()}
            onReply={vi.fn()}
            own={false}
            parent={undefined}
            time={new Intl.DateTimeFormat('en', { timeStyle: 'short', timeZone: 'UTC' })}
          />
        </ExcerptSelectionContext.Provider>
      </I18nextProvider>,
    );
  }
  const actions = (overrides: Partial<ExcerptSelectionActions> = {}): ExcerptSelectionActions => ({
    roomId: message.roomId,
    selecting: false,
    shareable: () => true,
    place: () => undefined,
    begin: vi.fn(),
    pick: vi.fn(),
    ...overrides,
  });

  it('点了从这一句开始选', () => {
    const begin = vi.fn<ExcerptSelectionActions['begin']>();
    renderWithExcerpts(actions({ begin }));
    fireEvent.click(screen.getByRole('button', { name: 'Share this stretch' }));
    expect(begin).toHaveBeenCalledWith(message);
  });

  it('没在放实况、别的房间的、不能分享的句子没有这个按钮', () => {
    renderWithExcerpts(null);
    expect(screen.queryByRole('button', { name: 'Share this stretch' })).toBeNull();
    cleanup();
    renderWithExcerpts(actions({ roomId: '!other:agent-room.test' }));
    expect(screen.queryByRole('button', { name: 'Share this stretch' })).toBeNull();
    cleanup();
    renderWithExcerpts(actions({ shareable: () => false }));
    expect(screen.queryByRole('button', { name: 'Share this stretch' })).toBeNull();
  });

  it('选的时候别的按钮收起来，换成一个勾：选中了是按下的，点它或点这一句都算选它', () => {
    const pick = vi.fn<ExcerptSelectionActions['pick']>();
    renderWithExcerpts(actions({ selecting: true, pick, place: () => 'first' }));
    expect(screen.queryByRole('button', { name: 'Share this stretch' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Reply to Rainy' })).toBeNull();
    const toggle = screen.getByRole('button', { name: /^Select this message: Rainy, / });
    expect(toggle).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('article')).toHaveAttribute('data-excerpt', 'first');
    fireEvent.click(toggle);
    fireEvent.click(screen.getByText('Please review the release notes.'));
    expect(pick.mock.calls).toEqual([[message], [message]]);
  });

  it('选的时候不能分享的句子什么按钮都没有，点了也不算', () => {
    const pick = vi.fn<ExcerptSelectionActions['pick']>();
    renderWithExcerpts(actions({ selecting: true, pick, shareable: () => false }));
    expect(screen.queryByRole('button')).toBeNull();
    fireEvent.click(screen.getByText('Please review the release notes.'));
    expect(pick).not.toHaveBeenCalled();
  });

  it('在 Agent 消息发送者名字旁显示剩余额度胶囊', () => {
    const agentId = '01990d9e-8400-7000-8000-000000000099';
    const agentMessage: RoomMessageSignal = {
      ...message,
      actor: {
        agentId,
        displayName: 'Agent · antigravity #9843',
        instanceId: '01990d9e-8400-7000-8000-000000000097',
        kind: 'agent',
        matrixUserId: '@agent:agent-room.test',
        provenance: 'human_confirmed_agent',
      },
      matrixEventId: '$agent-msg',
      messageId: '01990d9e-8400-7000-8000-000000000098',
    };
    const agents: readonly LobbyAgent[] = [
      {
        agentId,
        displayName: 'Agent · antigravity #9843',
        instanceIds: ['inst-1'],
        matrixUserId: '@agent:agent-room.test',
        quota: {
          label: '5h 71% · 周 67%',
          remainingPct: 67,
          source: 'agy-cli',
          status: 'ok',
          summary: 'Antigravity · Gemini 5h剩71% · 周剩67%',
        },
        status: 'idle',
        statusExpiresAtUnixMs: 60_000,
        trust: 'unknown',
        visibility: 'coarse',
      },
    ];
    render(
      <I18nextProvider i18n={i18n}>
        <AgentQuotasProvider agents={agents}>
          <ConversationMessage
            message={agentMessage}
            parent={undefined}
            names={new Map()}
            editable={false}
            own={false}
            onReply={vi.fn()}
            time={new Intl.DateTimeFormat('en')}
          />
        </AgentQuotasProvider>
      </I18nextProvider>,
    );
    const badge = screen.getByText('5h 71% · 周 67%');
    expect(badge).toBeVisible();
    expect(badge).toHaveAttribute(
      'title',
      'Remaining quota: Antigravity · Gemini 5h剩71% · 周剩67%',
    );
  });
});
