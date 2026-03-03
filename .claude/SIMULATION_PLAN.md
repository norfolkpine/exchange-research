# Simulation & Market Manipulation Research Plan

## Goal
Build a simulation framework on top of the exchange core to explore orderbook manipulation strategies: liquidation cascades, stop hunts, spoofing, thin book exploits.

## Data Source
- BitMEX historical trading data
- Stored in Databricks and S3 buckets
- Instruments: XBTUSD, ETHUSD perpetual futures

## What Needs to Be Built

### 1. Margin / Leverage System (`crates/margin/`)
The exchange currently only supports spot trading. To simulate liquidations we need:
- **Margin accounts**: track borrowed funds, collateral, unrealized PnL
- **Position tracking**: long/short positions per account per instrument
- **Mark price / index price**: external price feed (from BitMEX data) used to trigger liquidations
- **Maintenance margin**: threshold below which positions are force-liquidated
- **Liquidation engine**: generates forced market orders when margin breached
- **Funding rate**: periodic payments between longs and shorts (BitMEX-style)

### 2. Simulation Crate (`crates/simulation/`)
- **Data loaders**: read BitMEX trade/orderbook data from CSV/Parquet (pulled from S3)
- **Simulation engine**: drives the matching engine with historical + synthetic orders
- **Participant types**:
  - `TradingAlgo` trait — the strategy being tested
  - `PassiveLP` — places resting limit orders around mid price
  - `LeveragedTrader` — holds margin positions with liquidation prices
  - `MomentumTrader` — chases price moves (amplifies cascades)
  - `HistoricalReplay` — replays real BitMEX orders as background liquidity
- **Metrics**: PnL, max drawdown, Sharpe, fill rate, slippage, liquidation count

### 3. BitMEX Asset Type
Leverage the generic `Asset` trait to define BitMEX instruments:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BitmexAsset {
    XBT,      // Bitcoin
    USD,      // US Dollar (contract denomination)
    ETH,
}
impl Asset for BitmexAsset {}
```

## Manipulation Scenarios to Model

| Strategy | Mechanism | What to Measure |
|----------|-----------|-----------------|
| **Long squeeze** | Sell aggressively → push price down → trigger long liquidations → forced sells push price further → buy back cheap | Entry cost, cascade depth, profit on round-trip |
| **Short squeeze** | Mirror of above, buy aggressively against shorts | Same |
| **Stop hunt** | Push price just past a cluster of stop-losses → triggers cascade → reverse position | How far past the level, recovery time |
| **Spoofing** | Place large resting orders to fake depth → pull before fill → trade opposite side | Impact on other participants' behavior |
| **Thin book exploit** | Identify low-liquidity periods → small capital moves price disproportionately | Capital required vs price impact |
| **Cascading liquidation** | Identify price levels where many liquidations cluster → push price to first level → chain reaction | Number of cascading levels, total liquidation volume |

## Implementation Order

1. **Margin system** — required for any liquidation modeling
2. **Data loader** — get BitMEX data into the simulation
3. **Historical replay** — reconstruct real orderbook states
4. **Simulation engine + algo trait** — the framework
5. **Scenario implementations** — one at a time

## Backtesting vs Live Paper

Start with backtesting (fast iteration, reproducible):
- Replay historical data through the matching engine
- Algo submits orders alongside historical flow
- Measure outcomes

Graduate to live paper trading once a strategy is validated:
- Connect to BitMEX websocket for real-time data
- Feed as synthetic orders into the exchange
- Algo trades against live conditions
