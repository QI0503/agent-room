import { createContext, useContext, useMemo, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import type { AgentQuota, LobbyAgent } from '@/features/lobby/domain/lobby';

import './agent-quota-badge.css';

const AgentQuotasContext = createContext<ReadonlyMap<string, AgentQuota>>(new Map());

export function AgentQuotasProvider({
  agents,
  children,
}: {
  readonly agents: readonly LobbyAgent[];
  readonly children: ReactNode;
}) {
  const quotas = useMemo(() => {
    const map = new Map<string, AgentQuota>();
    for (const agent of agents) {
      if (agent.quota !== undefined) {
        map.set(agent.agentId, agent.quota);
      }
    }
    return map;
  }, [agents]);
  return <AgentQuotasContext.Provider value={quotas}>{children}</AgentQuotasContext.Provider>;
}

export function useAgentQuota(agentId: string | null): AgentQuota | undefined {
  const quotas = useContext(AgentQuotasContext);
  return agentId === null ? undefined : quotas.get(agentId);
}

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
