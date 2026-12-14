import { renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { useLiabilities } from "./use-liabilities";

vi.mock("@/hooks/use-accounts", () => ({
  useAccounts: () => ({
    isLoading: false,
    accounts: [
      { id: "amex", name: "AMEX Credit Card", accountType: "CREDIT_CARD" },
      { id: "neo", name: "Neo Financial", accountType: "CREDIT_CARD" },
      { id: "chq", name: "Chequing", accountType: "CASH" },
      { id: "margin", name: "Margin account", accountType: "SECURITIES" },
    ],
  }),
}));

vi.mock("@/hooks/use-alternative-assets", () => ({
  useNetWorth: () => ({
    isLoading: false,
    data: {
      currency: "CAD",
      liabilities: {
        total: 5450,
        breakdown: [
          {
            category: "liability",
            name: "AMEX Credit Card",
            value: 150,
            assetId: "CREDIT_CARD:amex",
          },
          { category: "liability", name: "Car loan", value: 5000, assetId: "loan-1" },
          {
            category: "liability",
            name: "Margin account",
            value: 300,
            assetId: "BORROWING:margin",
          },
        ],
      },
    },
  }),
}));

describe("useLiabilities", () => {
  it("lists every card, paid off or not, loans, and accounts borrowed against", () => {
    const { result } = renderHook(() => useLiabilities());

    expect(result.current.items).toEqual([
      { key: "loan-1", name: "Car loan", kind: "loan", owed: 5000, path: "/holdings/loan-1" },
      {
        key: "BORROWING:margin",
        name: "Margin account",
        kind: "borrowing",
        owed: 300,
        path: "/accounts/margin",
      },
      {
        key: "CREDIT_CARD:amex",
        name: "AMEX Credit Card",
        kind: "creditCard",
        owed: 150,
        path: "/accounts/amex",
      },
      {
        key: "CREDIT_CARD:neo",
        name: "Neo Financial",
        kind: "creditCard",
        owed: 0,
        path: "/accounts/neo",
      },
    ]);
    expect(result.current.totalOwed).toBeCloseTo(5450);
    expect(result.current.currency).toBe("CAD");
  });
});
