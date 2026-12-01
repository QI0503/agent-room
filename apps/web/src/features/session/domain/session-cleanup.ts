import type { SessionDependencies, SessionFailure } from './session';
import { err, ok, type Result } from '@/shared/result';

/** 退出前的收尾最多等这么久；它自己该更早结束，这里只是兜底。 */
export const SIGN_OUT_PREPARATION_LIMIT_MS = 2_000;

/** 各凭据边界独立清理；一个适配器异常不能阻断另一个边界的注销。 */
export async function cleanupSession(
  dependencies: SessionDependencies,
): Promise<Result<void, SessionFailure>> {
  // 要带着登录做的收尾（删推送登记）放在退出以前；只尽力做，出错、超时都接着退出。
  await prepareSignOut(dependencies.beforeSignOut);
  const boundaries = ['matrix', 'control-plane'] as const;
  const results = await Promise.allSettled([
    Promise.resolve().then(() => dependencies.matrix.logout()),
    Promise.resolve().then(() => dependencies.controlPlane.logout()),
  ]);
  for (const [index, result] of results.entries()) {
    if (result.status === 'rejected') {
      return err({
        boundary: boundaries[index] ?? 'browser',
        code: 'session.cleanup_failed',
        offline: false,
        retryable: true,
      });
    }
    if (!result.value.ok) return result.value;
  }
  return ok(undefined);
}

async function prepareSignOut(prepare: (() => Promise<void>) | undefined): Promise<void> {
  if (prepare === undefined) return;
  let timeout: ReturnType<typeof globalThis.setTimeout> | undefined;
  try {
    await Promise.race([
      Promise.resolve().then(prepare),
      new Promise<void>((resolve) => {
        timeout = globalThis.setTimeout(resolve, SIGN_OUT_PREPARATION_LIMIT_MS);
      }),
    ]);
  } catch {
    // 尽力而为：收尾失败不挡退出。
  } finally {
    globalThis.clearTimeout(timeout);
  }
}
