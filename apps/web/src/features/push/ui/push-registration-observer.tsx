import { useEffect } from 'react';

import { useSession } from '@/features/session/ui/session-provider';

import type { PushRegistrationControl } from '../domain/push';

export type PushRegistrationObserverProps = {
  /** 测试和夹具里可以没有；不在 iOS 应用里时它自己什么都不做。 */
  readonly registration?: PushRegistrationControl | undefined;
};

/**
 * 登录的账户一有、一变就交给推送登记（specs/ios-app/push.md“登记”），也听外壳说令牌变了。
 * 退出登录时的删除不在这里：会话退出前直接调 `beforeSignOut`（`session-cleanup.ts`）。
 */
export function PushRegistrationObserver({ registration }: PushRegistrationObserverProps) {
  const { snapshot } = useSession();
  const account = snapshot.context.principal?.principalId ?? null;

  useEffect(() => registration?.watchChanges(), [registration]);

  useEffect(() => {
    registration?.setAccount(account);
  }, [registration, account]);

  return null;
}
