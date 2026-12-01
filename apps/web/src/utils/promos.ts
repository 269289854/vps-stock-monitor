import type { AggregatedPromo, PromoCode, TargetView } from '../types/api';
import { PromoDiscountType, PromoScopeType } from '../types/enums';
import { formatCents } from './format';

const SCOPE_PRIORITY: Record<PromoScopeType, number> = {
  [PromoScopeType.TARGET]: 0,
  [PromoScopeType.GROUP]: 1,
  [PromoScopeType.VENDOR]: 2,
};

export const MIN_PROMO_DISCOUNT_RATE_BPS = 100;
export const MAX_PROMO_DISCOUNT_RATE_BPS = 9900;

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

export function computeDiscountedPriceCents(
  originalCents: number | null | undefined,
  discountType: PromoDiscountType | null | undefined,
  discountValue: number | null | undefined,
): number | null {
  if (
    originalCents === null ||
    originalCents === undefined ||
    !Number.isFinite(originalCents) ||
    originalCents < 0 ||
    !discountType ||
    discountValue === null ||
    discountValue === undefined ||
    !Number.isFinite(discountValue)
  ) {
    return null;
  }

  if (discountType === PromoDiscountType.RATE) {
    if (discountValue < MIN_PROMO_DISCOUNT_RATE_BPS || discountValue > MAX_PROMO_DISCOUNT_RATE_BPS) {
      return null;
    }
    return Math.max(0, Math.round((originalCents * discountValue) / 10_000));
  }

  if (discountType === PromoDiscountType.FIXED_AMOUNT) {
    if (discountValue <= 0) {
      return null;
    }
    return Math.max(0, Math.round(originalCents - discountValue));
  }

  return null;
}

export function formatRateBpsToZhe(bps: number): string {
  const zhe = bps / 1000;
  return Number.isInteger(zhe) ? String(zhe) : String(Number(zhe.toFixed(3)));
}

export function formatPromoDiscountBadge(
  discountType: PromoDiscountType | null | undefined,
  discountValue: number | null | undefined,
  currency = 'USD',
): string | null {
  if (!discountType || discountValue === null || discountValue === undefined || !Number.isFinite(discountValue)) {
    return null;
  }
  if (discountType === PromoDiscountType.RATE) {
    if (discountValue < MIN_PROMO_DISCOUNT_RATE_BPS || discountValue > MAX_PROMO_DISCOUNT_RATE_BPS) {
      return null;
    }
    return `${formatRateBpsToZhe(discountValue)}折`;
  }
  if (discountType === PromoDiscountType.FIXED_AMOUNT) {
    if (discountValue <= 0) {
      return null;
    }
    return `立减 ${formatCents(discountValue, currency)}`;
  }
  return null;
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
      discountType: candidate.discountType ?? null,
      discountValue: candidate.discountValue ?? null,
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
        discountType: promo.discountType ?? null,
        discountValue: promo.discountValue ?? null,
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

export interface ResolvedTargetPricing {
  originalCents: number | null;
  discountedCents: number | null;
  savingsCents: number | null;
  lowestOriginalCents: number | null;
  lowestDiscountedCents: number | null;
  highestOriginalCents: number | null;
  highestDiscountedCents: number | null;
  bestPromo: AggregatedPromo | null;
  bestNumericPromo: AggregatedPromo | null;
  discountBadge: string | null;
}

export function resolveTargetPricing(
  target: TargetView,
  allPromos?: readonly PromoCode[],
  nowMs: number = Date.now(),
): ResolvedTargetPricing {
  const active = getActivePromosForTarget(target, allPromos, nowMs);
  const referenceCents = target.priceAmountCents ?? 10_000;

  let bestNumericPromo: AggregatedPromo | null = null;
  let bestRefDiscounted = Number.POSITIVE_INFINITY;

  for (const promo of active) {
    const candidateCents = computeDiscountedPriceCents(
      referenceCents,
      promo.discountType,
      promo.discountValue,
    );
    if (candidateCents !== null && candidateCents < bestRefDiscounted) {
      bestRefDiscounted = candidateCents;
      bestNumericPromo = promo;
    }
  }

  const bestPromo = bestNumericPromo ?? active[0] ?? null;
  const originalCents = target.priceAmountCents ?? null;
  const discountedCents = bestNumericPromo
    ? computeDiscountedPriceCents(
        originalCents,
        bestNumericPromo.discountType,
        bestNumericPromo.discountValue,
      )
    : null;
  const savingsCents =
    originalCents !== null && discountedCents !== null
      ? Math.max(0, originalCents - discountedCents)
      : null;

  const lowestOriginalCents = target.lowestPriceAmountCents ?? null;
  const lowestDiscountedCents = bestNumericPromo
    ? computeDiscountedPriceCents(
        lowestOriginalCents,
        bestNumericPromo.discountType,
        bestNumericPromo.discountValue,
      )
    : null;

  const highestOriginalCents = target.highestPriceAmountCents ?? null;
  const highestDiscountedCents = bestNumericPromo
    ? computeDiscountedPriceCents(
        highestOriginalCents,
        bestNumericPromo.discountType,
        bestNumericPromo.discountValue,
      )
    : null;

  const discountBadge = bestNumericPromo
    ? formatPromoDiscountBadge(
        bestNumericPromo.discountType,
        bestNumericPromo.discountValue,
        target.priceCurrency,
      )
    : null;

  return {
    originalCents,
    discountedCents,
    savingsCents,
    lowestOriginalCents,
    lowestDiscountedCents,
    highestOriginalCents,
    highestDiscountedCents,
    bestPromo,
    bestNumericPromo,
    discountBadge,
  };
}

export function pickBestPromo(
  target: TargetView,
  allPromos?: readonly PromoCode[],
  nowMs: number = Date.now(),
): AggregatedPromo | null {
  return resolveTargetPricing(target, allPromos, nowMs).bestPromo;
}

export function getPromoScopeLabel(scopeType: PromoScopeType): string {
  switch (scopeType) {
    case PromoScopeType.TARGET:
      return '单品';
    case PromoScopeType.GROUP:
      return '分组';
    case PromoScopeType.VENDOR:
      return '全站';
    default:
      return scopeType;
  }
}
