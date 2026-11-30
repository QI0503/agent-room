import { z } from 'zod';
import type { AutomationGrant } from '@/features/automation/domain/automation-grant';

const failure = z
  .object({
    code: z.string(),
    category: z.string(),
    retryable: z.boolean(),
    details: z.record(z.string(), z.string()),
  })
  .strict();
const delivery = z
  .object({
    eventId: z.string(),
    messageId: z.uuid(),
    submissionId: z.uuid(),
    stage: z.enum([
      'received',
      'running',
      'verifying',
      'replied',
      'needs_review',
      'skipped',
      'no_reply',
    ]),
    replyEventId: z.string().nullable(),
    failure: failure.nullable(),
  })
  .strict();
const start = z.discriminatedUnion('mode', [
  z.object({ mode: z.literal('now') }).strict(),
  z.object({ mode: z.literal('beginning') }).strict(),
  z.object({ mode: z.literal('after'), eventId: z.string() }).strict(),
]);
const checkpoint = z.discriminatedUnion('state', [
  z.object({ state: z.literal('ready'), afterEventId: z.string().nullable() }).strict(),
  z
    .object({
      state: z.literal('pending'),
      afterEventId: z.string().nullable(),
      eventId: z.string(),
    })
    .strict(),
]);
export const receiverViewSchema = z
  .object({
    running: z.boolean(),
    failure: failure.nullable(),
    progress: z
      .discriminatedUnion('type', [
        z
          .object({
            type: z.literal('ready'),
            agentId: z.uuid(),
            hostTaskId: z.uuid(),
            roomId: z.string(),
          })
          .strict(),
        z.object({ type: z.literal('delivery'), record: delivery }).strict(),
        z
          .object({
            type: z.literal('reconnecting'),
            error: failure,
            retryInSeconds: z.number().nonnegative(),
          })
          .strict(),
        z.object({ type: z.literal('stopped') }).strict(),
      ])
      .nullable(),
    state: z
      .object({
        binding: z
          .object({
            session: z
              .object({
                sessionKey: z.uuid(),
                displayName: z.string(),
                room: z
                  .object({ catalogId: z.uuidv7(), roomId: z.string().min(1).max(512) })
                  .strict()
                  .nullable()
                  .optional(),
              })
              .strict(),
            policy: z
              .object({
                roomId: z.string(),
                allowedPrincipalId: z.uuid(),
                digestMinutes: z.number().int().min(1).max(1440).optional(),
              })
              .strict(),
            automationGrantId: z.uuid(),
            host: z
              .object({
                hostType: z.enum(['codex', 'claude_code', 'cursor', 'antigravity']).optional(),
                taskId: z.uuid(),
                executable: z.string(),
                mcpExecutable: z.string(),
                workspace: z.string(),
              })
              .strict(),
            start,
          })
          .strict(),
        bridgeService: z.string(),
        execution: z
          .object({
            runId: z.uuidv7(),
            revision: z.number().int().nonnegative(),
            releasing: z.boolean(),
          })
          .strict()
          .nullable()
          .optional(),
        agentId: z.uuid().nullable(),
        roomCatalogId: z.uuid().nullable(),
        instanceId: z.uuid().nullable(),
        checkpoint,
        enabled: z.boolean(),
        lastDelivery: delivery.nullable(),
      })
      .strict(),
  })
  .strict();
export type ReceiverView = z.infer<typeof receiverViewSchema>;
export type ConfigureReceiver = {
  readonly sessionId: string;
  readonly principalId: string;
  readonly automationGrantId: string;
  readonly executable: string | null;
};
export type ReceiverAction =
  | { readonly action: 'start' | 'verify' | 'pause' | 'remove' }
  | { readonly action: 'resolve'; readonly event: string; readonly resolution: 'retry' | 'skip' }
  | {
      readonly action: 'update';
      readonly automationGrantId: string;
      readonly executable: string | null;
      readonly workspace: string | null;
      /** 没叫醒它的消息多久让它看一眼；null 是从不。 */
      readonly digestMinutes: number | null;
    };

/** 定时看一眼的几档：从不、每小时、每天。 */
export const RECEPTION_DIGEST_CHOICES = [0, 60, 1440] as const;

export function receptionGrants(
  grants: readonly AutomationGrant[],
  agentId: string | null,
  catalogId: string | null,
  instanceId: string | null,
  now: number,
): readonly AutomationGrant[] {
  return grants.filter(
    (grant) =>
      grant.agentId === agentId &&
      grant.roomCatalogId === catalogId &&
      (grant.agentInstanceId === null || grant.agentInstanceId === instanceId) &&
      grant.status === 'active' &&
      grant.startsAtUnixMs <= now &&
      grant.expiresAtUnixMs > now &&
      grant.messageKinds.includes('reply') &&
      (grant.maxTotalMessages === null || grant.totalMessages < grant.maxTotalMessages),
  );
}

export type ReceptionFailureAdvice =
  'host' | 'files' | 'authorization' | 'session' | 'review' | 'unresponsive' | 'unknown';

const receptionFailureGroups: readonly (readonly [ReceptionFailureAdvice, readonly string[]])[] = [
  [
    'host',
    ['host_', 'executable_invalid', 'workspace_invalid', 'response_invalid', 'config_read_failed'],
  ],
  [
    'files',
    [
      'storage_',
      'state_',
      'checkpoint_write_failed',
      'attachment_directory_',
      'vault_config_invalid',
    ],
  ],
  ['authorization', ['automation_grant_invalid', 'authorization_mismatch', 'principal_invalid']],
  ['session', ['task_', 'session_', 'sessions_unavailable']],
  [
    'review',
    [
      'pending_review_required',
      'legacy_pending_review_required',
      'reply_unconfirmed',
      'release_unconfirmed',
      'no_pending_delivery',
      'delivery_missing',
      'receipt_cursor_stalled',
    ],
  ],
  ['unresponsive', ['stop_timeout', 'shutting_down', 'worker_', 'remove_failed']],
];

/** What a person can do about a `receiver.*` code; the raw code stays visible for support. */
export function receptionFailureAdvice(code: string): ReceptionFailureAdvice {
  const detail = code.startsWith('receiver.') ? code.slice('receiver.'.length) : code;
  for (const [advice, prefixes] of receptionFailureGroups) {
    if (prefixes.some((prefix) => detail.startsWith(prefix))) return advice;
  }
  return 'unknown';
}
