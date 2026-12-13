import { fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";

import { LiabilitiesSummary } from "./liabilities-summary";

vi.mock("@/lib/settings-provider", () => ({
  useSettingsContext: () => ({ settings: { baseCurrency: "CAD" } }),
}));

vi.mock("@wealthfolio/ui", () => ({
  PrivacyAmount: ({ value }: { value: number }) => <span>{value.toFixed(2)}</span>,
}));

const liabilities = vi.hoisted(() => ({
  items: [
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
    { key: "loan-1", name: "Car loan", kind: "loan", owed: 5000, path: "/holdings/loan-1" },
  ],
  totalOwed: 5150,
  currency: "CAD",
  isLoading: false,
}));

vi.mock("@/hooks/use-liabilities", () => ({ useLiabilities: () => liabilities }));

function renderSummary(grouped: boolean) {
  return render(
    <MemoryRouter>
      <LiabilitiesSummary grouped={grouped} />
    </MemoryRouter>,
  );
}

describe("LiabilitiesSummary", () => {
  it("shows one group with the total owed that expands into linked rows", () => {
    renderSummary(true);

    expect(screen.getByText("Liabilities")).toBeInTheDocument();
    expect(screen.getByText("5150.00")).toBeInTheDocument();
    expect(screen.queryAllByTestId("liability-row")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button"));

    const rows = screen.getAllByTestId("liability-row");
    expect(rows.map((row) => row.getAttribute("href"))).toEqual([
      "/accounts/amex",
      "/accounts/neo",
      "/holdings/loan-1",
    ]);
  });

  it("lists each liability as its own card in list view, paid-off cards included", () => {
    renderSummary(false);

    const rows = screen.getAllByTestId("liability-row");
    expect(rows).toHaveLength(3);
    expect(rows[1]).toHaveTextContent("Neo Financial");
    expect(rows[1]).toHaveTextContent("Paid off");
    expect(rows[2]).toHaveTextContent("Loan");
  });
});
