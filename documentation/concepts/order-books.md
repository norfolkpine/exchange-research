# Order Books

An order book is a sorted list of all outstanding buy and sell orders for a trading pair.

## Structure

- **Bids** (buy orders): sorted by price descending. The highest bid is the "best bid" - the most someone is willing to pay.
- **Asks** (sell orders): sorted by price ascending. The lowest ask is the "best ask" - the cheapest someone is willing to sell for.
- **Spread**: the gap between best bid and best ask. A tighter spread means a more liquid market.

## Price Levels

Orders at the same price are grouped into a "price level". Within a level, orders are queued in FIFO (first-in-first-out) order. This ensures time priority: earlier orders at the same price get filled first.

## Implementation

Our order book uses:
- `BTreeMap<Reverse<Decimal>, VecDeque<Order>>` for bids (highest first)
- `BTreeMap<Decimal, VecDeque<Order>>` for asks (lowest first)
- `HashMap<OrderId, (Side, Decimal)>` for O(1) order lookup/cancel

The `BTreeMap` provides O(log n) insertion and sorted iteration. The `VecDeque` at each level gives O(1) front access for FIFO matching.
