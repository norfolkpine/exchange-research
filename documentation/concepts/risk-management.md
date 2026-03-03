# Risk Management

Risk management prevents users from trading with funds they don't have and enforces order constraints.

## Reserve/Release Pattern

When an order is submitted:
1. **Reserve**: Lock the required funds from the user's available balance
2. On **cancel**: Release the reserved funds back to available
3. On **fill**: Debit the reserved funds (settlement handles the credit side)

This prevents double-spending: once funds are reserved, they can't be used by another order.

## Which Asset Gets Reserved?

- **Buy order**: reserves the **quote asset** (e.g., USDT for a BTC/USDT buy)
  - Limit: price × quantity
  - Market: `max_notional` (user-specified cap)
- **Sell order**: reserves the **base asset** (e.g., BTC for a BTC/USDT sell)
  - Always: quantity

## Pre-Trade Checks

1. **Sufficient balance**: Does the account have enough available funds?
2. **Order size limits**: Is the quantity within min/max bounds?
3. **Self-trade prevention**: Would this order trade against the same account?

## Market Buy Special Case

Market buy orders have no price, so we can't calculate the exact notional. Users must provide `max_notional` - the maximum amount of quote asset they're willing to spend. This gets reserved upfront. After matching, any excess reservation is released.
