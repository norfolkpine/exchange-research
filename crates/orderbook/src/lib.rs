use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, VecDeque};

use exchange_types::{Asset, ExchangeError, Order, OrderId, Side, TradingPair};
use rust_decimal::Decimal;

pub struct OrderBook<A: Asset> {
    pair: TradingPair<A>,
    /// Bids sorted highest price first (descending).
    bids: BTreeMap<Reverse<Decimal>, VecDeque<Order<A>>>,
    /// Asks sorted lowest price first (ascending).
    asks: BTreeMap<Decimal, VecDeque<Order<A>>>,
    /// Index for O(1) cancel: order_id -> (side, price).
    index: HashMap<OrderId, (Side, Decimal)>,
}

impl<A: Asset> OrderBook<A> {
    pub fn new(pair: TradingPair<A>) -> Self {
        Self {
            pair,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            index: HashMap::new(),
        }
    }

    pub fn pair(&self) -> &TradingPair<A> {
        &self.pair
    }

    pub fn add_order(&mut self, order: Order<A>) -> Result<(), ExchangeError<A>> {
        let price = order.price.ok_or_else(|| ExchangeError::InternalError("only limit orders should be added to the book".into()))?;
        let side = order.side;
        let id = order.id;

        match side {
            Side::Buy => {
                self.bids.entry(Reverse(price)).or_default().push_back(order);
            }
            Side::Sell => {
                self.asks.entry(price).or_default().push_back(order);
            }
        }

        self.index.insert(id, (side, price));
        Ok(())
    }

    pub fn cancel_order(&mut self, order_id: OrderId) -> Result<Order<A>, ExchangeError<A>> {
        let (side, price) = self
            .index
            .remove(&order_id)
            .ok_or(ExchangeError::OrderNotFound(order_id))?;

        let order = match side {
            Side::Buy => {
                let level = self.bids.get_mut(&Reverse(price))
                    .ok_or_else(|| ExchangeError::InternalError("orderbook index/level mismatch".into()))?;
                let pos = level.iter().position(|o| o.id == order_id)
                    .ok_or_else(|| ExchangeError::InternalError("orderbook index/order mismatch".into()))?;
                let order = level.remove(pos)
                    .ok_or_else(|| ExchangeError::InternalError("VecDeque remove failed".into()))?;
                if level.is_empty() {
                    self.bids.remove(&Reverse(price));
                }
                order
            }
            Side::Sell => {
                let level = self.asks.get_mut(&price)
                    .ok_or_else(|| ExchangeError::InternalError("orderbook index/level mismatch".into()))?;
                let pos = level.iter().position(|o| o.id == order_id)
                    .ok_or_else(|| ExchangeError::InternalError("orderbook index/order mismatch".into()))?;
                let order = level.remove(pos)
                    .ok_or_else(|| ExchangeError::InternalError("VecDeque remove failed".into()))?;
                if level.is_empty() {
                    self.asks.remove(&price);
                }
                order
            }
        };

        Ok(order)
    }

    pub fn best_bid(&self) -> Option<Decimal> {
        self.bids.keys().next().map(|r| r.0)
    }

    pub fn best_ask(&self) -> Option<Decimal> {
        self.asks.keys().next().copied()
    }

    pub fn spread(&self) -> Option<Decimal> {
        match (self.best_ask(), self.best_bid()) {
            (Some(ask), Some(bid)) => Some(ask - bid),
            _ => None,
        }
    }

    /// Returns bid price levels in descending order (best first).
    pub fn bid_levels(&self) -> Vec<(Decimal, Vec<&Order<A>>)> {
        self.bids
            .iter()
            .map(|(Reverse(price), orders)| (*price, orders.iter().collect()))
            .collect()
    }

    /// Returns ask price levels in ascending order (best first).
    pub fn ask_levels(&self) -> Vec<(Decimal, Vec<&Order<A>>)> {
        self.asks
            .iter()
            .map(|(price, orders)| (*price, orders.iter().collect()))
            .collect()
    }

    /// Total bid quantity across all levels.
    pub fn bid_depth(&self) -> Decimal {
        self.bids
            .values()
            .flat_map(|level| level.iter())
            .map(|o| o.remaining_quantity())
            .sum()
    }

    /// Total ask quantity across all levels.
    pub fn ask_depth(&self) -> Decimal {
        self.asks
            .values()
            .flat_map(|level| level.iter())
            .map(|o| o.remaining_quantity())
            .sum()
    }

    /// Mutable access to the best ask level for matching.
    pub fn best_ask_level_mut(&mut self) -> Option<(&Decimal, &mut VecDeque<Order<A>>)> {
        self.asks.iter_mut().next()
    }

    /// Mutable access to the best bid level for matching.
    pub fn best_bid_level_mut(&mut self) -> Option<(Decimal, &mut VecDeque<Order<A>>)> {
        self.bids
            .iter_mut()
            .next()
            .map(|(Reverse(p), orders)| (*p, orders))
    }

    /// Remove the best ask price level if empty.
    pub fn remove_empty_best_ask(&mut self) {
        if let Some((&price, level)) = self.asks.iter().next()
            && level.is_empty()
        {
            self.asks.remove(&price);
        }
    }

    /// Remove the best bid price level if empty.
    pub fn remove_empty_best_bid(&mut self) {
        if let Some((&Reverse(price), level)) = self.bids.iter().next()
            && level.is_empty()
        {
            self.bids.remove(&Reverse(price));
        }
    }

    /// Remove an order from the index (used by matching engine after fill).
    pub fn remove_from_index(&mut self, order_id: OrderId) {
        self.index.remove(&order_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange_types::{DefaultAsset, Order, Side, TradingPair};
    use rust_decimal_macros::dec;

    fn btc_usdt() -> TradingPair<DefaultAsset> {
        TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
    }

    fn limit_order(
        id: OrderId,
        side: Side,
        price: Decimal,
        qty: Decimal,
    ) -> Order<DefaultAsset> {
        Order::new_limit(id, 1, btc_usdt(), side, price, qty, id) // use id as timestamp for simplicity
    }

    #[test]
    fn test_empty_book() {
        let book = OrderBook::new(btc_usdt());
        assert_eq!(book.best_bid(), None);
        assert_eq!(book.best_ask(), None);
        assert_eq!(book.spread(), None);
        assert_eq!(book.bid_depth(), Decimal::ZERO);
        assert_eq!(book.ask_depth(), Decimal::ZERO);
        assert!(book.bid_levels().is_empty());
        assert!(book.ask_levels().is_empty());
    }

    #[test]
    fn test_add_and_best_bid_ask() {
        let mut book = OrderBook::new(btc_usdt());

        book.add_order(limit_order(1, Side::Buy, dec!(49000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Buy, dec!(50000), dec!(0.5))).unwrap();
        book.add_order(limit_order(3, Side::Sell, dec!(51000), dec!(1.0))).unwrap();
        book.add_order(limit_order(4, Side::Sell, dec!(52000), dec!(0.5))).unwrap();

        assert_eq!(book.best_bid(), Some(dec!(50000)));
        assert_eq!(book.best_ask(), Some(dec!(51000)));
        assert_eq!(book.spread(), Some(dec!(1000)));
    }

    #[test]
    fn test_bid_ordering_descending() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Buy, dec!(49000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Buy, dec!(51000), dec!(1.0))).unwrap();
        book.add_order(limit_order(3, Side::Buy, dec!(50000), dec!(1.0))).unwrap();

        let levels = book.bid_levels();
        let prices: Vec<Decimal> = levels.iter().map(|(p, _)| *p).collect();
        assert_eq!(prices, vec![dec!(51000), dec!(50000), dec!(49000)]);
    }

    #[test]
    fn test_ask_ordering_ascending() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Sell, dec!(52000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Sell, dec!(50000), dec!(1.0))).unwrap();
        book.add_order(limit_order(3, Side::Sell, dec!(51000), dec!(1.0))).unwrap();

        let levels = book.ask_levels();
        let prices: Vec<Decimal> = levels.iter().map(|(p, _)| *p).collect();
        assert_eq!(prices, vec![dec!(50000), dec!(51000), dec!(52000)]);
    }

    #[test]
    fn test_fifo_at_same_price() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Buy, dec!(50000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Buy, dec!(50000), dec!(2.0))).unwrap();
        book.add_order(limit_order(3, Side::Buy, dec!(50000), dec!(0.5))).unwrap();

        let levels = book.bid_levels();
        assert_eq!(levels.len(), 1);
        let (_, orders) = &levels[0];
        let ids: Vec<OrderId> = orders.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn test_cancel_order() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Buy, dec!(50000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Buy, dec!(50000), dec!(2.0))).unwrap();

        let cancelled = book.cancel_order(1).unwrap();
        assert_eq!(cancelled.id, 1);

        // Order 2 should still be there
        let levels = book.bid_levels();
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].1.len(), 1);
        assert_eq!(levels[0].1[0].id, 2);
    }

    #[test]
    fn test_cancel_last_at_price_removes_level() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Sell, dec!(51000), dec!(1.0))).unwrap();

        book.cancel_order(1).unwrap();
        assert_eq!(book.best_ask(), None);
        assert!(book.ask_levels().is_empty());
    }

    #[test]
    fn test_cancel_nonexistent_order() {
        let mut book: OrderBook<DefaultAsset> = OrderBook::new(btc_usdt());
        let result = book.cancel_order(999);
        assert_eq!(result.unwrap_err(), ExchangeError::OrderNotFound(999));
    }

    #[test]
    fn test_depth() {
        let mut book = OrderBook::new(btc_usdt());
        book.add_order(limit_order(1, Side::Buy, dec!(50000), dec!(1.0))).unwrap();
        book.add_order(limit_order(2, Side::Buy, dec!(49000), dec!(2.0))).unwrap();
        book.add_order(limit_order(3, Side::Sell, dec!(51000), dec!(0.5))).unwrap();

        assert_eq!(book.bid_depth(), dec!(3.0));
        assert_eq!(book.ask_depth(), dec!(0.5));
    }
}
