# Settlement

Settlement is the process of transferring assets between buyer and seller after a trade.

## How It Works

For a BTC/USDT trade at price $50,000 for 1 BTC:

| Party  | Debits (from reserved) | Credits (to available) |
|--------|----------------------|----------------------|
| Buyer  | 50,000 USDT          | 1 BTC                |
| Seller | 1 BTC                | 50,000 USDT          |

The debit comes from the reserved balance (locked at order time), and the credit goes to the available balance.

## Idempotency

Each trade has a unique ID. The settlement module tracks which trades have been settled. Attempting to settle the same trade twice returns a `DuplicateSettlement` error. This prevents double-crediting due to retries or bugs.

## Partial Fills

When an order partially fills, settlement handles only the filled portion. The remaining reserved balance stays locked for future fills. For example, if a 1 BTC buy order fills 0.3 BTC at $50,000:
- 15,000 USDT is debited from reserved
- 0.3 BTC is credited
- 35,000 USDT remains reserved for future fills
