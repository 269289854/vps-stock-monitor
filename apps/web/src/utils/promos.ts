import type { AggregatedPromo, PromoCode, TargetView } from '../types/api';
import { PromoScopeType } from '../types/enums';

const SCOPE_PRIORITY: Record<PromoScopeType, number> = {
  [PromoScopeType.TARGET]: 0,
  [PromoScopeType.GROUP]: 1,
  [PromoScopeType.VENDOR]: 2,
};

export function isPromoActiveAt(
  expiresAt: string | null | undefined,
  enabled = true,
  nowMs: number = Date.now(),
): boolean {
  if (!enabled) {
    return false;
  }
  if (!expiresAt) {
    return true;
  }
  const expMs = Date.parse(expiresAt);
  if (!Number.isFinite(expMs)) {
    return true;
  }
  return expMs > nowMs;
}

export function promoAppliesToTarget(promo: PromoCode, target: TargetView): boolean {
  if (promo.scopeType === PromoScopeType.TARGET) {
    return promo.targetId === target.id;
  }
  if (promo.scopeType === PromoScopeType.GROUP) {
    return promo.groupId === target.groupId;
  }
  if (promo.scopeType === PromoScopeType.VENDOR) {
    return promo.vendorSlug === target.vendorSlug;
  }
  return false;
}

/**
 * Aggregates active promos for a target across 3 scopes (`target` > `group` > `vendor`),
 * combining `target.activePromos` from the API with optional client-side `allPromos`
 * so newly created/edited promos take effect immediately, excluding disabled/expired items.
 */
export function getActivePromosForTarget(
  target: TargetView,
  allPromos?: readonly PromoCode[],
  nowMs: number = Date.now(),
): AggregatedPromo[] {
  const byCode = new Map<string, AggregatedPromo>();

  const addCandidate = (candidate: AggregatedPromo) => {
    const trimmedCode = candidate.code.trim();
    if (trimmedCode.length === 0) {
      return;
    }
    const normalized: AggregatedPromo = {
      ...candidate,
      code: trimmedCode,
    };
    const existing = byCode.get(trimmedCode);
    if (!existing) {
      byCode.set(trimmedCode, normalized);
      return;
    }
    const existingPrio = SCOPE_PRIORITY[existing.scopeType] ?? 99;
    const nextPrio = SCOPE_PRIORITY[normalized.scopeType] ?? 99;
    if (nextPrio < existingPrio) {
      byCode.set(trimmedCode, normalized);
    }
  };

  if (allPromos && allPromos.length > 0) {
    for (const promo of allPromos) {
      if (!promoAppliesToTarget(promo, target)) {
        continue;
      }
      if (!isPromoActiveAt(promo.expiresAt, promo.enabled, nowMs)) {
        continue;
      }
      addCandidate({
        id: promo.id,
        scopeType: promo.scopeType,
        code: promo.code,
        discountLabel: promo.discountLabel,
        notes: promo.notes,
        expiresAt: promo.expiresAt,
      });
    }
  } else {
    for (const promo of target.activePromos ?? []) {
      if (!isPromoActiveAt(promo.expiresAt, true, nowMs)) {
        continue;
      }
      addCandidate(promo);
    }
  }

  return Array.from(byCode.values()).sort((a, b) => {
    const prioDiff = (SCOPE_PRIORITY[a.scopeType] ?? 99) - (SCOPE_PRIORITY[b.scopeType] ?? 99);
    if (prioDiff !== 0) {
      return prioDiff;
    }
    return a.code.localeCompare(b.code);
  });
}

export function pickBestPromo(
  target: TargetView,
  allPromos?: readonly PromoCode[],
  nowMs: number = Date.now(),
): AggregatedPromo | null {
  const active = getActivePromosForTarget(target, allPromos, nowMs);
  return active[0] ?? null;
}

export function getPromoScopeLabel(scopeType: PromoScopeType): string {
  switch (scopeType) {
    case PromoScopeType.TARGET:
      return '单品专属';
    case PromoScopeType.GROUP:
      return '分组通用';
    case PromoScopeType.VENDOR:
      return '全站通用';
  }
}
