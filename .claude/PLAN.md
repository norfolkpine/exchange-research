# Exchange Project Plan

## Overview
Crypto exchange with the core engine built in Rust. Supporting services (admin UI, analytics, KYC) to be built separately in appropriate languages later.

## Rust Scope
- Order book data structure
- Matching engine (price-time priority)
- Pre-trade risk checks
- Settlement / balance management
- Shared types
- API gateway (REST + WebSocket)

## Architecture
Single Rust workspace with multiple crates:

```
exchange/
├── crates/
│   ├── types/          # Order, Trade, Side, Asset, OrderId, etc.
│   ├── orderbook/      # Limit order book per trading pair
│   ├── matching/       # Matching engine - consumes orders, emits trades
│   ├── risk/           # Pre-trade validation (balances, limits, self-trade)
│   ├── settlement/     # Post-trade balance updates
│   └── gateway/        # REST + WebSocket API layer
├── src/
│   └── main.rs         # Wires everything together
└── Cargo.toml          # Workspace root
```

## Phase 1 - Core Types & Order Book
- Define core types: Side, OrderType, Order, Trade, Asset, TradingPair
- Implement limit order book (price levels backed by BTreeMap, FIFO queues per level)
- Unit tests for insert, cancel, price level management

## Phase 2 - Matching Engine
- Price-time priority matching for limit and market orders
- Partial fills
- Emit trade events
- Unit tests for full/partial fills, market orders eating through levels

## Phase 3 - Risk & Settlement
- Balance tracking per account
- Pre-trade checks: sufficient balance, order size limits, self-trade prevention
- Post-trade settlement: update balances on fill

## Phase 4 - Gateway
- REST API for order submission, cancellation, account info
- WebSocket feed for market data (trades, book updates)
- Order validation and serialization

## Phase 5 - Persistence & Recovery
- Event sourcing or write-ahead log for crash recovery
- Snapshot + replay

## Decisions Made
- Asset type: crypto
- Matching algorithm: price-time priority (FIFO)
- Rust for core engine only

## Open Questions
- Order types to support initially? (limit only? limit + market?)
- How many trading pairs at launch?
- Persistence strategy? (event sourcing vs DB)
- Auth model for the gateway?
