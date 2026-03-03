use std::collections::HashMap;

use exchange_orderbook::OrderBook;
use exchange_types::{
    Asset, ExchangeError, Order, OrderRole, OrderStatus, OrderType, Side, Trade, TradeId,
    TradeWithRoles, TradingPair,
};
use rust_decimal::Decimal;

#[derive(Debug)]
pub struct MatchResult<A: Asset> {
    pub order: Order<A>,
    pub trades: Vec<TradeWithRoles<A>>,
}

pub struct MatchingEngine<A: Asset> {
    books: HashMap<TradingPair<A>, OrderBook<A>>,
    next_trade_id: TradeId,
}

impl<A: Asset> MatchingEngine<A> {
    pub fn new() -> Self {
        Self {
            books: HashMap::new(),
            next_trade_id: 1,
        }
    }

    /// Set the next trade ID (used by Exchange facade for global ID management).
    pub fn set_next_trade_id(&mut self, id: TradeId) {
        self.next_trade_id = id;
    }

    /// Get the current next trade ID.
    pub fn next_trade_id(&self) -> TradeId {
        self.next_trade_id
    }

    pub fn get_or_create_book(&mut self, pair: TradingPair<A>) -> &mut OrderBook<A> {
        self.books
            .entry(pair.clone())
            .or_insert_with(|| OrderBook::new(pair))
    }

    pub fn get_book(&self, pair: &TradingPair<A>) -> Option<&OrderBook<A>> {
        self.books.get(pair)
    }

    pub fn get_book_mut(&mut self, pair: &TradingPair<A>) -> Option<&mut OrderBook<A>> {
        self.books.get_mut(pair)
    }

    pub fn submit_order(
        &mut self,
        mut order: Order<A>,
    ) -> Result<MatchResult<A>, ExchangeError<A>> {
        // Validate
        match order.order_type {
            OrderType::Limit => {
                if order.price.is_none() {
                    return Err(ExchangeError::InvalidOrder(
                        "limit order must have a price".into(),
                    ));
                }
            }
            OrderType::Market => {
                if order.price.is_some() {
                    return Err(ExchangeError::InvalidOrder(
                        "market order must not have a price".into(),
                    ));
                }
            }
        }
        if order.quantity <= Decimal::ZERO {
            return Err(ExchangeError::InvalidOrder(
                "quantity must be positive".into(),
            ));
        }

        let pair = order.pair.clone();
        self.get_or_create_book(pair.clone());
        let mut trades = Vec::with_capacity(8);

        match order.side {
            Side::Buy => self.match_buy(&mut order, &mut trades)?,
            Side::Sell => self.match_sell(&mut order, &mut trades)?,
        }

        // Determine final status and rest if applicable
        let remaining = order.remaining_quantity();
        if remaining == Decimal::ZERO {
            order.status = OrderStatus::Filled;
        } else if order.filled_quantity > Decimal::ZERO {
            match order.order_type {
                OrderType::Market => {
                    // Market orders don't rest; reject unfilled remainder
                    order.status = OrderStatus::PartiallyFilled;
                }
                OrderType::Limit => {
                    order.status = OrderStatus::PartiallyFilled;
                    let book = self.books.get_mut(&pair)
                        .ok_or_else(|| ExchangeError::InternalError("book missing after match".into()))?;
                    book.add_order(order.clone())?;
                }
            }
        } else {
            // No fills at all
            match order.order_type {
                OrderType::Market => {
                    order.status = OrderStatus::Rejected;
                }
                OrderType::Limit => {
                    order.status = OrderStatus::New;
                    let book = self.books.get_mut(&pair)
                        .ok_or_else(|| ExchangeError::InternalError("book missing after match".into()))?;
                    book.add_order(order.clone())?;
                }
            }
        }

        Ok(MatchResult { order, trades })
    }

    fn match_buy(&mut self, order: &mut Order<A>, trades: &mut Vec<TradeWithRoles<A>>) -> Result<(), ExchangeError<A>> {
        let book = self.books.get_mut(&order.pair)
            .ok_or_else(|| ExchangeError::InternalError("book missing in match_buy".into()))?;

        while order.remaining_quantity() > Decimal::ZERO {
            let Some((ask_price, ask_level)) = book.best_ask_level_mut() else {
                break;
            };
            let trade_price = *ask_price;

            // Price check for limit orders
            if matches!(order.order_type, OrderType::Limit) {
                let limit_price = order.price.ok_or_else(|| ExchangeError::InvalidOrder("limit order missing price".into()))?;
                if trade_price > limit_price {
                    break;
                }
            }

            let resting = ask_level.front_mut()
                .ok_or_else(|| ExchangeError::InternalError("empty ask level in match_buy".into()))?;

            let fill_qty = order.remaining_quantity().min(resting.remaining_quantity());

            order.filled_quantity += fill_qty;
            resting.filled_quantity += fill_qty;

            let trade = Trade {
                id: self.next_trade_id,
                pair: order.pair.clone(),
                price: trade_price,
                quantity: fill_qty,
                buy_order_id: order.id,
                sell_order_id: resting.id,
                buyer_account_id: order.account_id,
                seller_account_id: resting.account_id,
                timestamp: order.timestamp,
            };
            self.next_trade_id += 1;
            trades.push(TradeWithRoles {
                trade,
                buy_role: OrderRole::Taker,
                sell_role: OrderRole::Maker,
            });

            let resting_filled = resting.remaining_quantity() == Decimal::ZERO;
            let resting_id = resting.id;

            if resting_filled {
                ask_level.pop_front();
                book.remove_from_index(resting_id);
            }

            book.remove_empty_best_ask();
        }
        Ok(())
    }

    fn match_sell(&mut self, order: &mut Order<A>, trades: &mut Vec<TradeWithRoles<A>>) -> Result<(), ExchangeError<A>> {
        let book = self.books.get_mut(&order.pair)
            .ok_or_else(|| ExchangeError::InternalError("book missing in match_sell".into()))?;

        while order.remaining_quantity() > Decimal::ZERO {
            let Some((bid_price, bid_level)) = book.best_bid_level_mut() else {
                break;
            };
            let trade_price = bid_price;

            // Price check for limit orders
            if matches!(order.order_type, OrderType::Limit) {
                let limit_price = order.price.ok_or_else(|| ExchangeError::InvalidOrder("limit order missing price".into()))?;
                if trade_price < limit_price {
                    break;
                }
            }

            let resting = bid_level.front_mut()
                .ok_or_else(|| ExchangeError::InternalError("empty bid level in match_sell".into()))?;

            let fill_qty = order.remaining_quantity().min(resting.remaining_quantity());

            order.filled_quantity += fill_qty;
            resting.filled_quantity += fill_qty;

            let trade = Trade {
                id: self.next_trade_id,
                pair: order.pair.clone(),
                price: trade_price,
                quantity: fill_qty,
                buy_order_id: resting.id,
                sell_order_id: order.id,
                buyer_account_id: resting.account_id,
                seller_account_id: order.account_id,
                timestamp: order.timestamp,
            };
            self.next_trade_id += 1;
            trades.push(TradeWithRoles {
                trade,
                buy_role: OrderRole::Maker,
                sell_role: OrderRole::Taker,
            });

            let resting_filled = resting.remaining_quantity() == Decimal::ZERO;
            let resting_id = resting.id;

            if resting_filled {
                bid_level.pop_front();
                book.remove_from_index(resting_id);
            }

            book.remove_empty_best_bid();
        }
        Ok(())
    }

    /// Add a resting order directly to the book without matching.
    /// Used during recovery from storage to restore open orders.
    pub fn add_resting_order(&mut self, order: Order<A>) -> Result<(), ExchangeError<A>> {
        let pair = order.pair.clone();
        let book = self.get_or_create_book(pair);
        book.add_order(order)
    }

    pub fn cancel_order(
        &mut self,
        pair: &TradingPair<A>,
        order_id: exchange_types::OrderId,
    ) -> Result<Order<A>, ExchangeError<A>> {
        let book = self
            .books
            .get_mut(pair)
            .ok_or(ExchangeError::OrderNotFound(order_id))?;
        let mut order = book.cancel_order(order_id)?;
        order.status = OrderStatus::Cancelled;
        Ok(order)
    }
}

impl<A: Asset> Default for MatchingEngine<A> {
    fn default() -> Self {
        Self::new()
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

    fn limit_buy(id: u64, price: Decimal, qty: Decimal) -> Order<DefaultAsset> {
        Order::new_limit(id, 1, btc_usdt(), Side::Buy, price, qty, id)
    }

    fn limit_sell(id: u64, price: Decimal, qty: Decimal) -> Order<DefaultAsset> {
        Order::new_limit(id, 2, btc_usdt(), Side::Sell, price, qty, id)
    }

    #[test]
    fn test_no_match_rests_on_book() {
        let mut engine = MatchingEngine::new();

        let result = engine
            .submit_order(limit_buy(1, dec!(50000), dec!(1.0)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::New);
        assert!(result.trades.is_empty());

        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.best_bid(), Some(dec!(50000)));
    }

    #[test]
    fn test_exact_match() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(1.0)))
            .unwrap();

        let result = engine
            .submit_order(limit_buy(2, dec!(50000), dec!(1.0)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::Filled);
        assert_eq!(result.trades.len(), 1);

        let twr = &result.trades[0];
        assert_eq!(twr.trade.price, dec!(50000));
        assert_eq!(twr.trade.quantity, dec!(1.0));
        assert_eq!(twr.trade.buy_order_id, 2);
        assert_eq!(twr.trade.sell_order_id, 1);
        assert_eq!(twr.buy_role, OrderRole::Taker);
        assert_eq!(twr.sell_role, OrderRole::Maker);
    }

    #[test]
    fn test_partial_fill_aggressor() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(0.5)))
            .unwrap();

        let result = engine
            .submit_order(limit_buy(2, dec!(50000), dec!(1.0)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::PartiallyFilled);
        assert_eq!(result.order.filled_quantity, dec!(0.5));
        assert_eq!(result.trades.len(), 1);

        // Remaining 0.5 should rest on the book
        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.best_bid(), Some(dec!(50000)));
        assert_eq!(book.bid_depth(), dec!(0.5));
    }

    #[test]
    fn test_partial_fill_resting() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(2.0)))
            .unwrap();

        let result = engine
            .submit_order(limit_buy(2, dec!(50000), dec!(0.5)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::Filled);
        assert_eq!(result.trades[0].trade.quantity, dec!(0.5));

        // 1.5 should remain on the ask side
        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.ask_depth(), dec!(1.5));
    }

    #[test]
    fn test_multi_level_fill() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(0.5)))
            .unwrap();
        engine
            .submit_order(limit_sell(2, dec!(50500), dec!(0.5)))
            .unwrap();
        engine
            .submit_order(limit_sell(3, dec!(51000), dec!(0.5)))
            .unwrap();

        // Buy enough to eat through two levels
        let result = engine
            .submit_order(limit_buy(4, dec!(50500), dec!(0.8)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::Filled);
        assert_eq!(result.trades.len(), 2);
        assert_eq!(result.trades[0].trade.price, dec!(50000)); // best ask first
        assert_eq!(result.trades[0].trade.quantity, dec!(0.5));
        assert_eq!(result.trades[1].trade.price, dec!(50500));
        assert_eq!(result.trades[1].trade.quantity, dec!(0.3));

        // 50500 level should have 0.2 remaining, 51000 untouched
        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.best_ask(), Some(dec!(50500)));
        assert_eq!(book.ask_depth(), dec!(0.7)); // 0.2 + 0.5
    }

    #[test]
    fn test_price_improvement() {
        let mut engine = MatchingEngine::new();

        // Ask at 49000
        engine
            .submit_order(limit_sell(1, dec!(49000), dec!(1.0)))
            .unwrap();

        // Buy at 50000 - should get filled at 49000 (resting order's price)
        let result = engine
            .submit_order(limit_buy(2, dec!(50000), dec!(1.0)))
            .unwrap();
        assert_eq!(result.trades[0].trade.price, dec!(49000));
    }

    #[test]
    fn test_fifo_matching() {
        let mut engine = MatchingEngine::new();

        // Two sells at same price, order 1 first
        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(1.0)))
            .unwrap();
        engine
            .submit_order(limit_sell(2, dec!(50000), dec!(1.0)))
            .unwrap();

        // Buy should match against order 1 first (FIFO)
        let result = engine
            .submit_order(limit_buy(3, dec!(50000), dec!(0.5)))
            .unwrap();
        assert_eq!(result.trades[0].trade.sell_order_id, 1);
    }

    #[test]
    fn test_market_buy_fills() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_sell(1, dec!(50000), dec!(1.0)))
            .unwrap();

        let market = Order::new_market(2, 1, btc_usdt(), Side::Buy, dec!(0.5), 2, None);
        let result = engine.submit_order(market).unwrap();
        assert_eq!(result.order.status, OrderStatus::Filled);
        assert_eq!(result.trades[0].trade.price, dec!(50000));
        assert_eq!(result.trades[0].trade.quantity, dec!(0.5));
    }

    #[test]
    fn test_market_buy_no_liquidity_rejected() {
        let mut engine = MatchingEngine::new();

        let market = Order::new_market(1, 1, btc_usdt(), Side::Buy, dec!(1.0), 1, None);
        let result = engine.submit_order(market).unwrap();
        assert_eq!(result.order.status, OrderStatus::Rejected);
        assert!(result.trades.is_empty());
    }

    #[test]
    fn test_market_sell_partial_fill() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_buy(1, dec!(50000), dec!(0.3)))
            .unwrap();

        let market = Order::new_market(2, 2, btc_usdt(), Side::Sell, dec!(1.0), 2, None);
        let result = engine.submit_order(market).unwrap();
        assert_eq!(result.order.status, OrderStatus::PartiallyFilled);
        assert_eq!(result.order.filled_quantity, dec!(0.3));
        // Market order remainder should NOT rest on book
        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.ask_depth(), Decimal::ZERO);
    }

    #[test]
    fn test_sell_matches_against_bids() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_buy(1, dec!(50000), dec!(1.0)))
            .unwrap();

        let result = engine
            .submit_order(limit_sell(2, dec!(50000), dec!(1.0)))
            .unwrap();
        assert_eq!(result.order.status, OrderStatus::Filled);
        assert_eq!(result.trades[0].trade.price, dec!(50000));
    }

    #[test]
    fn test_cancel_order() {
        let mut engine = MatchingEngine::new();

        engine
            .submit_order(limit_buy(1, dec!(50000), dec!(1.0)))
            .unwrap();

        let cancelled = engine.cancel_order(&btc_usdt(), 1).unwrap();
        assert_eq!(cancelled.status, OrderStatus::Cancelled);

        let book = engine.get_book(&btc_usdt()).unwrap();
        assert_eq!(book.best_bid(), None);
    }

    #[test]
    fn test_invalid_limit_no_price() {
        let mut engine: MatchingEngine<DefaultAsset> = MatchingEngine::new();
        let order = Order::new_market(1, 1, btc_usdt(), Side::Buy, dec!(1.0), 1, None);
        // Hack: change type to Limit but keep no price
        let mut order = order;
        order.order_type = OrderType::Limit;
        let err = engine.submit_order(order).unwrap_err();
        assert!(matches!(err, ExchangeError::InvalidOrder(_)));
    }

    #[test]
    fn test_invalid_zero_quantity() {
        let mut engine: MatchingEngine<DefaultAsset> = MatchingEngine::new();
        let order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), Decimal::ZERO, 1);
        let err = engine.submit_order(order).unwrap_err();
        assert!(matches!(err, ExchangeError::InvalidOrder(_)));
    }
}
