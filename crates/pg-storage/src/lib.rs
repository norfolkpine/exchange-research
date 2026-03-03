use std::collections::HashMap;

use exchange_risk::Balance;
use exchange_storage::Storage;
use exchange_types::{
    AccountId, DefaultAsset, ExchangeError, Order, OrderId, OrderStatus, OrderType, Side, Trade,
    TradingPair,
};
use rust_decimal::Decimal;
use sqlx::PgPool;

/// PostgreSQL-backed storage implementation.
pub struct PostgresStorage {
    pool: PgPool,
}

impl PostgresStorage {
    /// Connect to a Postgres database and return a new storage instance.
    pub async fn connect(database_url: &str) -> Result<Self, sqlx::Error> {
        let pool = PgPool::connect(database_url).await?;
        Ok(Self { pool })
    }

    /// Create a storage instance from an existing pool.
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Run database migrations to create the required tables.
    pub async fn run_migrations(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS accounts (
                id BIGINT PRIMARY KEY
            )
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS balances (
                account_id BIGINT NOT NULL REFERENCES accounts(id),
                asset TEXT NOT NULL,
                available NUMERIC NOT NULL DEFAULT 0,
                reserved NUMERIC NOT NULL DEFAULT 0,
                PRIMARY KEY (account_id, asset)
            )
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS orders (
                id BIGINT PRIMARY KEY,
                account_id BIGINT NOT NULL REFERENCES accounts(id),
                pair TEXT NOT NULL,
                side TEXT NOT NULL,
                order_type TEXT NOT NULL,
                price NUMERIC,
                quantity NUMERIC NOT NULL,
                filled_quantity NUMERIC NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                timestamp BIGINT NOT NULL,
                max_notional NUMERIC,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_orders_account_pair ON orders(account_id, pair)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_orders_pair_status ON orders(pair, status)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS trades (
                id BIGINT PRIMARY KEY,
                pair TEXT NOT NULL,
                price NUMERIC NOT NULL,
                quantity NUMERIC NOT NULL,
                buy_order_id BIGINT NOT NULL,
                sell_order_id BIGINT NOT NULL,
                buyer_account_id BIGINT NOT NULL,
                seller_account_id BIGINT NOT NULL,
                timestamp BIGINT NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_trades_pair ON trades(pair)")
            .execute(&self.pool)
            .await?;

        Ok(())
    }
}

fn parse_asset(s: &str) -> Result<DefaultAsset, ExchangeError<DefaultAsset>> {
    match s {
        "BTC" => Ok(DefaultAsset::BTC),
        "ETH" => Ok(DefaultAsset::ETH),
        "USDT" => Ok(DefaultAsset::USDT),
        other => Err(ExchangeError::InternalError(format!(
            "unknown asset in DB: {other}"
        ))),
    }
}

fn parse_pair(s: &str) -> Result<TradingPair<DefaultAsset>, ExchangeError<DefaultAsset>> {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return Err(ExchangeError::InternalError(format!(
            "invalid pair in DB: {s}"
        )));
    }
    Ok(TradingPair::new(parse_asset(parts[0])?, parse_asset(parts[1])?))
}

fn parse_side(s: &str) -> Result<Side, ExchangeError<DefaultAsset>> {
    match s {
        "Buy" => Ok(Side::Buy),
        "Sell" => Ok(Side::Sell),
        other => Err(ExchangeError::InternalError(format!(
            "unknown side in DB: {other}"
        ))),
    }
}

fn parse_order_type(s: &str) -> Result<OrderType, ExchangeError<DefaultAsset>> {
    match s {
        "Limit" => Ok(OrderType::Limit),
        "Market" => Ok(OrderType::Market),
        other => Err(ExchangeError::InternalError(format!(
            "unknown order_type in DB: {other}"
        ))),
    }
}

fn parse_order_status(s: &str) -> Result<OrderStatus, ExchangeError<DefaultAsset>> {
    match s {
        "New" => Ok(OrderStatus::New),
        "PartiallyFilled" => Ok(OrderStatus::PartiallyFilled),
        "Filled" => Ok(OrderStatus::Filled),
        "Cancelled" => Ok(OrderStatus::Cancelled),
        "Rejected" => Ok(OrderStatus::Rejected),
        other => Err(ExchangeError::InternalError(format!(
            "unknown status in DB: {other}"
        ))),
    }
}

fn sqlx_err<A: exchange_types::Asset>(e: sqlx::Error) -> ExchangeError<A> {
    ExchangeError::InternalError(format!("database error: {e}"))
}

fn row_to_order(
    row: &sqlx::postgres::PgRow,
) -> Result<Order<DefaultAsset>, ExchangeError<DefaultAsset>> {
    use sqlx::Row;
    let id: i64 = row.get("id");
    let account_id: i64 = row.get("account_id");
    let pair_str: &str = row.get("pair");
    let side_str: &str = row.get("side");
    let order_type_str: &str = row.get("order_type");
    let price: Option<Decimal> = row.get("price");
    let quantity: Decimal = row.get("quantity");
    let filled_quantity: Decimal = row.get("filled_quantity");
    let status_str: &str = row.get("status");
    let timestamp: i64 = row.get("timestamp");
    let max_notional: Option<Decimal> = row.get("max_notional");

    let pair = parse_pair(pair_str)?;
    let side = parse_side(side_str)?;
    let order_type = parse_order_type(order_type_str)?;
    let status = parse_order_status(status_str)?;

    Ok(Order {
        id: id as u64,
        account_id: account_id as u64,
        pair,
        side,
        order_type,
        price,
        quantity,
        filled_quantity,
        status,
        timestamp: timestamp as u64,
        max_notional,
    })
}

fn row_to_trade(
    row: &sqlx::postgres::PgRow,
) -> Result<Trade<DefaultAsset>, ExchangeError<DefaultAsset>> {
    use sqlx::Row;
    let id: i64 = row.get("id");
    let pair_str: &str = row.get("pair");
    let price: Decimal = row.get("price");
    let quantity: Decimal = row.get("quantity");
    let buy_order_id: i64 = row.get("buy_order_id");
    let sell_order_id: i64 = row.get("sell_order_id");
    let buyer_account_id: i64 = row.get("buyer_account_id");
    let seller_account_id: i64 = row.get("seller_account_id");
    let timestamp: i64 = row.get("timestamp");

    let pair = parse_pair(pair_str)?;

    Ok(Trade {
        id: id as u64,
        pair,
        price,
        quantity,
        buy_order_id: buy_order_id as u64,
        sell_order_id: sell_order_id as u64,
        buyer_account_id: buyer_account_id as u64,
        seller_account_id: seller_account_id as u64,
        timestamp: timestamp as u64,
    })
}

impl Storage<DefaultAsset> for PostgresStorage {
    async fn save_order(&self, order: &Order<DefaultAsset>) -> Result<(), ExchangeError<DefaultAsset>> {
        let pair_str = format!("{}", order.pair);
        let side_str = format!("{:?}", order.side);
        let type_str = format!("{:?}", order.order_type);
        let status_str = format!("{:?}", order.status);

        sqlx::query(
            r#"
            INSERT INTO orders (id, account_id, pair, side, order_type, price, quantity, filled_quantity, status, timestamp, max_notional)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            ON CONFLICT (id) DO UPDATE SET
                filled_quantity = EXCLUDED.filled_quantity,
                status = EXCLUDED.status
            "#,
        )
        .bind(order.id as i64)
        .bind(order.account_id as i64)
        .bind(&pair_str)
        .bind(&side_str)
        .bind(&type_str)
        .bind(order.price)
        .bind(order.quantity)
        .bind(order.filled_quantity)
        .bind(&status_str)
        .bind(order.timestamp as i64)
        .bind(order.max_notional)
        .execute(&self.pool)
        .await
        .map_err(sqlx_err)?;

        Ok(())
    }

    async fn save_trade(&self, trade: &Trade<DefaultAsset>) -> Result<(), ExchangeError<DefaultAsset>> {
        let pair_str = format!("{}", trade.pair);

        sqlx::query(
            r#"
            INSERT INTO trades (id, pair, price, quantity, buy_order_id, sell_order_id, buyer_account_id, seller_account_id, timestamp)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            ON CONFLICT (id) DO NOTHING
            "#,
        )
        .bind(trade.id as i64)
        .bind(&pair_str)
        .bind(trade.price)
        .bind(trade.quantity)
        .bind(trade.buy_order_id as i64)
        .bind(trade.sell_order_id as i64)
        .bind(trade.buyer_account_id as i64)
        .bind(trade.seller_account_id as i64)
        .bind(trade.timestamp as i64)
        .execute(&self.pool)
        .await
        .map_err(sqlx_err)?;

        Ok(())
    }

    async fn load_open_orders(
        &self,
        pair: &TradingPair<DefaultAsset>,
    ) -> Result<Vec<Order<DefaultAsset>>, ExchangeError<DefaultAsset>> {
        let pair_str = format!("{pair}");
        let rows = sqlx::query(
            "SELECT * FROM orders WHERE pair = $1 AND status IN ('New', 'PartiallyFilled') ORDER BY timestamp ASC",
        )
        .bind(&pair_str)
        .fetch_all(&self.pool)
        .await
        .map_err(sqlx_err)?;

        rows.iter().map(row_to_order).collect()
    }

    async fn load_trades(
        &self,
        pair: &TradingPair<DefaultAsset>,
        limit: usize,
    ) -> Result<Vec<Trade<DefaultAsset>>, ExchangeError<DefaultAsset>> {
        let pair_str = format!("{pair}");
        let rows = sqlx::query(
            "SELECT * FROM trades WHERE pair = $1 ORDER BY timestamp DESC LIMIT $2",
        )
        .bind(&pair_str)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(sqlx_err)?;

        rows.iter().map(row_to_trade).collect()
    }

    async fn save_balance(
        &self,
        account_id: AccountId,
        balances: &HashMap<DefaultAsset, Balance>,
    ) -> Result<(), ExchangeError<DefaultAsset>> {
        for (asset, balance) in balances {
            let asset_str = format!("{asset}");
            sqlx::query(
                r#"
                INSERT INTO balances (account_id, asset, available, reserved)
                VALUES ($1, $2, $3, $4)
                ON CONFLICT (account_id, asset) DO UPDATE SET
                    available = EXCLUDED.available,
                    reserved = EXCLUDED.reserved
                "#,
            )
            .bind(account_id as i64)
            .bind(&asset_str)
            .bind(balance.available)
            .bind(balance.reserved)
            .execute(&self.pool)
            .await
            .map_err(sqlx_err)?;
        }
        Ok(())
    }

    async fn load_balances(
        &self,
        account_id: AccountId,
    ) -> Result<HashMap<DefaultAsset, Balance>, ExchangeError<DefaultAsset>> {
        let rows = sqlx::query(
            "SELECT asset, available, reserved FROM balances WHERE account_id = $1",
        )
        .bind(account_id as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(sqlx_err)?;

        let mut balances = HashMap::new();
        for row in &rows {
            use sqlx::Row;
            let asset_str: &str = row.get("asset");
            let available: Decimal = row.get("available");
            let reserved: Decimal = row.get("reserved");
            let asset = parse_asset(asset_str)?;
            balances.insert(asset, Balance { available, reserved });
        }
        Ok(balances)
    }

    async fn save_account(&self, account_id: AccountId) -> Result<(), ExchangeError<DefaultAsset>> {
        sqlx::query("INSERT INTO accounts (id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(account_id as i64)
            .execute(&self.pool)
            .await
            .map_err(sqlx_err)?;
        Ok(())
    }

    async fn load_account_ids(&self) -> Result<Vec<AccountId>, ExchangeError<DefaultAsset>> {
        let rows = sqlx::query("SELECT id FROM accounts ORDER BY id ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(sqlx_err)?;

        Ok(rows
            .iter()
            .map(|row| {
                use sqlx::Row;
                let id: i64 = row.get("id");
                id as u64
            })
            .collect())
    }

    async fn load_orders_by_account(
        &self,
        account_id: AccountId,
        pair: Option<&TradingPair<DefaultAsset>>,
        status_filter: Option<OrderStatus>,
        limit: usize,
    ) -> Result<Vec<Order<DefaultAsset>>, ExchangeError<DefaultAsset>> {
        let pair_str = pair.map(|p| format!("{p}"));
        let status_clause = match status_filter {
            None => String::new(),
            Some(OrderStatus::New) | Some(OrderStatus::PartiallyFilled) => {
                " AND status IN ('New', 'PartiallyFilled')".to_string()
            }
            Some(s) => format!(" AND status = '{s:?}'"),
        };
        let pair_clause = if pair_str.is_some() {
            " AND pair = $2"
        } else {
            ""
        };

        let query_str = format!(
            "SELECT * FROM orders WHERE account_id = $1{pair_clause}{status_clause} ORDER BY timestamp DESC LIMIT {limit}"
        );

        let rows = if let Some(ref ps) = pair_str {
            sqlx::query(&query_str)
                .bind(account_id as i64)
                .bind(ps)
                .fetch_all(&self.pool)
                .await
                .map_err(sqlx_err)?
        } else {
            sqlx::query(&query_str)
                .bind(account_id as i64)
                .fetch_all(&self.pool)
                .await
                .map_err(sqlx_err)?
        };

        rows.iter().map(row_to_order).collect()
    }

    async fn update_order_status(
        &self,
        order_id: OrderId,
        status: OrderStatus,
        filled_qty: Decimal,
    ) -> Result<(), ExchangeError<DefaultAsset>> {
        let status_str = format!("{status:?}");
        sqlx::query("UPDATE orders SET status = $1, filled_quantity = $2 WHERE id = $3")
            .bind(&status_str)
            .bind(filled_qty)
            .bind(order_id as i64)
            .execute(&self.pool)
            .await
            .map_err(sqlx_err)?;
        Ok(())
    }
}
