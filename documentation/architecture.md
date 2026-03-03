# Architecture

## Overview

The exchange is built as a Cargo workspace with 6 crates, each responsible for a single concern. Data flows through the system in a strict pipeline: **validate → risk check → reserve → match → settle → respond**.

## Crate Dependency Graph

```
gateway
├── matching
│   ├── orderbook
│   │   └── types
│   └── types
├── risk
│   └── types
├── settlement
│   ├── risk
│   │   └── types
│   └── types
└── types
```

## Crates

### `exchange-types`
Zero-dependency shared types. Every other crate depends on this. Defines `Order`, `Trade`, `Side`, `Asset`, `TradingPair`, `ExchangeError`, etc. Uses `rust_decimal::Decimal` for all financial values (no floats).

### `exchange-orderbook`
Limit order book data structure. Maintains bids (descending `BTreeMap`) and asks (ascending `BTreeMap`) with `VecDeque` at each price level for FIFO ordering. A `HashMap<OrderId, (Side, Decimal)>` index enables O(1) cancel lookups.

### `exchange-matching`
The matching engine implements price-time priority. Incoming orders match against the opposite side of the book. Trades execute at the **resting** order's price (price improvement for aggressor). Market orders that can't fully fill are rejected (not rested). The `MatchingEngine` holds one `OrderBook` per `TradingPair`.

### `exchange-risk`
Pre-trade validation and balance management. Implements the reserve/release pattern: funds are locked when an order is accepted, released on cancel, and debited on fill. Validates order size limits. Provides self-trade prevention checks.

### `exchange-settlement`
Post-trade asset transfer. For a BTC/USDT trade: buyer's reserved USDT is debited and they receive BTC; seller's reserved BTC is debited and they receive USDT. Tracks settled trade IDs to prevent double-settlement.

### `exchange-gateway`
gRPC server (tonic + prost) exposing all exchange operations. Single-threaded behind `tokio::sync::Mutex`. Supports both request-response and streaming RPCs.

## Concurrency Model

Currently single-threaded: all state is behind a `tokio::sync::Mutex`. This is simple and correct. Future optimizations could include per-pair locking or a dedicated matching thread with message passing.

## Data Flow for Order Submission

1. gRPC request arrives at gateway
2. Parse and validate request fields
3. Risk manager validates order size and reserves funds
4. Matching engine attempts to match against resting orders
5. Settlement processes each trade (transfer assets)
6. Trades broadcast to streaming subscribers
7. Response returned with order status and trade details
