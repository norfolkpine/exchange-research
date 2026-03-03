# Developer Guide

## Prerequisites

- Rust (stable, 1.75+)
- protobuf compiler (`brew install protobuf` on macOS)
- grpcurl for testing (`brew install grpcurl`)

## Building

```bash
cargo build
```

## Testing

Run all tests:
```bash
cargo test --workspace
```

Run tests for a specific crate:
```bash
cargo test -p exchange-types
cargo test -p exchange-orderbook
cargo test -p exchange-matching
cargo test -p exchange-risk
cargo test -p exchange-settlement
```

## Linting

```bash
cargo clippy --workspace
```

## Running the Server

```bash
cargo run
# Server listens on [::1]:50051
```

## Project Structure

```
exchange-research/
├── Cargo.toml                 # Workspace root + binary
├── src/main.rs                # Entry point (wires gateway to tonic server)
├── crates/
│   ├── types/                 # Shared types (Order, Trade, Side, Asset, etc.)
│   ├── orderbook/             # Limit order book data structure
│   ├── matching/              # Matching engine (price-time priority)
│   ├── risk/                  # Pre-trade checks, balance management
│   ├── settlement/            # Post-trade asset transfer
│   └── gateway/               # gRPC server (tonic + prost)
├── proto/
│   └── exchange.proto         # gRPC service definition
└── documentation/
```

## Adding a New Trading Pair

Assets are defined as an enum in `crates/types/src/lib.rs`. To add a new asset:

1. Add the variant to `Asset` enum
2. Update `Asset::fmt` Display impl
3. Update `parse_asset` in `crates/gateway/src/lib.rs`
4. Add tests

## Key Design Decisions

- **`rust_decimal` instead of floats**: Financial math must be exact. `0.1 + 0.2 == 0.3` with Decimal.
- **Reserve/release pattern**: Funds are locked when an order is placed, preventing double-spending.
- **Market orders don't rest**: Unfilled market orders are rejected, not added to the book.
- **Trade price = resting order's price**: Aggressors get price improvement.
- **Idempotent settlement**: Trade IDs are tracked to prevent double-settlement.
