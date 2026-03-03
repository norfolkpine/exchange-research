use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use exchange_matching::{MatchResult, MatchingEngine};
use exchange_risk::{Balance, RiskManager};
use exchange_settlement::Settlement;
use exchange_storage::Storage;
use exchange_types::{
    AccountId, Asset, ExchangeError, FeeConfig, Order, OrderId, OrderStatus, OrderType,
    SettlementResult, Side, Trade, TradingPair,
};
use rust_decimal::Decimal;
use tokio::sync::broadcast;
use tracing::{debug, info, instrument, warn};

/// Configuration for the exchange.
#[derive(Debug, Clone)]
pub struct ExchangeConfig {
    pub fee_config: FeeConfig,
    pub min_order_size: Decimal,
    pub max_order_size: Decimal,
}

impl Default for ExchangeConfig {
    fn default() -> Self {
        Self {
            fee_config: FeeConfig::default(),
            min_order_size: Decimal::new(1, 8), // 0.00000001
            max_order_size: Decimal::new(1000, 0),
        }
    }
}

/// Events emitted by the exchange.
#[derive(Debug, Clone)]
pub enum ExchangeEvent<A: Asset> {
    TradeExecuted(Trade<A>),
    OrderPlaced {
        order_id: OrderId,
        pair: TradingPair<A>,
        side: Side,
        order_type: OrderType,
    },
    OrderCancelled {
        order_id: OrderId,
        pair: TradingPair<A>,
    },
}

/// Snapshot of an order book's state.
#[derive(Debug, Clone)]
pub struct OrderBookSnapshot {
    pub bids: Vec<(Decimal, Decimal, usize)>, // (price, total_qty, order_count)
    pub asks: Vec<(Decimal, Decimal, usize)>,
    pub spread: Option<Decimal>,
}

/// Input for submitting a new order.
#[derive(Debug, Clone)]
pub struct NewOrder<A: Asset> {
    pub account_id: AccountId,
    pub pair: TradingPair<A>,
    pub side: Side,
    pub order_type: OrderType,
    pub price: Option<Decimal>,
    pub quantity: Decimal,
    pub max_notional: Option<Decimal>,
}

/// Result of submitting an order.
#[derive(Debug)]
pub struct OrderResult<A: Asset> {
    pub order_id: OrderId,
    pub status: OrderStatus,
    pub trades: Vec<Trade<A>>,
    pub settlements: Vec<SettlementResult<A>>,
}

type BookMap<A> = HashMap<TradingPair<A>, Mutex<MatchingEngine<A>>>;

/// The main exchange facade. Wires matching + risk + settlement together.
///
/// Uses per-pair locks for matching engines and separate locks for risk/settlement.
/// Storage calls are async; hot-path (matching/risk/settlement) uses std::sync::Mutex.
pub struct Exchange<A: Asset, S: Storage<A>> {
    /// Per-pair matching engines behind individual locks.
    books: Mutex<HashMap<TradingPair<A>, Mutex<MatchingEngine<A>>>>,
    risk: Mutex<RiskManager<A>>,
    settlement: Mutex<Settlement>,
    storage: S,
    next_account_id: Mutex<AccountId>,
    next_order_id: Mutex<OrderId>,
    next_trade_id: Mutex<u64>,
    event_tx: broadcast::Sender<ExchangeEvent<A>>,
}

impl<A: Asset, S: Storage<A>> Exchange<A, S> {
    fn lock_risk(&self) -> Result<MutexGuard<'_, RiskManager<A>>, ExchangeError<A>> {
        self.risk.lock().map_err(|_| ExchangeError::InternalError("risk lock poisoned".into()))
    }

    fn lock_settlement(&self) -> Result<MutexGuard<'_, Settlement>, ExchangeError<A>> {
        self.settlement.lock().map_err(|_| ExchangeError::InternalError("settlement lock poisoned".into()))
    }

    fn lock_books(&self) -> Result<MutexGuard<'_, BookMap<A>>, ExchangeError<A>> {
        self.books.lock().map_err(|_| ExchangeError::InternalError("books lock poisoned".into()))
    }

    fn lock_order_id(&self) -> Result<MutexGuard<'_, OrderId>, ExchangeError<A>> {
        self.next_order_id.lock().map_err(|_| ExchangeError::InternalError("order_id lock poisoned".into()))
    }

    fn lock_account_id(&self) -> Result<MutexGuard<'_, AccountId>, ExchangeError<A>> {
        self.next_account_id.lock().map_err(|_| ExchangeError::InternalError("account_id lock poisoned".into()))
    }

    fn lock_trade_id(&self) -> Result<MutexGuard<'_, u64>, ExchangeError<A>> {
        self.next_trade_id.lock().map_err(|_| ExchangeError::InternalError("trade_id lock poisoned".into()))
    }

    pub fn new(config: ExchangeConfig, storage: S) -> Self {
        let (event_tx, _) = broadcast::channel(4096);
        let mut risk = RiskManager::new();
        risk.min_order_size = config.min_order_size;
        risk.max_order_size = config.max_order_size;
        Self {
            books: Mutex::new(HashMap::new()),
            risk: Mutex::new(risk),
            settlement: Mutex::new(Settlement::with_fee_config(config.fee_config)),
            storage,
            next_account_id: Mutex::new(1),
            next_order_id: Mutex::new(1),
            next_trade_id: Mutex::new(1),
            event_tx,
        }
    }

    /// Recover exchange state from storage.
    ///
    /// Loads accounts, balances, and open orders from storage, rebuilding
    /// the in-memory state. Should be called once at startup before accepting
    /// any new operations.
    pub async fn recover_from_storage(
        &self,
        pairs: &[TradingPair<A>],
    ) -> Result<(), ExchangeError<A>> {
        // 1. Load all accounts
        let account_ids = self.storage.load_account_ids().await?;
        let mut max_account_id: AccountId = 0;

        {
            let mut risk = self.lock_risk()?;
            for &id in &account_ids {
                risk.create_account(id);
                if id >= max_account_id {
                    max_account_id = id;
                }
            }
        }

        // 2. Load balances for each account
        for &account_id in &account_ids {
            let balances = self.storage.load_balances(account_id).await?;
            let mut risk = self.lock_risk()?;
            for (asset, balance) in &balances {
                // Restore available + reserved as a deposit, then reserve the reserved portion
                let total = balance.available + balance.reserved;
                if total > Decimal::ZERO {
                    risk.deposit(account_id, asset.clone(), total);
                }
            }
        }

        // 3. Load open orders for each pair and replay into matching engines
        let mut max_order_id: OrderId = 0;
        let mut max_trade_id: u64 = 0;

        for pair in pairs {
            let open_orders = self.storage.load_open_orders(pair).await?;
            if open_orders.is_empty() {
                continue;
            }

            let mut books = self.lock_books()?;
            let engine_mutex = books
                .entry(pair.clone())
                .or_insert_with(|| Mutex::new(MatchingEngine::new()));
            let engine = engine_mutex.get_mut()
                .map_err(|_| ExchangeError::InternalError("engine lock poisoned".into()))?;

            for order in open_orders {
                if order.id >= max_order_id {
                    max_order_id = order.id;
                }
                // Re-reserve funds for this open order
                {
                    let mut risk = self.lock_risk()?;
                    risk.check_and_reserve(&order)?;
                }
                // Add to matching engine without matching (restoring resting orders)
                engine.add_resting_order(order)?;
            }
        }

        // 4. Check trades to find max trade ID
        for pair in pairs {
            let trades = self.storage.load_trades(pair, 1).await?;
            if let Some(trade) = trades.first()
                && trade.id >= max_trade_id
            {
                max_trade_id = trade.id;
            }
        }

        // 5. Set next IDs
        {
            let mut next_account = self.lock_account_id()?;
            *next_account = max_account_id + 1;
        }
        {
            let mut next_order = self.lock_order_id()?;
            *next_order = max_order_id + 1;
        }
        {
            let mut next_trade = self.lock_trade_id()?;
            *next_trade = max_trade_id + 1;
        }

        info!(
            accounts = account_ids.len(),
            next_account_id = max_account_id + 1,
            next_order_id = max_order_id + 1,
            next_trade_id = max_trade_id + 1,
            "exchange state recovered from storage"
        );

        Ok(())
    }

    /// Create a new trading account. Returns the account ID.
    pub async fn create_account(&self) -> Result<AccountId, ExchangeError<A>> {
        let id = {
            let mut next_id = self.lock_account_id()?;
            let id = *next_id;
            *next_id += 1;
            self.lock_risk()?.create_account(id);
            id
        };
        self.storage.save_account(id).await?;
        info!(account_id = id, "account created");
        Ok(id)
    }

    /// Deposit funds into an account.
    pub fn deposit(
        &self,
        account_id: AccountId,
        asset: A,
        amount: Decimal,
    ) -> Result<Balance, ExchangeError<A>> {
        if amount <= Decimal::ZERO {
            return Err(ExchangeError::InvalidOrder(
                "deposit amount must be positive".into(),
            ));
        }
        let mut risk = self.lock_risk()?;
        risk.deposit(account_id, asset.clone(), amount);
        let balance = risk.get_balance(account_id, &asset);
        info!(account_id, %asset, %amount, "deposit completed");
        Ok(balance)
    }

    /// Withdraw funds from an account.
    pub fn withdraw(
        &self,
        account_id: AccountId,
        asset: A,
        amount: Decimal,
    ) -> Result<Balance, ExchangeError<A>> {
        if amount <= Decimal::ZERO {
            return Err(ExchangeError::InvalidOrder(
                "withdraw amount must be positive".into(),
            ));
        }
        let mut risk = self.lock_risk()?;
        let balance = risk.get_balance(account_id, &asset);
        if balance.available < amount {
            return Err(ExchangeError::InsufficientBalance {
                asset: asset.clone(),
                required: amount,
                available: balance.available,
            });
        }
        // Negative deposit to withdraw (Decimal supports negative values)
        risk.deposit(account_id, asset.clone(), -amount);
        info!(account_id, %asset, %amount, "withdrawal completed");
        Ok(risk.get_balance(account_id, &asset))
    }

    /// Submit an order to the exchange.
    #[instrument(skip(self, new_order), fields(
        account_id = new_order.account_id,
        pair = %new_order.pair,
        side = ?new_order.side,
        order_type = ?new_order.order_type,
        quantity = %new_order.quantity,
    ))]
    pub async fn submit_order(&self, new_order: NewOrder<A>) -> Result<OrderResult<A>, ExchangeError<A>> {
        let order_id = {
            let mut next_id = self.lock_order_id()?;
            let id = *next_id;
            *next_id += 1;
            id
        };

        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ExchangeError::InternalError("system clock before epoch".into()))?
            .as_nanos() as u64;

        let order = match new_order.order_type {
            OrderType::Limit => {
                let price = new_order.price.ok_or_else(|| {
                    ExchangeError::InvalidOrder("limit order must have a price".into())
                })?;
                Order::new_limit(
                    order_id,
                    new_order.account_id,
                    new_order.pair.clone(),
                    new_order.side,
                    price,
                    new_order.quantity,
                    timestamp,
                )
            }
            OrderType::Market => Order::new_market(
                order_id,
                new_order.account_id,
                new_order.pair.clone(),
                new_order.side,
                new_order.quantity,
                timestamp,
                new_order.max_notional,
            ),
        };

        // Risk check and reserve
        {
            let mut risk = self.lock_risk()?;
            risk.check_and_reserve(&order)?;
        }
        debug!(order_id, "risk check passed, funds reserved");

        // Match order (per-pair lock)
        let match_result = self.match_order(order)?;

        let num_trades = match_result.trades.len();
        debug!(order_id, status = ?match_result.order.status, num_trades, "matching complete");

        // Settle trades
        let settlements = self.settle_trades(&match_result)?;

        // Release reservation if rejected
        if match_result.order.status == OrderStatus::Rejected {
            let _ = self.lock_risk()?.release_reservation(order_id);
            warn!(order_id, "order rejected, reservation released");
        }

        // Store the submitted order (with its final status from matching)
        let _ = self.storage.save_order(&match_result.order).await;

        // Store trades
        let trades: Vec<Trade<A>> = match_result
            .trades
            .iter()
            .map(|twr| twr.trade.clone())
            .collect();
        for trade in &trades {
            let _ = self.storage.save_trade(trade).await;
        }

        // Emit events
        let _ = self.event_tx.send(ExchangeEvent::OrderPlaced {
            order_id,
            pair: new_order.pair,
            side: new_order.side,
            order_type: new_order.order_type,
        });
        for trade in &trades {
            info!(
                trade_id = trade.id,
                order_id,
                %trade.price,
                %trade.quantity,
                buyer = trade.buyer_account_id,
                seller = trade.seller_account_id,
                "trade executed"
            );
            let _ = self.event_tx.send(ExchangeEvent::TradeExecuted(trade.clone()));
        }

        info!(order_id, status = ?match_result.order.status, num_trades, "order processed");

        Ok(OrderResult {
            order_id,
            status: match_result.order.status,
            trades,
            settlements,
        })
    }

    fn match_order(&self, order: Order<A>) -> Result<MatchResult<A>, ExchangeError<A>> {
        let pair = order.pair.clone();

        // Get or create per-pair matching engine
        let mut books = self.lock_books()?;
        let engine_mutex = books
            .entry(pair)
            .or_insert_with(|| Mutex::new(MatchingEngine::new()));
        let engine = engine_mutex.get_mut()
            .map_err(|_| ExchangeError::InternalError("engine lock poisoned".into()))?;

        // Set the global trade ID so IDs are unique across all pairs
        let mut trade_id = self.lock_trade_id()?;
        engine.set_next_trade_id(*trade_id);
        let result = engine.submit_order(order)?;
        *trade_id = engine.next_trade_id();
        Ok(result)
    }

    fn settle_trades(
        &self,
        match_result: &MatchResult<A>,
    ) -> Result<Vec<SettlementResult<A>>, ExchangeError<A>> {
        let mut settlements = Vec::new();
        if match_result.trades.is_empty() {
            return Ok(settlements);
        }

        let mut settlement = self.lock_settlement()?;
        let mut risk = self.lock_risk()?;

        for twr in &match_result.trades {
            let result = settlement.settle(twr, &mut risk)?;
            settlements.push(result);
        }

        Ok(settlements)
    }

    /// Cancel an open order.
    #[instrument(skip(self), fields(%pair))]
    pub fn cancel_order(
        &self,
        pair: &TradingPair<A>,
        order_id: OrderId,
    ) -> Result<(), ExchangeError<A>> {
        // Cancel from matching engine
        {
            let books = self.lock_books()?;
            let engine_mutex = books
                .get(pair)
                .ok_or(ExchangeError::OrderNotFound(order_id))?;
            let mut engine = engine_mutex.lock()
                .map_err(|_| ExchangeError::InternalError("engine lock poisoned".into()))?;
            engine.cancel_order(pair, order_id)?;
        }

        // Release reserved funds
        {
            let mut risk = self.lock_risk()?;
            let _ = risk.release_reservation(order_id);
        }

        info!(order_id, "order cancelled");

        let _ = self.event_tx.send(ExchangeEvent::OrderCancelled {
            order_id,
            pair: pair.clone(),
        });

        Ok(())
    }

    /// Get a snapshot of the order book for a trading pair.
    pub fn order_book(&self, pair: &TradingPair<A>) -> Result<OrderBookSnapshot, ExchangeError<A>> {
        let books = self.lock_books()?;
        if let Some(engine_mutex) = books.get(pair) {
            let engine = engine_mutex.lock()
                .map_err(|_| ExchangeError::InternalError("engine lock poisoned".into()))?;
            if let Some(book) = engine.get_book(pair) {
                let bids = book
                    .bid_levels()
                    .iter()
                    .map(|(price, orders)| {
                        let total_qty: Decimal =
                            orders.iter().map(|o| o.remaining_quantity()).sum();
                        (*price, total_qty, orders.len())
                    })
                    .collect();
                let asks = book
                    .ask_levels()
                    .iter()
                    .map(|(price, orders)| {
                        let total_qty: Decimal =
                            orders.iter().map(|o| o.remaining_quantity()).sum();
                        (*price, total_qty, orders.len())
                    })
                    .collect();
                return Ok(OrderBookSnapshot {
                    bids,
                    asks,
                    spread: book.spread(),
                });
            }
        }
        Ok(OrderBookSnapshot {
            bids: vec![],
            asks: vec![],
            spread: None,
        })
    }

    /// Get recent trades for a trading pair from storage.
    pub async fn trades(&self, pair: &TradingPair<A>, limit: usize) -> Vec<Trade<A>> {
        self.storage
            .load_trades(pair, limit)
            .await
            .unwrap_or_default()
    }

    /// Get balance for a specific asset.
    pub fn get_balance(&self, account_id: AccountId, asset: &A) -> Result<Balance, ExchangeError<A>> {
        Ok(self.lock_risk()?.get_balance(account_id, asset))
    }

    /// Get all balances for an account.
    pub fn get_all_balances(&self, account_id: AccountId) -> Result<HashMap<A, Balance>, ExchangeError<A>> {
        Ok(self.lock_risk()?.get_all_balances(account_id))
    }

    /// Subscribe to exchange events.
    pub fn subscribe(&self) -> broadcast::Receiver<ExchangeEvent<A>> {
        self.event_tx.subscribe()
    }

    /// Query orders for an account, with optional pair and status filters.
    pub async fn orders_by_account(
        &self,
        account_id: AccountId,
        pair: Option<&TradingPair<A>>,
        status_filter: Option<OrderStatus>,
        limit: usize,
    ) -> Result<Vec<Order<A>>, ExchangeError<A>> {
        self.storage.load_orders_by_account(account_id, pair, status_filter, limit).await
    }

    /// Get accumulated fee revenue for a given asset (by display name).
    pub fn fee_revenue(&self, asset_name: &str) -> Result<Decimal, ExchangeError<A>> {
        Ok(self.lock_settlement()?.fee_revenue(asset_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange_storage::InMemoryStorage;
    use exchange_types::DefaultAsset;
    use rust_decimal_macros::dec;

    fn btc_usdt() -> TradingPair<DefaultAsset> {
        TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
    }

    fn default_exchange() -> Exchange<DefaultAsset, InMemoryStorage<DefaultAsset>> {
        Exchange::new(ExchangeConfig::default(), InMemoryStorage::new())
    }

    fn exchange_with_fees() -> Exchange<DefaultAsset, InMemoryStorage<DefaultAsset>> {
        let config = ExchangeConfig {
            fee_config: FeeConfig {
                maker_fee: dec!(0.001),
                taker_fee: dec!(0.002),
            },
            ..Default::default()
        };
        Exchange::new(config, InMemoryStorage::new())
    }

    #[tokio::test]
    async fn test_create_account_and_deposit() {
        let exchange = default_exchange();
        let acc = exchange.create_account().await.unwrap();
        assert_eq!(acc, 1);

        let bal = exchange
            .deposit(acc, DefaultAsset::USDT, dec!(100000))
            .unwrap();
        assert_eq!(bal.available, dec!(100000));
    }

    #[tokio::test]
    async fn test_withdraw() {
        let exchange = default_exchange();
        let acc = exchange.create_account().await.unwrap();
        exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

        let bal = exchange
            .withdraw(acc, DefaultAsset::USDT, dec!(30000))
            .unwrap();
        assert_eq!(bal.available, dec!(70000));
    }

    #[tokio::test]
    async fn test_withdraw_insufficient() {
        let exchange = default_exchange();
        let acc = exchange.create_account().await.unwrap();
        exchange.deposit(acc, DefaultAsset::USDT, dec!(100)).unwrap();

        let err = exchange
            .withdraw(acc, DefaultAsset::USDT, dec!(200))
            .unwrap_err();
        assert!(matches!(err, ExchangeError::InsufficientBalance { .. }));
    }

    #[tokio::test]
    async fn test_submit_limit_order_no_match() {
        let exchange = default_exchange();
        let acc = exchange.create_account().await.unwrap();
        exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

        let result = exchange
            .submit_order(NewOrder {
                account_id: acc,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        assert_eq!(result.status, OrderStatus::New);
        assert!(result.trades.is_empty());
        assert_eq!(result.order_id, 1);

        // Check book
        let snapshot = exchange.order_book(&btc_usdt()).unwrap();
        assert_eq!(snapshot.bids.len(), 1);
        assert_eq!(snapshot.bids[0].0, dec!(50000));
    }

    #[tokio::test]
    async fn test_submit_matching_orders() {
        let exchange = default_exchange();
        let buyer = exchange.create_account().await.unwrap();
        let seller = exchange.create_account().await.unwrap();
        exchange
            .deposit(buyer, DefaultAsset::USDT, dec!(100000))
            .unwrap();
        exchange
            .deposit(seller, DefaultAsset::BTC, dec!(2.0))
            .unwrap();

        // Seller places ask
        exchange
            .submit_order(NewOrder {
                account_id: seller,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Buyer matches
        let result = exchange
            .submit_order(NewOrder {
                account_id: buyer,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        assert_eq!(result.status, OrderStatus::Filled);
        assert_eq!(result.trades.len(), 1);
        assert_eq!(result.trades[0].price, dec!(50000));
        assert_eq!(result.trades[0].quantity, dec!(1.0));

        // Check balances after settlement
        let buyer_btc = exchange.get_balance(buyer, &DefaultAsset::BTC).unwrap();
        assert_eq!(buyer_btc.available, dec!(1.0));
        let seller_usdt = exchange.get_balance(seller, &DefaultAsset::USDT).unwrap();
        assert_eq!(seller_usdt.available, dec!(50000));
    }

    #[tokio::test]
    async fn test_cancel_order() {
        let exchange = default_exchange();
        let acc = exchange.create_account().await.unwrap();
        exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

        let result = exchange
            .submit_order(NewOrder {
                account_id: acc,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        exchange.cancel_order(&btc_usdt(), result.order_id).unwrap();

        // Funds should be released
        let bal = exchange.get_balance(acc, &DefaultAsset::USDT).unwrap();
        assert_eq!(bal.available, dec!(100000));
        assert_eq!(bal.reserved, Decimal::ZERO);

        // Book should be empty
        let snapshot = exchange.order_book(&btc_usdt()).unwrap();
        assert!(snapshot.bids.is_empty());
    }

    #[tokio::test]
    async fn test_trades_stored() {
        let exchange = default_exchange();
        let buyer = exchange.create_account().await.unwrap();
        let seller = exchange.create_account().await.unwrap();
        exchange
            .deposit(buyer, DefaultAsset::USDT, dec!(100000))
            .unwrap();
        exchange
            .deposit(seller, DefaultAsset::BTC, dec!(2.0))
            .unwrap();

        exchange
            .submit_order(NewOrder {
                account_id: seller,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        exchange
            .submit_order(NewOrder {
                account_id: buyer,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        let trades = exchange.trades(&btc_usdt(), 10).await;
        assert_eq!(trades.len(), 1);
    }

    #[tokio::test]
    async fn test_fees_applied() {
        let exchange = exchange_with_fees();
        let buyer = exchange.create_account().await.unwrap();
        let seller = exchange.create_account().await.unwrap();
        exchange
            .deposit(buyer, DefaultAsset::USDT, dec!(100000))
            .unwrap();
        exchange
            .deposit(seller, DefaultAsset::BTC, dec!(2.0))
            .unwrap();

        // Seller (maker) places order first
        exchange
            .submit_order(NewOrder {
                account_id: seller,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Buyer (taker) matches
        let result = exchange
            .submit_order(NewOrder {
                account_id: buyer,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        assert_eq!(result.settlements.len(), 1);
        // Buyer taker fee: 1.0 * 0.002 = 0.002 BTC
        assert_eq!(result.settlements[0].buyer_fee, dec!(0.002));
        // Seller maker fee: 50000 * 0.001 = 50 USDT
        assert_eq!(result.settlements[0].seller_fee, dec!(50));

        // Buyer got 1.0 - 0.002 = 0.998 BTC
        let buyer_btc = exchange.get_balance(buyer, &DefaultAsset::BTC).unwrap();
        assert_eq!(buyer_btc.available, dec!(0.998));

        // Seller got 50000 - 50 = 49950 USDT
        let seller_usdt = exchange.get_balance(seller, &DefaultAsset::USDT).unwrap();
        assert_eq!(seller_usdt.available, dec!(49950));

        // Fee revenue
        assert_eq!(exchange.fee_revenue("BTC").unwrap(), dec!(0.002));
        assert_eq!(exchange.fee_revenue("USDT").unwrap(), dec!(50));
    }

    #[tokio::test]
    async fn test_event_stream() {
        let exchange = default_exchange();
        let mut rx = exchange.subscribe();

        let acc = exchange.create_account().await.unwrap();
        exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

        exchange
            .submit_order(NewOrder {
                account_id: acc,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Should have received OrderPlaced event
        let event = rx.try_recv().unwrap();
        assert!(matches!(event, ExchangeEvent::OrderPlaced { order_id: 1, .. }));
    }

    #[tokio::test]
    async fn test_market_order() {
        let exchange = default_exchange();
        let buyer = exchange.create_account().await.unwrap();
        let seller = exchange.create_account().await.unwrap();
        exchange.deposit(buyer, DefaultAsset::USDT, dec!(100000)).unwrap();
        exchange.deposit(seller, DefaultAsset::BTC, dec!(2.0)).unwrap();

        // Place limit sell
        exchange
            .submit_order(NewOrder {
                account_id: seller,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Market buy
        let result = exchange
            .submit_order(NewOrder {
                account_id: buyer,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Market,
                price: None,
                quantity: dec!(0.5),
                max_notional: Some(dec!(30000)),
            })
            .await
            .unwrap();

        assert_eq!(result.status, OrderStatus::Filled);
        assert_eq!(result.trades[0].quantity, dec!(0.5));
    }

    #[tokio::test]
    async fn test_multiple_accounts_trading() {
        let exchange = default_exchange();

        let alice = exchange.create_account().await.unwrap();
        let bob = exchange.create_account().await.unwrap();
        let charlie = exchange.create_account().await.unwrap();

        exchange.deposit(alice, DefaultAsset::USDT, dec!(200000)).unwrap();
        exchange.deposit(bob, DefaultAsset::BTC, dec!(3.0)).unwrap();
        exchange.deposit(charlie, DefaultAsset::USDT, dec!(100000)).unwrap();

        // Bob sells 1 BTC at 50000
        exchange
            .submit_order(NewOrder {
                account_id: bob,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(50000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Bob sells 1 BTC at 51000
        exchange
            .submit_order(NewOrder {
                account_id: bob,
                pair: btc_usdt(),
                side: Side::Sell,
                order_type: OrderType::Limit,
                price: Some(dec!(51000)),
                quantity: dec!(1.0),
                max_notional: None,
            })
            .await
            .unwrap();

        // Alice buys 1.5 BTC at up to 51000 (eats both levels)
        let result = exchange
            .submit_order(NewOrder {
                account_id: alice,
                pair: btc_usdt(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                price: Some(dec!(51000)),
                quantity: dec!(1.5),
                max_notional: None,
            })
            .await
            .unwrap();

        assert_eq!(result.status, OrderStatus::Filled);
        assert_eq!(result.trades.len(), 2);
        assert_eq!(result.trades[0].price, dec!(50000));
        assert_eq!(result.trades[1].price, dec!(51000));

        // Alice has 1.5 BTC
        let alice_btc = exchange.get_balance(alice, &DefaultAsset::BTC).unwrap();
        assert_eq!(alice_btc.available, dec!(1.5));
    }
}
