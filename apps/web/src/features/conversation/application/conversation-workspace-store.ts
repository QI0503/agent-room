import { createActor, type SnapshotFrom } from 'xstate';
import { createMessagePublicationMachine } from '@/features/messages/application/message-publication-machine';
import type { MessagePublisher } from '@/features/messages/domain/publication';
import type { RoomMessageSignal } from '@/features/messages/domain/message';
import { mentionsFull, replyRelation, validConversation } from '../domain/conversation';
import { conversationDraft } from '../domain/conversation-draft';
import type { ConversationReply, ConversationStorage } from '../domain/conversation-storage';
import type { PublicationObserver } from '../domain/published-conversation';
import { registerUpdateGuard } from '@/features/updates/application/update-readiness';
import {
  attachmentIssue,
  type AttachmentFailure,
  type AttachmentReference,
  type AttachmentState,
  type ConversationAttachment,
  type ConversationAttachmentStorage,
} from '../domain/conversation-attachment';

type Publication = SnapshotFrom<ReturnType<typeof createMessagePublicationMachine>>;
type SubmissionIds = { next(): string };
type ComposerSnapshot = {
  readonly attachment: AttachmentState;
  readonly attachmentFailure: AttachmentFailure | null;
  readonly publication: Publication;
  readonly text: string;
  readonly mentions: readonly string[];
  /** @所有人：只在私人房间的 @ 菜单里给。 */
  readonly mentionsEveryone: boolean;
  readonly reply: ConversationReply | null;
  readonly draftPersistence: 'saved' | 'unavailable' | 'disabled';
};

/** 一个工作区拥有各房间的草稿和发送事务，面板切换只订阅或取消订阅。 */
export class ConversationWorkspaceStore {
  readonly #rooms = new Map<string, ConversationSessionStore>();
  readonly #publisher: MessagePublisher;
  readonly #ids: SubmissionIds;
  #owners = 0;
  #detachGuard: (() => void) | null = null;

  constructor(
    publisher: MessagePublisher,
    ids: SubmissionIds,
    private readonly storage?: ConversationStorage,
    private readonly attachments?: ConversationAttachmentStorage,
    /** 发出去一条以后告诉谁（推送的“找你”提示）；测试和夹具里可以没有。 */
    private readonly observer?: PublicationObserver,
  ) {
    this.#publisher = publisher;
    this.#ids = ids;
  }

  room(roomId: string): ConversationSessionStore {
    let session = this.#rooms.get(roomId);
    if (session === undefined) {
      session = new ConversationSessionStore(
        this.#publisher,
        roomId,
        this.#ids,
        this.storage,
        this.attachments,
        this.observer,
      );
      this.#rooms.set(roomId, session);
    }
    return session;
  }

  readonly retain = (): (() => void) => {
    this.#detachGuard ??= registerUpdateGuard(() =>
      [...this.#rooms.values()].every((session) => session.safeToReload),
    );
    this.#owners += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.#owners -= 1;
      // React StrictMode 会在同一轮重连订阅，不能因此中止尚未确认的发送。
      queueMicrotask(() => {
        if (this.#owners !== 0) return;
        for (const session of this.#rooms.values()) session.dispose();
        this.#rooms.clear();
        this.#detachGuard?.();
        this.#detachGuard = null;
      });
    };
  };
}

class ConversationSessionStore {
  readonly #actor;
  readonly #roomId: string;
  readonly #ids: SubmissionIds;
  readonly #listeners = new Set<() => void>();
  #detach: (() => void) | null = null;
  #snapshot: ComposerSnapshot;
  #restoring: string | null = null;
  #persistAllowed = true;
  #attachmentGeneration = 0;
  /** 最近交给观察者的事件 ID：落在 Matrix 上就交，之后补完绑定也不再交一次。 */
  #announced: string | null = null;

  constructor(
    publisher: MessagePublisher,
    roomId: string,
    ids: SubmissionIds,
    private readonly storage?: ConversationStorage,
    private readonly attachments?: ConversationAttachmentStorage,
    private readonly observer?: PublicationObserver,
  ) {
    this.#actor = createActor(createMessagePublicationMachine(publisher));
    this.#roomId = roomId;
    this.#ids = ids;
    const saved = storage?.read(roomId);
    this.#persistAllowed = saved?.ok !== false;
    const draft = saved?.ok ? saved.value : null;
    this.#restoring = draft?.pendingSubmissionId ?? null;
    this.#snapshot = Object.freeze({
      attachment:
        draft?.attachment === undefined
          ? { kind: 'none' as const }
          : { kind: 'loading' as const, reference: draft.attachment },
      attachmentFailure: null,
      publication: this.#actor.getSnapshot(),
      text: draft?.text ?? '',
      mentions: draft?.mentions ?? [],
      mentionsEveryone: draft?.mentionsEveryone === true,
      reply: draft?.reply ?? null,
      draftPersistence: saved === undefined ? 'disabled' : saved.ok ? 'saved' : 'unavailable',
    });
  }

  readonly getSnapshot = (): ComposerSnapshot => this.#snapshot;
  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    if (this.#detach === null) {
      const subscription = this.#actor.subscribe((publication) => {
        const previousAttachment = this.#snapshot.attachment;
        // 回复的是谁只在输入框里记着，发完就清掉：先记下来，界面更新完再交出去。
        const previousReply = this.#snapshot.reply;
        const justPublished =
          publication.matches('published') && !this.#snapshot.publication.matches('published');
        this.#update({
          ...this.#snapshot,
          ...(justPublished
            ? {
                text: '',
                mentions: [],
                mentionsEveryone: false,
                reply: null,
                attachment: { kind: 'none' as const },
                attachmentFailure: null,
              }
            : {}),
          publication,
        });
        this.#restoreSubmission();
        if (
          justPublished &&
          previousAttachment.kind !== 'none' &&
          this.#snapshot.draftPersistence === 'saved'
        )
          void this.#discardAttachment(previousAttachment.reference);
        this.#announce(publication, previousReply);
      });
      this.#detach = () => {
        subscription.unsubscribe();
      };
      this.#actor.start();
      this.#actor.send({ type: 'OPEN', roomId: this.#roomId });
      if (this.#snapshot.attachment.kind === 'loading') void this.#restoreAttachment();
    }
    return () => {
      this.#listeners.delete(listener);
    };
  };

  /**
   * 消息落在 Matrix 上（发完了，或者只差绑定正文）就交给观察者一次。回复的是谁从输入框里记着的那一句拿，
   * 而且得是这次请求回复的那一句。
   */
  #announce(publication: Publication, reply: ConversationReply | null): void {
    const observer = this.observer;
    const outcome = publication.context.outcome;
    const request = publication.context.request;
    if (
      observer === undefined ||
      !(publication.matches('published') || publication.matches('acceptedBindingPending')) ||
      outcome === null ||
      outcome.kind === 'pending_reconciliation' ||
      outcome.matrixEventId === this.#announced ||
      request?.conversation === undefined
    )
      return;
    this.#announced = outcome.matrixEventId;
    const replyTo =
      reply !== null && request.relation?.targetMessageId === reply.messageId
        ? reply.actor.matrixUserId
        : null;
    const { attachmentName, text } = request.conversation;
    try {
      observer(
        Object.freeze({
          roomId: request.roomId,
          eventId: outcome.matrixEventId,
          sender: publication.context.identity?.matrixUserId ?? null,
          text: text.trim() === '' && attachmentName !== undefined ? attachmentName : text,
          mentions: request.conversation.mentions,
          mentionsEveryone: request.mentionsEveryone === true,
          replyTo,
        }),
      );
    } catch {
      // 观察者出错不影响发消息。
    }
  }

  #restoreSubmission(): void {
    if (
      this.#restoring !== null &&
      this.#snapshot.publication.matches('ready') &&
      (this.#snapshot.attachment.kind === 'none' || this.#snapshot.attachment.kind === 'ready')
    ) {
      const submissionId = this.#restoring;
      this.#restoring = null;
      const { text, mentions, mentionsEveryone, reply } = this.#snapshot;
      this.#actor.send({
        type: 'RESTORE',
        request: {
          ...conversationDraft(
            text,
            mentions,
            reply === null ? undefined : replyRelation(reply),
            this.#snapshot.attachment.kind === 'ready' ? this.#snapshot.attachment.file : undefined,
            mentionsEveryone,
          ),
          roomId: this.#roomId,
          submissionId,
        },
      });
    }
  }

  get editable(): boolean {
    return (
      this.#snapshot.publication.matches('ready') || this.#snapshot.publication.matches('published')
    );
  }

  get safeToReload(): boolean {
    if (this.#snapshot.attachment.kind === 'ready')
      return this.attachments !== undefined && this.#snapshot.draftPersistence === 'saved';
    return (
      this.#snapshot.attachment.kind !== 'loading' &&
      (this.#snapshot.draftPersistence === 'saved' ||
        (this.#snapshot.text === '' &&
          this.#snapshot.mentions.length === 0 &&
          !this.#snapshot.mentionsEveryone &&
          this.#snapshot.reply === null &&
          this.#snapshot.publication.context.request === null))
    );
  }

  get valid(): boolean {
    const { text, mentions, attachment } = this.#snapshot;
    return (
      (attachment.kind === 'none' || attachment.kind === 'ready') &&
      validConversation({
        text: text.trim().length === 0 && attachment.kind === 'ready' ? attachment.file.name : text,
        mentions,
      })
    );
  }

  readonly attach = async (file: ConversationAttachment): Promise<void> => {
    if (!this.#prepareEdit()) return;
    const issue = attachmentIssue(file);
    if (issue !== null) {
      this.#update({ ...this.#snapshot, attachmentFailure: issue });
      return;
    }
    const generation = ++this.#attachmentGeneration;
    const reference = { key: this.#ids.next(), name: file.name };
    const previous = this.#snapshot.attachment;
    this.#update({
      ...this.#snapshot,
      attachment: { kind: 'loading', reference },
      attachmentFailure: null,
    });
    const saved = await this.attachments?.write(reference.key, file);
    if (generation !== this.#attachmentGeneration) {
      // Removal can finish before the pending write. Delete again after the write,
      // but keep a draft still referenced when the workspace is merely unmounted.
      const current = this.#snapshot.attachment;
      if (
        saved?.ok &&
        this.#snapshot.draftPersistence === 'saved' &&
        (current.kind === 'none' || current.reference.key !== reference.key)
      )
        await this.#discardAttachment(reference);
      return;
    }
    if (saved?.ok === false) {
      this.#update({ ...this.#snapshot, attachment: previous, attachmentFailure: saved.error });
      return;
    }
    this.#update({ ...this.#snapshot, attachment: { kind: 'ready', reference, file } });
    if (previous.kind !== 'none' && this.#snapshot.draftPersistence === 'saved')
      void this.#discardAttachment(previous.reference);
    // A recovered interrupted submission must be reconciled with its original identity.
    this.#restoreSubmission();
  };
  readonly removeAttachment = (): void => {
    if (!this.#prepareEdit() || this.#restoring !== null) return;
    this.#attachmentGeneration += 1;
    const previous = this.#snapshot.attachment;
    this.#update({ ...this.#snapshot, attachment: { kind: 'none' }, attachmentFailure: null });
    if (previous.kind !== 'none' && this.#snapshot.draftPersistence === 'saved')
      void this.#discardAttachment(previous.reference);
  };
  async #discardAttachment(reference: AttachmentReference): Promise<void> {
    const removed = await this.attachments?.remove(reference.key);
    if (removed?.ok === false)
      this.#update({ ...this.#snapshot, attachmentFailure: removed.error });
  }
  async #restoreAttachment(): Promise<void> {
    const state = this.#snapshot.attachment;
    if (state.kind !== 'loading') return;
    const generation = ++this.#attachmentGeneration;
    const loaded = await this.attachments?.read(state.reference.key);
    if (generation !== this.#attachmentGeneration) return;
    const attachment: AttachmentState =
      loaded?.ok && loaded.value !== null
        ? { kind: 'ready', reference: state.reference, file: loaded.value }
        : { kind: 'missing', reference: state.reference };
    this.#update({ ...this.#snapshot, attachment });
    this.#restoreSubmission();
  }

  readonly changeText = (text: string): void => {
    if (this.#prepareEdit()) this.#update({ ...this.#snapshot, text });
  };
  readonly mention = (id: string): void => {
    if (
      this.#snapshot.mentions.includes(id) ||
      mentionsFull(this.#snapshot.mentions) ||
      !this.#prepareEdit()
    )
      return;
    this.#update({ ...this.#snapshot, mentions: [...this.#snapshot.mentions, id] });
  };
  readonly mentionEveryone = (): void => {
    if (this.#snapshot.mentionsEveryone || !this.#prepareEdit()) return;
    this.#update({ ...this.#snapshot, mentionsEveryone: true });
  };
  readonly removeMentionEveryone = (): void => {
    if (this.#prepareEdit()) this.#update({ ...this.#snapshot, mentionsEveryone: false });
  };
  readonly respond = (reply: RoomMessageSignal): void => {
    if (reply.roomId !== this.#roomId || reply.lifecycle !== 'active' || !this.#prepareEdit())
      return;
    this.#update({
      ...this.#snapshot,
      reply: {
        messageId: reply.messageId,
        actor: {
          displayName: reply.actor.displayName,
          matrixUserId: reply.actor.matrixUserId,
        },
      },
      mentions: [reply.actor.matrixUserId],
      mentionsEveryone: false,
    });
  };
  readonly removeMention = (id: string): void => {
    if (this.#prepareEdit())
      this.#update({
        ...this.#snapshot,
        mentions: this.#snapshot.mentions.filter((value) => value !== id),
      });
  };
  readonly cancelReply = (): void => {
    if (this.#prepareEdit()) this.#update({ ...this.#snapshot, reply: null });
  };
  readonly submit = (): void => {
    if (!this.valid || !this.#prepareEdit()) return;
    const { text, mentions, mentionsEveryone, reply } = this.#snapshot;
    this.#actor.send({
      type: 'SUBMIT',
      request: {
        ...conversationDraft(
          text,
          mentions,
          reply === null ? undefined : replyRelation(reply),
          this.#snapshot.attachment.kind === 'ready' ? this.#snapshot.attachment.file : undefined,
          mentionsEveryone,
        ),
        roomId: this.#roomId,
        submissionId: this.#ids.next(),
      },
    });
  };
  readonly retry = (): void => {
    this.#actor.send({ type: 'RETRY' });
  };
  readonly reconcile = (): void => {
    this.#actor.send({ type: 'RECONCILE' });
  };
  readonly retryIdentity = (): void => {
    this.#actor.send({ type: 'RETRY_IDENTITY' });
  };
  readonly edit = (): void => {
    this.#actor.send({ type: 'CLOSE' });
    this.#actor.send({ type: 'OPEN', roomId: this.#roomId });
  };

  dispose(): void {
    this.#attachmentGeneration += 1;
    this.#detach?.();
    this.#actor.stop();
    this.#listeners.clear();
  }

  #prepareEdit(): boolean {
    if (!this.editable) return false;
    this.#persistAllowed = true;
    if (this.#snapshot.publication.matches('published')) this.#actor.send({ type: 'RESET' });
    return true;
  }

  #update(snapshot: ComposerSnapshot): void {
    const publication = snapshot.publication;
    const pendingSubmissionId =
      this.#restoring ??
      (publication.matches('published')
        ? null
        : (publication.context.request?.submissionId ?? null));
    const saved = this.#persistAllowed
      ? this.storage?.write(this.#roomId, {
          version: 1,
          text: snapshot.text,
          mentions: [...snapshot.mentions],
          ...(snapshot.mentionsEveryone ? { mentionsEveryone: true as const } : {}),
          reply: snapshot.reply,
          pendingSubmissionId,
          ...(snapshot.attachment.kind === 'none'
            ? {}
            : { attachment: snapshot.attachment.reference }),
        })
      : undefined;
    this.#snapshot = Object.freeze({
      ...snapshot,
      mentions: Object.freeze(snapshot.mentions),
      draftPersistence: !this.#persistAllowed
        ? 'unavailable'
        : saved === undefined
          ? 'disabled'
          : saved.ok
            ? 'saved'
            : 'unavailable',
    });
    for (const listener of this.#listeners) listener();
  }
}
