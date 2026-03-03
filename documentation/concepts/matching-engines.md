# Matching Engines

The matching engine is the core algorithm of an exchange. It takes incoming orders and determines if and how they trade against resting orders in the order book.

## Price-Time Priority (FIFO)

Our engine uses price-time priority, the most common algorithm:

1. **Price priority**: Better-priced orders fill first. A sell order at $100 fills before one at $101.
2. **Time priority**: At the same price, earlier orders fill first (FIFO).

## Matching Rules

### Limit Orders
- **Buy limit at price P**: matches against asks where ask_price <= P
- **Sell limit at price P**: matches against bids where bid_price >= P
- Unmatched remainder rests on the book

### Market Orders
- No price constraint - match against any available resting order
- Unfilled remainder is **rejected** (not rested on the book)
- Market buys require a `max_notional` to cap quote asset exposure

## Trade Price

Trades execute at the **resting order's price**, not the incoming order's price. This gives the aggressor (incoming order) price improvement. For example, if you submit a buy at $51,000 and the best ask is $50,000, you trade at $50,000.

## Match Result

Each match produces:
- One or more `Trade` records (quantity, price, buyer, seller)
- Updated order status (New, PartiallyFilled, Filled, Rejected)
