import { useTranslation } from 'react-i18next';

import type { AgentQuota } from '@/features/lobby/domain/lobby';

import './agent-quota-badge.css';

function quotaTone(quota: AgentQuota): 'ok' | 'low' | 'stale' {
  if (quota.status !== 'ok') return 'stale';
  if (quota.remainingPct !== undefined && quota.remainingPct <= 20) return 'low';
  return 'ok';
}

export function AgentQuotaBadge({ quota }: { readonly quota: AgentQuota | undefined }) {
  const { t } = useTranslation();
  if (quota === undefined) return null;
  return (
    <span
      className="agent-quota-badge"
      data-quota-tone={quotaTone(quota)}
      title={t('agentDetails.quotaHint', { summary: quota.summary })}
    >
      {quota.label}
    </span>
  );
}
