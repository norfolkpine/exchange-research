use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use exchange_risk::Balance;
use exchange_types::{AccountId, Asset, ExchangeError, Order, OrderId, OrderStatus, Trade, TradingPair};
use rust_decimal::Decimal;

/// Pluggable persistence layer for the exchange.
///
/// Consumers implement this trait for their storage backend (Postgres, SQLite, etc.).
/// The default `InMemoryStorage` provides the same behavior as the original codebase.
pub trait Storage<A: Asset>: Send + Sync {
    fn save_order(&self, order: &Order<A>) -> impl Future<Output = Result<(), ExchangeError<A>>> + Send;
    fn save_trade(&self, trade: &Trade<A>) -> impl Future<Output = Result<(), ExchangeError<A>>> + Send;
    fn load_open_orders(&self, pair: &TradingPair<A>) -> impl Future<Output = Result<Vec<Order<A>>, ExchangeError<A>>> + Send;
    fn load_trades(
        &self,
        pair: &TradingPair<A>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<Trade<A>>, ExchangeError<A>>> + Send;
    fn save_balance(
        &self,
        account_id: AccountId,
        balances: &HashMap<A, Balance>,
    ) -> impl Future<Output = Result<(), ExchangeError<A>>> + Send;
    fn load_balances(
        &self,
        account_id: AccountId,
    ) -> impl Future<Output = Result<HashMap<A, Balance>, ExchangeError<A>>> + Send;
    fn save_account(&self, account_id: AccountId) -> impl Future<Output = Result<(), ExchangeError<A>>> + Send;
    fn load_account_ids(&self) -> impl Future<Output = Result<Vec<AccountId>, ExchangeError<A>>> + Send;
    fn load_orders_by_account(
        &self,
        account_id: AccountId,
        pair: Option<&TradingPair<A>>,
        status_filter: Option<OrderStatus>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<Order<A>>, ExchangeError<A>>> + Send;
    fn update_order_status(
        &self,
        order_id: OrderId,
        status: OrderStatus,
        filled_qty: Decimal,
    ) -> impl Future<Output = Result<(), ExchangeError<A>>> + Send;
}

/// In-memory storage backend. Data is lost on restart.
pub struct InMemoryStorage<A: Asset> {
    accounts: Mutex<Vec<AccountId>>,
    orders: Mutex<Vec<Order<A>>>,
    trades: Mutex<Vec<Trade<A>>>,
    balances: Mutex<HashMap<AccountId, HashMap<A, Balance>>>,
}

impl<A: Asset> InMemoryStorage<A> {
    pub fn new() -> Self {
        Self {
            accounts: Mutex::new(Vec::new()),
            orders: Mutex::new(Vec::new()),
            trades: Mutex::new(Vec::new()),
            balances: Mutex::new(HashMap::new()),
        }
    }
}

impl<A: Asset> Default for InMemoryStorage<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: Asset> Storage<A> for InMemoryStorage<A> {
    async fn save_order(&self, order: &Order<A>) -> Result<(), ExchangeError<A>> {
        self.orders.lock().map_err(|_| ExchangeError::InternalError("storage orders lock poisoned".into()))?.push(order.clone());
        Ok(())
    }

    async fn save_trade(&self, trade: &Trade<A>) -> Result<(), ExchangeError<A>> {
        self.trades.lock().map_err(|_| ExchangeError::InternalError("storage trades lock poisoned".into()))?.push(trade.clone());
        Ok(())
    }

    async fn load_open_orders(&self, pair: &TradingPair<A>) -> Result<Vec<Order<A>>, ExchangeError<A>> {
        let orders = self.orders.lock().map_err(|_| ExchangeError::InternalError("storage orders lock poisoned".into()))?;
        Ok(orders
            .iter()
            .filter(|o| {
                o.pair == *pair
                    && matches!(
                        o.status,
                        exchange_types::OrderStatus::New
                            | exchange_types::OrderStatus::PartiallyFilled
                    )
            })
            .cloned()
            .collect())
    }

    async fn load_trades(
        &self,
        pair: &TradingPair<A>,
        limit: usize,
    ) -> Result<Vec<Trade<A>>, ExchangeError<A>> {
        let trades = self.trades.lock().map_err(|_| ExchangeError::InternalError("storage trades lock poisoned".into()))?;
        Ok(trades
            .iter()
            .filter(|t| t.pair == *pair)
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }

    async fn save_balance(
        &self,
        account_id: AccountId,
        balances: &HashMap<A, Balance>,
    ) -> Result<(), ExchangeError<A>> {
        self.balances
            .lock()
            .map_err(|_| ExchangeError::InternalError("storage balances lock poisoned".into()))?
            .insert(account_id, balances.clone());
        Ok(())
    }

    async fn load_balances(
        &self,
        account_id: AccountId,
    ) -> Result<HashMap<A, Balance>, ExchangeError<A>> {
        Ok(self
            .balances
            .lock()
            .map_err(|_| ExchangeError::InternalError("storage balances lock poisoned".into()))?
            .get(&account_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn save_account(&self, account_id: AccountId) -> Result<(), ExchangeError<A>> {
        let mut accounts = self.accounts.lock()
            .map_err(|_| ExchangeError::InternalError("storage accounts lock poisoned".into()))?;
        if !accounts.contains(&account_id) {
            accounts.push(account_id);
        }
        Ok(())
    }

    async fn load_account_ids(&self) -> Result<Vec<AccountId>, ExchangeError<A>> {
        Ok(self.accounts.lock()
            .map_err(|_| ExchangeError::InternalError("storage accounts lock poisoned".into()))?
            .clone())
    }

    async fn load_orders_by_account(
        &self,
        account_id: AccountId,
        pair: Option<&TradingPair<A>>,
        status_filter: Option<OrderStatus>,
        limit: usize,
    ) -> Result<Vec<Order<A>>, ExchangeError<A>> {
        let orders = self.orders.lock()
            .map_err(|_| ExchangeError::InternalError("storage orders lock poisoned".into()))?;
        Ok(orders
            .iter()
            .filter(|o| o.account_id == account_id)
            .filter(|o| pair.is_none_or(|p| o.pair == *p))
            .filter(|o| match status_filter {
                None => true,
                Some(OrderStatus::New) | Some(OrderStatus::PartiallyFilled) => {
                    matches!(o.status, OrderStatus::New | OrderStatus::PartiallyFilled)
                }
                Some(ref s) => o.status == *s,
            })
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }

    async fn update_order_status(
        &self,
        order_id: OrderId,
        status: OrderStatus,
        filled_qty: Decimal,
    ) -> Result<(), ExchangeError<A>> {
        let mut orders = self.orders.lock()
            .map_err(|_| ExchangeError::InternalError("storage orders lock poisoned".into()))?;
        if let Some(order) = orders.iter_mut().find(|o| o.id == order_id) {
            order.status = status;
            order.filled_quantity = filled_qty;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange_types::{DefaultAsset, Order, OrderStatus, Side, Trade, TradingPair};
    use rust_decimal_macros::dec;

    fn btc_usdt() -> TradingPair<DefaultAsset> {
        TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
    }

    #[tokio::test]
    async fn test_save_and_load_orders() {
        let storage = InMemoryStorage::new();
        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        storage.save_order(&order).await.unwrap();

        let open = storage.load_open_orders(&btc_usdt()).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, 1);
    }

    #[tokio::test]
    async fn test_load_open_orders_filters_filled() {
        let storage = InMemoryStorage::new();

        let mut order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        order.status = OrderStatus::Filled;
        storage.save_order(&order).await.unwrap();

        let order2 = Order::new_limit(2, 1, btc_usdt(), Side::Buy, dec!(49000), dec!(1.0), 1);
        storage.save_order(&order2).await.unwrap();

        let open = storage.load_open_orders(&btc_usdt()).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, 2);
    }

    #[tokio::test]
    async fn test_save_and_load_trades() {
        let storage = InMemoryStorage::new();
        let trade = Trade {
            id: 1,
            pair: btc_usdt(),
            price: dec!(50000),
            quantity: dec!(1.0),
            buy_order_id: 1,
            sell_order_id: 2,
            buyer_account_id: 1,
            seller_account_id: 2,
            timestamp: 0,
        };
        storage.save_trade(&trade).await.unwrap();

        let loaded = storage.load_trades(&btc_usdt(), 10).await.unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, 1);
    }

    #[tokio::test]
    async fn test_load_trades_respects_limit() {
        let storage = InMemoryStorage::new();
        for i in 1..=5 {
            let trade = Trade {
                id: i,
                pair: btc_usdt(),
                price: dec!(50000),
                quantity: dec!(1.0),
                buy_order_id: 1,
                sell_order_id: 2,
                buyer_account_id: 1,
                seller_account_id: 2,
                timestamp: i,
            };
            storage.save_trade(&trade).await.unwrap();
        }

        let loaded = storage.load_trades(&btc_usdt(), 3).await.unwrap();
        assert_eq!(loaded.len(), 3);
        // Should be most recent first
        assert_eq!(loaded[0].id, 5);
    }

    #[tokio::test]
    async fn test_save_and_load_balances() {
        let storage: InMemoryStorage<DefaultAsset> = InMemoryStorage::new();
        let mut balances = HashMap::new();
        balances.insert(
            DefaultAsset::BTC,
            Balance {
                available: dec!(1.0),
                reserved: dec!(0.5),
            },
        );
        storage.save_balance(1, &balances).await.unwrap();

        let loaded = storage.load_balances(1).await.unwrap();
        assert_eq!(loaded.get(&DefaultAsset::BTC).unwrap().available, dec!(1.0));
    }

    #[tokio::test]
    async fn test_load_balances_unknown_account() {
        let storage: InMemoryStorage<DefaultAsset> = InMemoryStorage::new();
        let loaded = storage.load_balances(999).await.unwrap();
        assert!(loaded.is_empty());
    }

    #[tokio::test]
    async fn test_save_and_load_accounts() {
        let storage: InMemoryStorage<DefaultAsset> = InMemoryStorage::new();
        storage.save_account(1).await.unwrap();
        storage.save_account(2).await.unwrap();
        storage.save_account(1).await.unwrap(); // duplicate — should not add again

        let ids = storage.load_account_ids().await.unwrap();
        assert_eq!(ids, vec![1, 2]);
    }

    #[tokio::test]
    async fn test_load_orders_by_account() {
        let storage = InMemoryStorage::new();
        let order1 = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let order2 = Order::new_limit(2, 2, btc_usdt(), Side::Sell, dec!(51000), dec!(1.0), 1);
        let order3 = Order::new_limit(3, 1, btc_usdt(), Side::Buy, dec!(49000), dec!(2.0), 2);
        storage.save_order(&order1).await.unwrap();
        storage.save_order(&order2).await.unwrap();
        storage.save_order(&order3).await.unwrap();

        let orders = storage.load_orders_by_account(1, None, None, 100).await.unwrap();
        assert_eq!(orders.len(), 2);

        let orders = storage.load_orders_by_account(2, None, None, 100).await.unwrap();
        assert_eq!(orders.len(), 1);
    }

    #[tokio::test]
    async fn test_update_order_status() {
        let storage = InMemoryStorage::new();
        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        storage.save_order(&order).await.unwrap();

        storage.update_order_status(1, OrderStatus::Filled, dec!(1.0)).await.unwrap();

        let open = storage.load_open_orders(&btc_usdt()).await.unwrap();
        assert!(open.is_empty()); // filled orders are not "open"
    }
}
