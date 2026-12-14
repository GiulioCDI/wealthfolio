import { useMemo } from "react";
import { useAccounts } from "@/hooks/use-accounts";
import { useNetWorth } from "@/hooks/use-alternative-assets";
import { isLiabilityAccountType } from "@/lib/constants";
import {
  BORROWING_KEY_PREFIX,
  CREDIT_CARD_KEY_PREFIX,
  liabilityDetailPath,
} from "@/pages/net-worth/components/utils";

export type LiabilityKind = "creditCard" | "loan" | "borrowing";

export interface LiabilityItem {
  /**
   * Net worth breakdown key: `CREDIT_CARD:<accountId>` for cards, the asset id for loans,
   * `BORROWING:<accountId>` for an account whose cash is below zero (margin, credit line).
   */
  key: string;
  name: string;
  kind: LiabilityKind;
  /** Amount owed in the base currency, as a positive magnitude. Zero when paid off. */
  owed: number;
  /** Page that lists the liability's transactions or valuations. */
  path: string;
}

/**
 * Every liability with what is owed on it: active credit-card accounts (paid-off cards
 * included, so their transactions stay one click away), liability assets such as loans, and
 * money borrowed in other accounts: an investment or cash account whose cash is below zero,
 * such as a margin account or a portfolio line of credit. All amounts come from the net
 * worth balance sheet, so they match the Net Worth page.
 *
 * With `asOf` (YYYY-MM-DD, a past day) the amounts are those owed at the end of that day,
 * and only what was owed then is listed: a card paid off or not yet opened on that day is
 * left out.
 */
export function useLiabilities(options: { asOf?: string } = {}) {
  const { asOf } = options;
  const { accounts, isLoading: isLoadingAccounts } = useAccounts({ filterActive: true });
  const { data: netWorth, isLoading: isLoadingNetWorth } = useNetWorth(
    asOf ? { date: asOf } : undefined,
  );

  const items = useMemo((): LiabilityItem[] => {
    const breakdown = netWorth?.liabilities?.breakdown ?? [];
    const owedByKey = new Map(
      breakdown
        .filter((item) => item.assetId)
        .map((item) => [item.assetId!, Number(item.value)] as const),
    );

    const cards: LiabilityItem[] = accounts
      .filter((account) => isLiabilityAccountType(account.accountType))
      .map((account) => {
        const key = `${CREDIT_CARD_KEY_PREFIX}${account.id}`;
        return {
          key,
          name: account.name,
          kind: "creditCard",
          owed: owedByKey.get(key) ?? 0,
          path: liabilityDetailPath(key),
        };
      });

    const others: LiabilityItem[] = breakdown
      .filter((item) => item.assetId && !item.assetId.startsWith(CREDIT_CARD_KEY_PREFIX))
      .map((item) => ({
        key: item.assetId!,
        name: item.name,
        kind: item.assetId!.startsWith(BORROWING_KEY_PREFIX) ? "borrowing" : "loan",
        owed: Number(item.value),
        path: liabilityDetailPath(item.assetId!),
      }));

    return [...cards, ...others]
      .filter((item) => !asOf || item.owed > 0)
      .sort((a, b) => b.owed - a.owed || a.name.localeCompare(b.name));
  }, [accounts, netWorth, asOf]);

  const totalOwed = useMemo(() => items.reduce((sum, item) => sum + item.owed, 0), [items]);

  return {
    items,
    totalOwed,
    currency: netWorth?.currency,
    isLoading: isLoadingAccounts || isLoadingNetWorth,
  };
}
